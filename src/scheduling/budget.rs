//! Endpoint admission shared by independent DAGs and adapter clones.
//! Rate and concurrency follow provider feedback; lanes serialize logical work.
use async_trait::async_trait;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex as StdMutex},
    time::Duration,
};
use tokio::{
    sync::{Mutex, Notify, OwnedMutexGuard},
    time::{Instant, sleep_until},
};

#[async_trait]
pub trait RequestPolicy: Send + Sync {
    fn admission(&self) -> Request<'_>;
    async fn before_attempt(&self) -> super::Permit {
        self.admission()
            .before_attempt_with(None)
            .await
            .pop()
            .expect("One endpoint permit")
    }
    async fn rate_limited(&self, delay: Duration);
}

#[derive(Clone)]
pub struct Endpoint {
    inner: Arc<Inner>,
}
struct Inner {
    permits: Arc<super::capacity::Capacity>,
    timing: Mutex<Timing>,
    changed: Notify,
    lanes: BTreeMap<&'static str, Lane>,
    counts: StdMutex<BTreeMap<&'static str, u64>>,
    minimum_spacing: Duration,
    learn_rate: bool,
}
struct Lane {
    operation: Arc<Mutex<()>>,
}
struct Timing {
    cooldown: Instant,
    next: Instant,
    spacing: Duration,
    last_healthy_spacing: Duration,
    recovery_spacing: Duration,
    last_failure: Instant,
    successes: u8,
    congested: bool,
}
impl Timing {
    fn set_spacing(&mut self, spacing: Duration) {
        let now = Instant::now();
        // The virtual schedule represents outstanding requests, not fixed time
        // debt. Preserve that request count when the learned interval changes.
        let debt = if self.spacing.is_zero() {
            Duration::ZERO
        } else {
            self.next
                .saturating_duration_since(now)
                .mul_f64(spacing.as_secs_f64() / self.spacing.as_secs_f64())
        };
        self.next = now + debt;
        self.spacing = spacing;
    }
}
#[derive(Clone, Copy)]
pub struct Request<'a> {
    endpoint: &'a Endpoint,
    method: &'static str,
    burst: bool,
}

