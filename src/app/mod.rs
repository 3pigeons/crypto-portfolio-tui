//! Running application: input routing, background updates and explicit actions.
mod activity;
mod cli;
mod input;
mod snapshots;
use crate::{
    activity::{ActivityClient, ActivityJobs},
    config::{ChartConfig, TokenFilter},
    demo,
    model::Portfolio,
    snapshots::SnapshotStore,
    tracker::Engine,
    ui::{self, View},
};
use anyhow::{Context, Result};
pub use cli::start;
use crossterm::event::{Event, EventStream};
use futures_util::StreamExt;
use input::Action;
use snapshots::SnapshotCapture;
use std::time::Duration;
use tokio::sync::watch;

struct SessionOptions {
    demo: bool,
    historical_only: bool,
    activity: Option<ActivityClient>,
}
struct App<'a> {
    engine: Option<&'a Engine>,
    store: &'a SnapshotStore,
    filter: TokenFilter,
    chart: ChartConfig,
    demo: bool,
    state: Portfolio,
    receiver: Option<watch::Receiver<Portfolio>>,
    view: View,
    activity_jobs: Option<ActivityJobs>,
    capture: SnapshotCapture,
}
impl<'a> App<'a> {
    fn new(
        engine: Option<&'a Engine>,
        store: &'a SnapshotStore,
        filter: TokenFilter,
        chart: ChartConfig,
        options: SessionOptions,
    ) -> Self {
        let activity_jobs = options.activity.map(ActivityJobs::new);
        let mut view = View::default();
        view.activity.available = activity_jobs.is_some();
        view.historical.enabled = options.historical_only;
        view.historical.offline = options.historical_only;
        if options.historical_only {
            view.historical.reload(store);
        }
        let state = if options.demo {
            demo::portfolio()
        } else {
            engine.map(|e| e.state.borrow().clone()).unwrap_or_default()
        };
        Self {
            engine,
            store,
            filter,
            chart,
            demo: options.demo,
            state,
            view,
            receiver: engine.map(|e| e.state.clone()),
            activity_jobs,
            capture: SnapshotCapture::default(),
        }
    }
    async fn tick(&mut self) {
        if let Some(receiver) = &mut self.receiver {
            self.state = receiver.borrow_and_update().clone();
        }
        if let Some(jobs) = &mut self.activity_jobs {
            for update in jobs.poll().await {
                self.view.activity.apply(update);
            }
        }
        self.capture
            .poll(&mut self.view, &self.state, self.store, self.engine)
            .await;
    }
    /// Execute side effects and report whether the application should exit.
    fn execute(&mut self, action: Action) -> bool {
        match action {
            Action::Quit => return true,
            Action::Continue => {}
            Action::SelectScope => {
                if let Some(engine) = self.engine {
                    engine.select_scope(crate::model::collection::CollectionScope {
                        chain: self.view.chain.clone(),
                        wallet: self.view.wallet.clone(),
                    });
                }
            }
            Action::RequestSnapshot => {
                self.capture
                    .request(&mut self.view, self.demo, self.engine, self.store);
            }
            Action::ToggleHistory => {
                self.view.historical.enabled = !self.view.historical.enabled;
                self.view.status_open = false;
                self.view.legend_open = false;
                if self.view.historical.enabled {
                    self.view.historical.reload(self.store);
                    activity::prepare_activity(
                        &mut self.view.activity,
                        self.activity_jobs.as_mut(),
                        true,
                    );
                }
            }
            Action::ReloadHistory => self.view.historical.reload(self.store),
            Action::RefreshPortfolio => {
                if let Some(engine) = self.engine {
                    engine.refresh_now();
                }
            }
            Action::RefreshActivity => self.refresh_activity(),
            Action::LoadActivityDetails => self.load_activity_details(),
        }
        false
    }
}
async fn run(
    terminal: &mut ratatui::DefaultTerminal,
    engine: Option<&Engine>,
    filter: TokenFilter,
    chart: ChartConfig,
    store: &SnapshotStore,
    options: SessionOptions,
) -> Result<()> {
    let mut app = App::new(engine, store, filter, chart, options);
    let mut events = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    let mut reload_history = tokio::time::interval(Duration::from_secs(5));
    loop {
        terminal.draw(|frame| {
            ui::draw(
                frame,
                &app.state,
                &mut app.view,
                &app.filter,
                &app.chart,
                app.demo,
            )
        })?;
        tokio::select! {
            _ = tick.tick() => app.tick().await,
            _ = reload_history.tick() => {
                if app.view.historical.enabled {
                    app.view.historical.reload(store);
                }
            },
            _ = tokio::signal::ctrl_c() => return Ok(()),
            event = events.next() => {
                let Some(event) = event else { return Ok(()); };
                if let Event::Key(key) = event.context("Terminal input")? {
                    let action = input::handle_key(&mut app.view, &app.state, &app.filter, key);
                    let should_quit = app.execute(action);
                    if should_quit { return Ok(()); }
                }
            },
        }
    }
}
