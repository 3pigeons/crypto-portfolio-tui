//! Successful response receipt times, independent of transport deadlines.
use anyhow::Result;
use jiff::Timestamp;
use std::{
    future::Future,
    sync::{Arc, Mutex},
};

tokio::task_local! { static OBSERVATIONS: ResponseTimes; }

#[derive(Clone, Default)]
pub struct ResponseTimes(Arc<Mutex<Option<Timestamp>>>);
impl ResponseTimes {
    pub async fn identity<F: Future>(work: F) -> F::Output {
        OBSERVATIONS.scope(Self::default(), work).await
    }
    pub async fn collect<F: Future>(work: F) -> (F::Output, Self) {
        let times = Self::default();
        let result = OBSERVATIONS.scope(times.clone(), work).await;
        (result, times)
    }
    pub fn first(&self) -> Result<Timestamp> {
        self.0
            .lock()
            .expect("Response receipt lock")
            .as_ref()
            .copied()
            .ok_or_else(|| anyhow::anyhow!("API collection received no successful responses"))
    }
}
pub(crate) fn observed() {
    let _ = OBSERVATIONS.try_with(|times| {
        times
            .0
            .lock()
            .expect("Response receipt lock")
            .get_or_insert_with(Timestamp::now);
    });
}