impl Endpoint {
    pub fn new(max_in_flight: usize) -> Self {
        Self::with_lanes(max_in_flight, [])
    }
    pub fn with_lanes(max_in_flight: usize, lanes: impl IntoIterator<Item = &'static str>) -> Self {
        Self::configured(max_in_flight, Duration::ZERO, lanes, false)
    }
    /// A provider-wide baseline, independent of optional method-specific lanes.
    /// Failures increase this spacing; successful responses gradually restore it.
    pub fn paced(max_in_flight: usize, spacing: Duration) -> Self {
        Self::configured(max_in_flight, spacing, [], true)
    }
    pub(crate) fn adaptive(maximum: usize, spacing: Duration) -> Self {
        let mut endpoint = Self::paced(maximum, spacing);
        Arc::get_mut(&mut endpoint.inner)
            .expect("New endpoint")
            .permits = super::capacity::Capacity::new(maximum.min(4), maximum, true);
        endpoint
    }
    /// An origin-wide ceiling and cooldown protect every operation together.
    /// Operation budgets learn pacing without slowing unrelated RPC methods.
    pub(crate) fn origin(maximum: usize, spacing: Duration) -> Self {
        let mut endpoint = Self::adaptive(maximum, spacing);
        let inner = Arc::get_mut(&mut endpoint.inner).expect("New origin");
        inner.learn_rate = false;
        inner.minimum_spacing = Duration::ZERO;
        endpoint
    }
    fn configured(
        max_in_flight: usize,
        spacing: Duration,
        lanes: impl IntoIterator<Item = &'static str>,
        learn_rate: bool,
    ) -> Self {
        assert!(max_in_flight > 0, "Endpoint concurrency must be positive");
        let mut definitions = BTreeMap::new();
        for name in lanes {
            assert!(
                definitions
                    .insert(
                        name,
                        Lane {
                            operation: Arc::new(Mutex::new(()))
                        }
                    )
                    .is_none(),
                "Duplicate endpoint lane"
            );
        }
        Self {
            inner: Arc::new(Inner {
                permits: super::capacity::Capacity::new(max_in_flight, max_in_flight, false),
                timing: Mutex::new(Timing {
                    cooldown: Instant::now(),
                    next: Instant::now(),
                    spacing,
                    last_healthy_spacing: spacing,
                    recovery_spacing: spacing,
                    last_failure: Instant::now(),
                    successes: 0,
                    congested: false,
                }),
                changed: Notify::new(),
                lanes: definitions,
                counts: StdMutex::new(BTreeMap::new()),
                minimum_spacing: spacing,
                learn_rate,
            }),
        }
    }
    /// Call-scoped permit for transports whose queue includes all retries.
    pub async fn acquire(&self) -> super::Permit {
        let _waiting = super::collection::Wait::new();
        self.acquire_count(1).await
    }
    async fn acquire_count(&self, count: usize) -> super::Permit {
        self.inner.permits.acquire(count).await
    }
    /// Optional exclusive logical-operation lane, independent of in-flight
    /// permits. Waiting for a paced scan does not block unrelated reads.
    pub async fn serialize(&self, lane: &'static str) -> OwnedMutexGuard<()> {
        let _waiting = super::collection::Wait::new();
        self.inner.lanes[lane].operation.clone().lock_owned().await
    }
    pub fn request(&self, method: &'static str, lane: Option<&'static str>) -> Request<'_> {
        assert!(
            lane.is_none_or(|name| self.inner.lanes.contains_key(name)),
            "Unknown endpoint lane"
        );
        Request {
            endpoint: self,
            method,
            burst: false,
        }
    }
    pub fn statistics(&self) -> BTreeMap<&'static str, u64> {
        self.inner
            .counts
            .lock()
            .expect("Request statistics lock")
            .clone()
    }
    pub(crate) fn record(&self, name: &'static str, count: u64) {
        *self
            .inner
            .counts
            .lock()
            .expect("Request statistics lock")
            .entry(name)
            .or_default() += count;
    }
    /// Successful responses cautiously recover sending rate. A late response
    /// from before the latest failure cannot undo that failure's slowdown.
    pub(crate) fn succeeded(&self, started: Instant) {
        let Ok(mut timing) = self.inner.timing.try_lock() else {
            return;
        };
        if started < timing.last_failure || Instant::now() < timing.cooldown {
            return;
        }
        timing.congested = false;
        let capacity = self.inner.permits.limit();
        self.inner.permits.succeeded();
        timing.successes += 1;
        let previous_spacing = timing.spacing;
        timing.last_healthy_spacing = previous_spacing;
        if timing.spacing > timing.recovery_spacing {
            // An outage must not leave healthy requests paying a minute-long
            // interval for hundreds of replies. Restore the last accepted rate
            // on fresh acknowledgements, then probe beyond it conservatively.
            let spacing = (timing.spacing / 2)
                .max(timing.recovery_spacing)
                .max(self.inner.minimum_spacing);
            timing.set_spacing(spacing);
            timing.successes = 0;
        } else if timing.successes == 8 {
            let spacing = (timing.spacing.mul_f64(0.875)).max(self.inner.minimum_spacing);
            timing.set_spacing(spacing);
            timing.successes = 0;
        }
        if previous_spacing != timing.spacing || capacity != self.inner.permits.limit() {
            self.inner.changed.notify_waiters();
        }
    }
    pub async fn cooldown(&self, delay: Duration) {
        let mut timing = self.inner.timing.lock().await;
        timing.cooldown = timing.cooldown.max(Instant::now() + delay);
        self.inner.changed.notify_waiters();
    }
}

