//! Session metadata and address directories. Bootstrap never caches balances,
//! exchange rates, or prices. New receipt mints refresh the relevant directory.
use super::Solana;
use crate::chains::solana::{
    jupiter::Registry,
    protocols::{
        lp::accounts::{Bytes, discriminator, key_bytes},
        positions::{kamino_liquidity, save},
    },
};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use tokio::sync::Mutex;

pub(crate) struct Bootstrap {
    pub registry: Option<Arc<Registry>>,
    pub registry_error: Option<String>,
}
impl Solana {
    pub(crate) async fn bootstrap(&self) -> Bootstrap {
        match self.jupiter.bootstrap_registry().await {
            Ok(registry) => Bootstrap {
                registry: Some(registry.clone()),
                registry_error: None,
            },
            Err(error) => Bootstrap {
                registry: None,
                registry_error: Some(error.clone()),
            },
        }
    }
}

/// Only address mappings survive refreshes. No cached balance, supply, share
/// quantity, or exchange rate can be used by portfolio valuation.
#[derive(Default)]
pub(crate) struct BootstrapState {
    strategy_directory: Mutex<Option<ReceiptDirectory>>,
    earn_directory: Mutex<Option<ReceiptDirectory>>,
    save_directory: Mutex<Option<ReceiptDirectory>>,
}
struct ReceiptDirectory {
    addresses_by_receipt: BTreeMap<String, String>,
    discovered_slot: u64,
    checked_receipts: BTreeSet<String>,
}

#[derive(Clone, Copy)]
enum DirectoryKind {
    KaminoStrategy,
    JupLendEarn,
    SaveReserve,
}
impl DirectoryKind {
    fn program(self) -> &'static str {
        match self {
            Self::KaminoStrategy => kamino_liquidity::PROGRAM,
            Self::JupLendEarn => crate::chains::solana::protocols::lending::juplend::EARN,
            Self::SaveReserve => save::PROGRAM,
        }
    }
    fn filters(self) -> serde_json::Value {
        let name = match self {
            Self::KaminoStrategy => "WhirlpoolStrategy",
            Self::JupLendEarn => "Lending",
            Self::SaveReserve => {
                return json!([
                    {"dataSize":619},
                    {"memcmp":{"offset":0,"bytes":bs58::encode([1]).into_string()}},
                ]);
            }
        };
        json!([{"memcmp":{"offset":0,"bytes":bs58::encode(discriminator(name)).into_string()}}])
    }
    fn receipt_offset(self) -> usize {
        match self {
            Self::KaminoStrategy => 720,
            Self::JupLendEarn => 40,
            Self::SaveReserve => 227,
        }
    }
}

impl Solana {
    /// Bootstrap the strategy address directory lazily. Known receipts reuse
    /// it; a newly encountered receipt refreshes the directory before reading
    /// its strategy. Final state and ownership are always revalidated at S.
    pub(crate) async fn strategy_addresses(
        &self,
        candidates: &BTreeSet<String>,
        minimum_slot: u64,
    ) -> Result<(Vec<(String, String)>, u64)> {
        self.receipt_addresses(DirectoryKind::KaminoStrategy, candidates, minimum_slot)
            .await
    }

    pub(crate) async fn earn_addresses(
        &self,
        candidates: &BTreeSet<String>,
        minimum_slot: u64,
    ) -> Result<(Vec<(String, String)>, u64)> {
        self.receipt_addresses(DirectoryKind::JupLendEarn, candidates, minimum_slot)
            .await
    }

    /// Save reserve identities are session metadata, just like Earn/strategies.
    /// A newly seen unmatched receipt can refresh the directory; known misses
    /// do not trigger the same full scan on every portfolio refresh.
    pub(crate) async fn save_addresses(
        &self,
        candidates: &BTreeSet<String>,
        minimum_slot: u64,
    ) -> Result<(Vec<(String, String)>, u64)> {
        self.receipt_addresses(DirectoryKind::SaveReserve, candidates, minimum_slot)
            .await
    }

