use super::{Collection, current};
use crate::config::CollectionConfig;
use anyhow::{Result, ensure};
use serde::Serialize;
use std::{collections::BTreeMap, time::Duration};
use tokio::time::Instant;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Progress {
    pub stage: String,
    pub completed_requests: usize,
    pub scheduled_requests: usize,
    pub active_requests: usize,
    pub waiting_requests: usize,
    pub retry_attempts: usize,
    pub quota_wait_seconds: u64,
    pub elapsed_seconds: u64,
    pub budget_seconds: Option<u64>,
}

pub(super) struct State {
    pub started: Instant,
    pub stage: &'static str,
    budget: Option<Duration>,
    scheduled: usize,
    completed: usize,
    retries: usize,
    waits: BTreeMap<u64, Instant>,
    waiting_since: Option<Instant>,
    waited: Duration,
    last_progress_work: Duration,
    active: usize,
    sequence: u64,
}
impl State {
    pub fn new(budget: Option<Duration>) -> Self {
        Self {
            started: Instant::now(),
            stage: "Preparing collection",
            budget,
            scheduled: 0,
            completed: 0,
            retries: 0,
            waits: BTreeMap::new(),
            waiting_since: None,
            waited: Duration::ZERO,
            last_progress_work: Duration::ZERO,
            active: 0,
            sequence: 0,
        }
    }
    pub fn retry(&mut self, config: &CollectionConfig) -> Result<()> {
        ensure!(
            self.retries < config.maximum_retries,
            "Collection retry budget exhausted; retaining previous snapshot"
        );
        self.retries += 1;
        Ok(())
    }
    fn queue_time(&self) -> Duration {
        self.waited
            + self
                .waiting_since
                .map(|at| at.elapsed())
                .unwrap_or_default()
    }
    fn progress_made(&mut self) {
        self.last_progress_work = self.started.elapsed().saturating_sub(self.queue_time());
    }
    pub fn check(&self) -> Result<()> {
        ensure!(
            self.budget.is_none_or(|budget| self
                .started
                .elapsed()
                .saturating_sub(self.queue_time())
                .saturating_sub(self.last_progress_work)
                < budget),
            "Collection exceeded its learned deadline without request progress ({}s elapsed); retaining previous snapshot and relearning on next refresh",
            self.started.elapsed().as_secs()
        );
        Ok(())
    }
    pub fn progress(&self) -> Progress {
        Progress {
            stage: self.stage.into(),
            scheduled_requests: self.scheduled,
            completed_requests: self.completed,
            active_requests: self.active,
            waiting_requests: self.waits.len(),
            retry_attempts: self.retries,
            quota_wait_seconds: self
                .waits
                .values()
                .copied()
                .max()
                .unwrap_or_else(Instant::now)
                .saturating_duration_since(Instant::now())
                .as_secs(),
            elapsed_seconds: self.started.elapsed().as_secs(),
            budget_seconds: self
                .budget
                .map(|budget| (budget + self.queue_time() + self.last_progress_work).as_secs()),
        }
    }
}

/// Logical HTTP read. All its transport attempts share one scheduled count.
pub(crate) struct Read {
    scope: Option<Collection>,
}
impl Read {
    pub fn new() -> Self {
        let scope = current();
        if let Some(scope) = &scope {
            let mut state = scope.inner.lock().expect("Collection state lock");
            state.scheduled += 1;
        }
        Self { scope }
    }
    pub fn attempt(&self, retry: bool) -> Result<Attempt> {
        if let Some(scope) = &self.scope {
            let mut state = scope.inner.lock().expect("Collection state lock");
            if retry {
                state.retry(&scope.config)?;
            }
            state.active += 1;
            state.progress_made();
            if state.stage == "Preparing collection" {
                state.stage = "Reading data";
            }
        }
        Ok(Attempt {
            scope: self.scope.clone(),
        })
    }
    pub fn completed(&self) {
        if let Some(scope) = &self.scope {
            let mut state = scope.inner.lock().expect("Collection state lock");
            state.completed += 1;
            state.progress_made();
        }
    }
}
pub(crate) struct Attempt {
    scope: Option<Collection>,
}
impl Drop for Attempt {
    fn drop(&mut self) {
        if let Some(scope) = &self.scope {
            let mut state = scope.inner.lock().expect("Collection state lock");
            state.active -= 1;
            state.progress_made();
        }
    }
}

/// Admission/backoff waits extend the learned work allowance by their union.
/// Request timeouts and financial freshness remain independent.
pub(crate) struct Wait {
    scope: Option<Collection>,
    id: u64,
}
impl Wait {
    pub fn new() -> Self {
        let scope = current();
        let mut id = 0;
        if let Some(scope) = &scope {
            let mut state = scope.inner.lock().expect("Collection state lock");
            if state.waits.is_empty() {
                state.waiting_since = Some(Instant::now());
            }
            state.sequence += 1;
            id = state.sequence;
            state.waits.insert(id, Instant::now());
        }
        Self { scope, id }
    }
    pub fn admission(&self, quota_until: Instant) {
        if let Some(scope) = &self.scope {
            let mut state = scope.inner.lock().expect("Collection state lock");
            state
                .waits
                .entry(self.id)
                .and_modify(|until| *until = quota_until);
        }
    }
}
impl Drop for Wait {
    fn drop(&mut self) {
        if let Some(scope) = &self.scope {
            let mut state = scope.inner.lock().expect("Collection state lock");
            state.waits.remove(&self.id);
            if state.waits.is_empty()
                && let Some(at) = state.waiting_since.take()
            {
                state.waited += at.elapsed();
            }
        }
    }
}
