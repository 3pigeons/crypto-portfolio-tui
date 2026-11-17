//! Adjustable concurrency. Shrinking retires returned permits; it never
//! cancels admitted work. Waiting groups resize when the limit changes.
use std::sync::{Arc, Mutex};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, TryAcquireError};

pub(super) struct Capacity {
    semaphore: Arc<Semaphore>,
    changed: Notify,
    state: Mutex<State>,
    maximum: usize,
    adaptive: bool,
}
struct State {
    limit: usize,
    retire: usize,
    acknowledged: usize,
    slow_start: bool,
}
impl Capacity {
    pub fn new(initial: usize, maximum: usize, adaptive: bool) -> Arc<Self> {
        Arc::new(Self {
            semaphore: Arc::new(Semaphore::new(initial)),
            changed: Notify::new(),
            state: Mutex::new(State {
                limit: initial,
                retire: 0,
                acknowledged: 0,
                slow_start: true,
            }),
            maximum,
            adaptive,
        })
    }
    pub fn maximum(&self) -> usize {
        self.maximum
    }
    pub fn limit(&self) -> usize {
        self.state.lock().expect("Capacity lock").limit
    }
    #[cfg(test)]
    pub fn increase(&self) {
        if self.adaptive {
            self.resize((self.limit() + 1).min(self.maximum));
        }
    }
    pub fn succeeded(&self) {
        if !self.adaptive {
            return;
        }
        let next = {
            let mut state = self.state.lock().expect("Capacity lock");
            state.acknowledged += 1;
            if state.acknowledged < state.limit {
                return;
            }
            state.acknowledged = 0;
            if state.slow_start {
                state.limit.saturating_mul(2)
            } else {
                state.limit + 1
            }
        };
        self.resize(next.min(self.maximum));
    }
    pub fn decrease(&self) {
        if self.adaptive {
            {
                let mut state = self.state.lock().expect("Capacity lock");
                state.acknowledged = 0;
                state.slow_start = false;
            }
            self.resize((self.limit() / 2).max(1));
        }
    }
    fn resize(&self, next: usize) {
        let mut state = self.state.lock().expect("Capacity lock");
        if next == state.limit {
            return;
        }
        if next > state.limit {
            let delta = next - state.limit;
            let restored = delta.min(state.retire);
            state.retire -= restored;
            self.semaphore.add_permits(delta - restored);
        } else if next < state.limit {
            state.retire += state.limit - next;
            state.retire -= self.semaphore.forget_permits(state.retire);
        }
        state.limit = next;
        drop(state);
        self.changed.notify_waiters();
    }
    fn grant(self: &Arc<Self>, mut permit: OwnedSemaphorePermit) -> Option<Permit> {
        let mut state = self.state.lock().expect("Capacity lock");
        let retire = state.retire.min(permit.num_permits());
        if retire > 0 {
            state.retire -= retire;
            permit
                .split(retire)
                .expect("Retire granted capacity")
                .forget();
        }
        drop(state);
        (permit.num_permits() > 0).then(|| Permit {
            permit: Some(permit),
            capacity: self.clone(),
        })
    }
    pub fn try_acquire(self: &Arc<Self>, count: usize) -> Result<Permit, TryAcquireError> {
        let permit = self
            .semaphore
            .clone()
            .try_acquire_many_owned(count.min(self.limit()) as u32)?;
        self.grant(permit).ok_or(TryAcquireError::NoPermits)
    }
    pub async fn acquire(self: &Arc<Self>, count: usize) -> Permit {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let count = count.min(self.limit()) as u32;
            tokio::select! {
                permit = self.semaphore.clone().acquire_many_owned(count) => {
                    if let Some(permit) = self.grant(permit.expect("Capacity stays open")) { return permit; }
                },
                _ = changed => {},
            }
        }
    }
}

pub struct Permit {
    permit: Option<OwnedSemaphorePermit>,
    capacity: Arc<Capacity>,
}
impl Permit {
    pub fn num_permits(&self) -> usize {
        self.permit.as_ref().expect("Live permit").num_permits()
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        let mut permit = self.permit.take().expect("Live permit");
        let mut state = self.capacity.state.lock().expect("Capacity lock");
        let retire = state.retire.min(permit.num_permits());
        if retire > 0 {
            state.retire -= retire;
            permit.split(retire).expect("Retire held capacity").forget();
        }
        drop(state);
        drop(permit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[tokio::test]
    async fn shrink_preserves_active_work_and_resizes_a_waiting_group() {
        let capacity = Capacity::new(4, 8, true);
        let held = capacity.acquire(4).await;
        let task = {
            let capacity = capacity.clone();
            tokio::spawn(async move { capacity.acquire(8).await })
        };
        tokio::task::yield_now().await;
        capacity.decrease();
        assert_eq!(capacity.limit(), 2);
        drop(held);
        let grant = tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(grant.num_permits(), 2);
        assert!(capacity.try_acquire(1).is_err());
        drop(grant);
        assert_eq!(capacity.acquire(8).await.num_permits(), 2);
    }
    #[tokio::test]
    async fn recovery_restores_retired_capacity_without_exceeding_the_ceiling() {
        let capacity = Capacity::new(4, 8, true);
        let held = capacity.acquire(4).await;
        capacity.decrease();
        capacity.increase();
        capacity.increase();
        drop(held);
        let held = capacity.acquire(8).await;
        assert_eq!(held.num_permits(), 4);
        for _ in 0..20 {
            capacity.increase();
        }
        assert_eq!(capacity.limit(), 8);
        let added = capacity.acquire(4).await;
        assert!(capacity.try_acquire(1).is_err());
        drop((held, added));
        assert_eq!(capacity.acquire(8).await.num_permits(), 8);
    }
}

#[cfg(test)]
mod cancellation_tests {
    use super::*;
    #[tokio::test]
    async fn cancelled_reservations_cannot_restore_retired_slots() {
        let capacity = Capacity::new(8, 8, true);
        let held = capacity.acquire(6).await;
        let waiting = {
            let capacity = capacity.clone();
            tokio::spawn(async move { capacity.acquire(8).await })
        };
        tokio::task::yield_now().await;
        capacity.decrease();
        waiting.abort();
        assert!(waiting.await.is_err());
        assert!(capacity.try_acquire(1).is_err());
        drop(held);
        let ready = capacity.acquire(8).await;
        assert_eq!(ready.num_permits(), 4);
        assert!(capacity.try_acquire(1).is_err());
    }
}
