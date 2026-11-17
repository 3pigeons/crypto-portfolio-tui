//! Shared execution mechanics. Adapters declare dependency graphs and endpoint
//! budgets; this module knows nothing about RPC methods, chains or balances.
mod batch;
mod budget;
mod capacity;
pub mod collection;
mod dag;
mod fanout;
mod packing;
mod parallel;
mod providers;

pub use batch::ReadBatch;
pub use budget::{Endpoint, Request, RequestPolicy};
pub use capacity::Permit;
pub use dag::{Dag, Node};
pub use fanout::{ordered, try_ordered, unordered};
pub use packing::pack;
pub use parallel::{parallel, parallel3, parallel4, settle, settle3, settle4};
pub(crate) use providers::Providers;

#[cfg(test)]
mod batch_tests;
#[cfg(test)]
mod tests;