    async fn receipt_addresses(
        &self,
        kind: DirectoryKind,
        candidates: &BTreeSet<String>,
        minimum_slot: u64,
    ) -> Result<(Vec<(String, String)>, u64)> {
        if candidates.is_empty() {
            return Ok((Vec::new(), minimum_slot));
        }
        let cache = match kind {
            DirectoryKind::KaminoStrategy => &self.bootstrap_state.strategy_directory,
            DirectoryKind::JupLendEarn => &self.bootstrap_state.earn_directory,
            DirectoryKind::SaveReserve => &self.bootstrap_state.save_directory,
        };
        let mut cached = cache.lock().await;
        let needs_directory = cached.as_ref().is_none_or(|directory| {
            candidates.iter().any(|mint| {
                !directory.addresses_by_receipt.contains_key(mint)
                    && !directory.checked_receipts.contains(mint)
            })
        });
        if needs_directory {
            let mut directory = self.bootstrap_receipt_directory(kind, minimum_slot).await?;
            if let Some(previous) = cached.as_ref() {
                directory
                    .checked_receipts
                    .extend(previous.checked_receipts.iter().cloned());
            }
            *cached = Some(directory);
        }
        let directory = cached.as_mut().expect("receipt directory initialized");
        directory
            .checked_receipts
            .extend(candidates.iter().cloned());
        let matches = candidates
            .iter()
            .filter_map(|receipt| {
                directory
                    .addresses_by_receipt
                    .get(receipt)
                    .map(|address| (address.clone(), receipt.clone()))
            })
            .collect();
        Ok((matches, minimum_slot.max(directory.discovered_slot)))
    }

