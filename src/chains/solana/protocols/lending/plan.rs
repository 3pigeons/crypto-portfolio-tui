//! Identities retained between lending discovery and the final account read.
#[derive(Clone, Debug)]
pub enum LendingPlan {
    JupEarn { address: String, receipt: String },
    JupBorrow { address: String, receipt: String },
    Project0 { address: String },
}
impl LendingPlan {
    pub fn address(&self) -> &str {
        match self {
            Self::JupEarn { address, .. }
            | Self::JupBorrow { address, .. }
            | Self::Project0 { address } => address,
        }
    }
    pub(crate) fn receipt(&self) -> Option<&String> {
        match self {
            Self::JupEarn { receipt, .. } | Self::JupBorrow { receipt, .. } => Some(receipt),
            Self::Project0 { .. } => None,
        }
    }
}
