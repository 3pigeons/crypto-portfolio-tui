//! Explicit activity refresh/detail actions; navigation alone makes no request.
use super::App;
use crate::{activity::ActivityJobs, ui};

impl App<'_> {
    pub(super) fn refresh_activity(&mut self) {
        if let Some(jobs) = &mut self.activity_jobs {
            self.view.activity.message = None;
            self.view.activity.loading =
                jobs.refresh(self.view.activity.data.clone()) || self.view.activity.loading;
        }
    }
    pub(super) fn load_activity_details(&mut self) {
        if self
            .view
            .activity
            .selected()
            .is_some_and(|(_, t)| t.needs_details())
            && let Some(identity) = self.view.activity.selected_identity()
            && self.view.activity.detail_loading.as_ref() != Some(&identity)
            && let Some(jobs) = &mut self.activity_jobs
        {
            self.view.activity.message = None;
            self.view.activity.detail_loading = Some(identity.clone());
            jobs.details(identity.0, identity.1);
        }
    }
}

/// First entry loads the cache; reopening history refreshes the recent list.
/// Focusing another panel on the same page does not start another request.
pub(super) fn prepare_activity(
    view: &mut ui::activity::ActivityView,
    jobs: Option<&mut ActivityJobs>,
    refresh: bool,
) {
    let Some(jobs) = jobs else {
        // Demo has no network clients; standalone history never calls here.
        view.available = true;
        view.message = Some(
            "Activity requires live chain configuration. Offline/demo sessions make no requests."
                .into(),
        );
        return;
    };
    view.available = true;
    let first_open = !view.loaded;
    if first_open {
        view.data = jobs.client.cached();
        view.limit = jobs.client.limit;
        view.loaded = true;
        view.move_selection(false, 0);
    }
    if refresh || first_open {
        view.message = None;
        view.loading = jobs.refresh(view.data.clone()) || view.loading;
    }
}