    async fn bootstrap_receipt_directory(
        &self,
        kind: DirectoryKind,
        minimum_slot: u64,
    ) -> Result<ReceiptDirectory> {
        let options = json!({
            "encoding": "base64",
            "withContext": true,
            "commitment": self.config.commitment,
            "minContextSlot": minimum_slot,
            "dataSlice": {"offset": kind.receipt_offset(), "length": 32},
            "filters": kind.filters(),
        });
        let response = self
            .rpc("getProgramAccounts", json!([kind.program(), options]))
            .await?;
        let slot = response["context"]["slot"]
            .as_u64()
            .context("Receipt directory slot missing")?;
        ensure!(slot >= minimum_slot, "Receipt directory slot regressed");
        let mut addresses = BTreeMap::new();
        for entry in response["value"]
            .as_array()
            .context("Invalid receipt directory response")?
        {
            let address = entry["pubkey"]
                .as_str()
                .context("Receipt directory address missing")?;
            key_bytes(address)?;
            let bytes = Bytes::account(&entry["account"], kind.program(), None)?;
            ensure!(bytes.0.len() == 32, "Receipt directory mint slice invalid");
            let receipt = bytes.key(0)?;
            ensure!(
                addresses.insert(receipt, address.to_owned()).is_none(),
                "Multiple protocol accounts for one receipt mint"
            );
        }
        Ok(ReceiptDirectory {
            addresses_by_receipt: addresses,
            discovered_slot: slot,
            checked_receipts: BTreeSet::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde_json::Value;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate, matchers::method};
    fn key(n: u8) -> String {
        bs58::encode([n; 32]).into_string()
    }
    #[tokio::test]
    async fn strategy_addresses_bootstrap_once_and_refresh_when_a_new_receipt_appears() {
        let server = MockServer::start().await;
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        Mock::given(method("POST"))
            .respond_with(move |request: &Request| {
                let body: Value = request.body_json().unwrap();
                assert_eq!(body["method"], "getProgramAccounts");
                assert_eq!(
                    body["params"][1]["dataSlice"],
                    json!({"offset":720,"length":32})
                );
                let round = counter.fetch_add(1, Ordering::SeqCst);
                let count = if round == 0 { 1 } else { 2 };
                let entries=(1..=count).map(|n|json!({"pubkey":key(n+10),"account":{
                "owner":kamino_liquidity::PROGRAM,"data":[STANDARD.encode([n;32]),"base64"]
            }})).collect::<Vec<_>>();
                ResponseTemplate::new(200).set_body_json(
                    json!({"result":{"context":{"slot":body["params"][1]["minContextSlot"].as_u64().unwrap()+round as u64},"value":entries}}),
                )
            })
            .expect(2)
            .mount(&server)
            .await;
        let config: Config = toml::from_str(&format!(
            r#"[[wallets]]
label="Test"
address="{1}"
chains = ["solana"]


[chains.solana]
rpc_url="{0}"
refresh_every_slots=20
[chains.solana.rpc]
"#,
            server.uri(),
            key(42)
        ))
        .unwrap();
        let adapter = Solana::new(
            config.chains["solana"].as_solana().unwrap().clone(),
            config.tokens,
        )
        .unwrap();
        let first = BTreeSet::from([key(1)]);
        assert_eq!(
            adapter.strategy_addresses(&first, 100).await.unwrap().0,
            vec![(key(11), key(1))]
        );
        // A later head does not make cached quantities available: only addresses
        // are returned, and that later minimum must be used in the state reads.
        let (addresses, minimum) = adapter
            .clone()
            .strategy_addresses(&first, 120)
            .await
            .unwrap();
        assert_eq!(addresses, vec![(key(11), key(1))]);
        assert_eq!(minimum, 120);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let second = BTreeSet::from([key(1), key(2)]);
        // Discovery contexts in this mock remain >= the requested lower bound.
        let addresses = adapter.strategy_addresses(&second, 120).await.unwrap().0;
        assert_eq!(addresses, vec![(key(11), key(1)), (key(12), key(2))]);
        adapter.strategy_addresses(&second, 130).await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn save_directory_reuses_known_receipts_and_misses_but_discovers_new_receipts() {
        let server = MockServer::start().await;
        let calls = Arc::new(AtomicUsize::new(0));
        let observed = calls.clone();
        Mock::given(method("POST"))
            .respond_with(move |request: &Request| {
                let body: Value = request.body_json().unwrap();
                assert_eq!(body["method"], "getProgramAccounts");
                assert_eq!(body["params"][0], save::PROGRAM);
                assert_eq!(
                    body["params"][1]["dataSlice"],
                    json!({"offset":227,"length":32})
                );
                assert_eq!(body["params"][1]["filters"][0], json!({"dataSize":619}));
                let round = observed.fetch_add(1, Ordering::SeqCst);
                let count = if round == 0 { 1 } else { 2 };
                let entries = (1..=count)
                    .map(|n| {
                        json!({"pubkey":key(n+10),"account":{
                            "owner":save::PROGRAM,"data":[STANDARD.encode([n;32]),"base64"]
                        }})
                    })
                    .collect::<Vec<_>>();
                ResponseTemplate::new(200).set_body_json(json!({"result":{
                    "context":{"slot":body["params"][1]["minContextSlot"]},"value":entries
                }}))
            })
            .expect(2)
            .mount(&server)
            .await;
        let config: Config = toml::from_str(&format!(
            "[[wallets]]\nlabel='Test'\naddress='{1}'\nchains = [\"solana\"]\n\n[chains.solana]\nrpc_url='{0}'\n[chains.solana.rpc]\n",
            server.uri(), key(42)
        )).unwrap();
        let adapter = Solana::new(
            config.chains["solana"].as_solana().unwrap().clone(),
            config.tokens,
        )
        .unwrap();
        assert!(
            adapter
                .save_addresses(&BTreeSet::new(), 100)
                .await
                .unwrap()
                .0
                .is_empty()
        );
        let first = BTreeSet::from([key(1), key(99)]);
        assert_eq!(
            adapter.save_addresses(&first, 100).await.unwrap().0,
            vec![(key(11), key(1))]
        );
        let (identities, minimum) = adapter.clone().save_addresses(&first, 200).await.unwrap();
        assert_eq!(identities, vec![(key(11), key(1))]);
        assert_eq!(minimum, 200);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let second = BTreeSet::from([key(1), key(2), key(99)]);
        assert_eq!(
            adapter.save_addresses(&second, 200).await.unwrap().0,
            vec![(key(11), key(1)), (key(12), key(2))]
        );
        adapter.save_addresses(&second, 300).await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
