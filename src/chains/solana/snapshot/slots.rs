//! Observation bounds, without asserting one bank for independent RPC reads.
use anyhow::{Context, Result, ensure};
use serde_json::Value;

pub(crate) const COVERAGE_NOTICE: &str = "Solana account batches may observe different slots; balances and DeFi totals are not an atomic chain snapshot";

#[derive(Clone, Copy)]
pub(crate) struct Slots {
    pub first: u64,
    pub last: u64,
}
impl From<u64> for Slots {
    fn from(slot: u64) -> Self {
        Self {
            first: slot,
            last: slot,
        }
    }
}
impl Slots {
    pub fn parse(result: &Value) -> Result<Self> {
        let point = result["context"]["slot"].as_u64();
        let Some(range) = result["context"].get("slotRange") else {
            return Ok(point
                .context("Account snapshot missing context slot")?
                .into());
        };
        let first = range["min"]
            .as_u64()
            .context("Snapshot missing minimum observed slot")?;
        let last = range["max"]
            .as_u64()
            .context("Snapshot missing maximum observed slot")?;
        let slots = Self { first, last };
        ensure!(
            first <= last && point == slots.shared(),
            "Invalid snapshot observation range"
        );
        Ok(slots)
    }
    pub fn shared(self) -> Option<u64> {
        (self.first == self.last).then_some(self.first)
    }
    pub fn description(self) -> String {
        if self.first == self.last {
            format!("slot {}", self.first)
        } else {
            format!(
                "slots {}–{} (independent RPC batches)",
                self.first, self.last
            )
        }
    }
}