impl Request<'_> {
    pub(crate) async fn backoff(&self, delay: Duration, throttled: bool) {
        self.backoff_since(delay, throttled, Instant::now()).await;
    }
    pub(crate) async fn backoff_since(
        &self,
        delay: Duration,
        throttled: bool,
        admitted_at: Instant,
    ) {
        self.endpoint.record(
            if throttled {
                "rate_limit_responses"
            } else {
                "transient_failures"
            },
            1,
        );
        self.endpoint.record(
            if throttled {
                "rate_limit_backoff_ms"
            } else {
                "transient_backoff_ms"
            },
            delay.as_millis().min(u64::MAX as u128) as u64,
        );
        let mut timing = self.endpoint.inner.timing.lock().await;
        let now = Instant::now();
        // Late failures from the same admitted burst share one reduction.
        // A rejected attempt admitted after that failure is fresh evidence that
        // the reduced rate/capacity is still too high, even without a success.
        if throttled && (!timing.congested || admitted_at > timing.last_failure) {
            if !timing.congested {
                timing.recovery_spacing = timing.last_healthy_spacing;
            }
            timing.congested = true;
            self.endpoint.inner.permits.decrease();
            if self.endpoint.inner.learn_rate {
                let spacing = (timing.spacing * 2)
                    .max(Duration::from_millis(100))
                    .min(Duration::from_secs(60));
                timing.set_spacing(spacing);
            }
        }
        timing.last_failure = now;
        timing.successes = 0;
        timing.cooldown = timing.cooldown.max(now + delay);
        self.endpoint.inner.changed.notify_waiters();
    }
    /// Related reads can use at most the learned concurrency window as a
    /// burst. Every member still passes through admission and pays its interval.
    pub(crate) fn burst(mut self) -> Self {
        self.burst = true;
        self
    }
    pub(crate) fn name(&self) -> &'static str {
        self.method
    }
    pub(crate) fn is_burst(&self) -> bool {
        self.burst
    }
    pub(crate) fn ceiling(&self) -> usize {
        self.endpoint.inner.permits.maximum()
    }

    pub(crate) fn endpoint(&self) -> Endpoint {
        self.endpoint.clone()
    }
    pub(crate) fn capacity(&self) -> usize {
        self.endpoint.inner.permits.limit()
    }
    /// Admit transport and adapter limits together. Neither budget reserves a
    /// start until both are ready, so a long wait cannot compress paced starts.
    pub(crate) async fn before_attempt_with(
        &self,
        policy: Option<&dyn RequestPolicy>,
    ) -> Vec<super::Permit> {
        self.before_attempt_with_operation(policy, None).await
    }
    pub(crate) async fn before_attempt_with_operation(
        &self,
        policy: Option<&dyn RequestPolicy>,
        operation: Option<&Request<'_>>,
    ) -> Vec<super::Permit> {
        let waiting = super::collection::Wait::new();
        let mut requests = vec![*self];
        if let Some(policy) = policy {
            requests.push(policy.admission());
        }
        if let Some(operation) = operation {
            requests.push(*operation);
        }
        requests.sort_by_key(|request| Arc::as_ptr(&request.endpoint.inner));
        assert!(
            requests
                .windows(2)
                .all(|pair| !Arc::ptr_eq(&pair[0].endpoint.inner, &pair[1].endpoint.inner))
        );
        let mut granted = None;
        'admission: loop {
            // Every combined admission takes locks in the same order. Adapter
            // operation locks remain separate and never acquire these locks.
            let mut permits = Vec::with_capacity(requests.len());
            for (index, request) in requests.iter().enumerate() {
                if granted.as_ref().is_some_and(|(at, _)| *at == index) {
                    permits.push(granted.take().expect("Granted endpoint").1);
                    continue;
                }
                match request.endpoint.inner.permits.try_acquire(1) {
                    Ok(permit) => permits.push(permit),
                    Err(_) => {
                        // Never occupy one provider's capacity while another
                        // budget is full. Wait for that budget, then recheck all.
                        drop(permits);
                        drop(granted.take());
                        // Keep the granted slot for the next pass. Dropping it
                        // here would hand it straight to another waiter, causing
                        // a FIFO queue of waiters to pass it around forever.
                        granted = Some((index, request.endpoint.acquire_count(1).await));
                        continue 'admission;
                    }
                }
            }
            let mut timings = Vec::with_capacity(requests.len());
            for request in &requests {
                timings.push(request.endpoint.inner.timing.lock().await);
            }
            let now = Instant::now();
            let ready = requests
                .iter()
                .zip(&mut timings)
                .map(|(request, timing)| request.ready(timing, now))
                .max()
                .expect("At least one endpoint");
            if ready > now {
                waiting.admission(ready);
            }
            if ready <= now {
                for (request, timing) in requests.iter().zip(&mut timings) {
                    request.commit(timing, now);
                }
                return permits;
            }
            // No mutex or concurrency slot is held during pacing/cooldown.
            // Register while timing is locked: recovery can shorten this wait,
            // and a failure can extend it. Neither notification may be lost.
            let changes = requests
                .iter()
                .map(|request| {
                    let mut changed = Box::pin(request.endpoint.inner.changed.notified());
                    changed.as_mut().enable();
                    changed
                })
                .collect::<Vec<_>>();
            drop(timings);
            drop(permits);
            tokio::select! {
                _ = sleep_until(ready) => {},
                _ = futures_util::future::select_all(changes) => {},
            }
        }
    }

    fn ready(&self, timing: &Timing, now: Instant) -> Instant {
        let allowance = if self.burst {
            timing.spacing * self.capacity().saturating_sub(1) as u32
        } else {
            Duration::ZERO
        };
        timing
            .cooldown
            .max(timing.next.checked_sub(allowance).unwrap_or(now))
    }

    fn commit(&self, timing: &mut Timing, now: Instant) {
        timing.next = timing.next.max(now) + timing.spacing;
        self.endpoint.record(self.method, 1);
    }
}

#[async_trait]
impl RequestPolicy for Request<'_> {
    fn admission(&self) -> Request<'_> {
        *self
    }
    async fn rate_limited(&self, delay: Duration) {
        self.backoff(delay, true).await;
    }
}
