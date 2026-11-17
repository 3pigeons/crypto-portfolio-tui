//! One collection's learned deadline and request progress. Task-local
//! scope follows nested futures without changing provider admission rules.
mod responses;
mod state;

pub use responses::ResponseTimes;
pub(crate) use responses::observed;
pub use state::Progress;
pub(crate) use state::{Attempt, Read, Wait};

use crate::config::CollectionConfig;
use anyhow::Result;
use std::{
    future::Future,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::watch, time::MissedTickBehavior};

tokio::task_local! { static ACTIVE: Collection; }

#[derive(Clone)]
pub struct Collection {
    inner: Arc<Mutex<state::State>>,
    pub(crate) config: CollectionConfig,
}

impl Collection {
    pub fn new(config: CollectionConfig, budget: Option<Duration>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(state::State::new(budget))),
            config,
        }
    }

    pub fn elapsed(&self) -> Duration {
        self.inner
            .lock()
            .expect("Collection state lock")
            .started
            .elapsed()
    }

    pub fn progress(&self) -> Progress {
        self.inner.lock().expect("Collection state lock").progress()
    }

    pub async fn run<F: Future>(
        &self,
        work: F,
        updates: Option<watch::Sender<Progress>>,
    ) -> Result<F::Output> {
        ACTIVE.scope(self.clone(), async {
            let mut work = std::pin::pin!(work);
            let mut tick = tokio::time::interval(Duration::from_millis(200));
            tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
            let mut published = false;
            loop {
                tokio::select! {
                    biased;
                    result = &mut work => {
                        self.inner.lock().expect("Collection state lock").check()?;
                        if let Some(updates) = &updates { updates.send_replace(self.progress()); }
                        return Ok(result);
                    },
                    _ = tick.tick() => {
                        let state = self.inner.lock().expect("Collection state lock");
                        state.check()?;
                        if let Some(updates) = &updates {
                            let progress = state.progress();
                            if !published { updates.send_replace(progress); published = true; }
                            else { updates.send_if_modified(|old| {
                                if *old == progress { false } else { *old = progress; true }
                            }); }
                        }
                    }
                }
            }
        }).await
    }
}

pub(crate) fn current() -> Option<Collection> {
    ACTIVE.try_with(Clone::clone).ok()
}

pub(crate) fn retry() -> Result<()> {
    if let Some(scope) = current() {
        scope
            .inner
            .lock()
            .expect("Collection state lock")
            .retry(&scope.config)?;
    }
    Ok(())
}

pub(crate) fn check() -> Result<()> {
    if let Some(scope) = current() {
        scope.inner.lock().expect("Collection state lock").check()?;
    }
    Ok(())
}

pub fn stage(name: &'static str) {
    if let Some(scope) = current() {
        scope.inner.lock().expect("Collection state lock").stage = name;
    }
}

/// Direct adapter users start without a learned deadline; application workers
/// already supply their configured collection scope and progress channel.
pub async fn run_if_unscoped<F: Future>(work: F) -> Result<F::Output> {
    if current().is_some() {
        Ok(work.await)
    } else {
        Collection::new(CollectionConfig::default(), None)
            .run(work, None)
            .await
    }
}

#[cfg(test)]
mod tests;

/// Session timing for one chain and wallet scope. Only committed reads teach it.
#[derive(Clone, Default)]
pub(crate) struct Baseline(Arc<Mutex<Option<Duration>>>);
impl Baseline {
    pub fn begin(&self, config: CollectionConfig) -> Collection {
        let budget = self.0.lock().expect("Baseline lock").map(|duration| {
            duration
                .max(Duration::from_secs(config.request_timeout_seconds))
                .saturating_mul(2)
        });
        Collection::new(config, budget)
    }
    pub fn record(&self, duration: Duration) {
        let mut baseline = self.0.lock().expect("Baseline lock");
        *baseline = Some(baseline.unwrap_or_default().max(duration));
    }
    pub fn reset(&self) {
        *self.0.lock().expect("Baseline lock") = None;
    }
}
