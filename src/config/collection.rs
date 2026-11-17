//! Transport limits; collection deadlines are learned from successful reads.
use anyhow::{Result, ensure};
use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CollectionConfig {
    pub request_timeout_seconds: u64,
    pub maximum_retries: usize,
}
impl Default for CollectionConfig {
    fn default() -> Self {
        Self {
            request_timeout_seconds: 30,
            maximum_retries: 128,
        }
    }
}
impl CollectionConfig {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=120).contains(&self.request_timeout_seconds),
            "collection.request_timeout_seconds must be between 1 and 120"
        );
        ensure!(
            (1..=1024).contains(&self.maximum_retries),
            "collection.maximum_retries must be between 1 and 1024"
        );
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_transport_limits() {
        assert!(CollectionConfig::default().validate().is_ok());
        for seconds in [0, 121] {
            assert!(
                CollectionConfig {
                    request_timeout_seconds: seconds,
                    ..Default::default()
                }
                .validate()
                .is_err()
            );
        }
        for retries in [0, 1025] {
            assert!(
                CollectionConfig {
                    maximum_retries: retries,
                    ..Default::default()
                }
                .validate()
                .is_err()
            );
        }
    }
}
