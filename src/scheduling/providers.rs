//! Process-wide admission by origin and public call selector. HTTP supplies
//! neither wallet parameters, URL paths, API keys nor response bodies as keys.
use super::Endpoint;
use std::{collections::BTreeMap, sync::Mutex, time::Duration};

#[derive(Default)]
pub(crate) struct Providers {
    endpoints: Mutex<BTreeMap<(String, String), Endpoint>>,
}

impl Providers {
    pub(crate) fn endpoint(&self, origin: String) -> Endpoint {
        self.policy(origin, "http", || {
            Endpoint::origin(32, Duration::from_millis(100))
        })
    }
    pub(crate) fn operation(&self, origin: String, name: &str) -> Endpoint {
        self.policy(origin, &format!("operation:{name}"), || {
            Endpoint::adaptive(32, Duration::ZERO)
        })
    }
    pub(crate) fn policy(
        &self,
        origin: String,
        name: &str,
        create: impl FnOnce() -> Endpoint,
    ) -> Endpoint {
        self.endpoints
            .lock()
            .expect("Provider budgets lock")
            .entry((origin, name.to_owned()))
            .or_insert_with(create)
            .clone()
    }
}
