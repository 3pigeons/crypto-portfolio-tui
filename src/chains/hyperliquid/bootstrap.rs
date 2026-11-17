//! Session-only perp venue identities. Spot metadata and marks share one fresh
//! response in the periodic reader; there is no separate spot registry request.
use super::Hyperliquid;
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::collections::BTreeSet;

#[derive(Clone)]
pub(super) struct Dex {
    pub name: String,
    pub collateral: u64,
}

impl Hyperliquid {
    pub(super) async fn bootstrap_perp_dexes(&self) -> Result<&Vec<Dex>> {
        self.dexes
            .get_or_try_init(|| async {
                if !self.config.perpetuals {
                    return Ok(Vec::new());
                }
                let (venues, metas) = crate::scheduling::parallel(
                    ("perp venues", self.info(json!({"type":"perpDexs"}))),
                    ("perp metadata", self.info(json!({"type":"allPerpMetas"}))),
                )
                .await?;
                let venues = venues
                    .as_array()
                    .context("Invalid HyperCore DEX directory")?;
                let metas = metas
                    .as_array()
                    .context("Invalid HyperCore perp metadata")?;
                ensure!(
                    !venues.is_empty() && venues.len() <= 256 && venues.len() == metas.len(),
                    "HyperCore DEX directory and metadata do not agree"
                );
                ensure!(venues[0].is_null(), "Missing native HyperCore DEX");
                let mut names = BTreeSet::new();
                let mut dexes = Vec::new();
                for (venue, meta) in venues.iter().zip(metas) {
                    let name = if venue.is_null() {
                        ""
                    } else {
                        venue["name"]
                            .as_str()
                            .context("Missing HyperCore DEX name")?
                    };
                    ensure!(
                        name.len() <= 32
                            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                            && names.insert(name.to_owned()),
                        "Invalid/duplicate HyperCore DEX name"
                    );
                    let assets = meta["universe"]
                        .as_array()
                        .context("Missing perp universe")?;
                    for asset in assets {
                        let coin = asset["name"].as_str().context("Missing perp asset name")?;
                        ensure!(
                            if name.is_empty() {
                                !coin.contains(':')
                            } else {
                                coin.starts_with(&format!("{name}:"))
                            },
                            "Perp metadata belongs to another DEX"
                        );
                    }
                    if self
                        .config
                        .perp_dexes
                        .as_ref()
                        .is_none_or(|selected| selected.iter().any(|v| v == name))
                    {
                        dexes.push(Dex {
                            name: name.into(),
                            collateral: meta["collateralToken"]
                                .as_u64()
                                .context("Missing DEX collateral token")?,
                        });
                    }
                }
                if let Some(selected) = &self.config.perp_dexes {
                    ensure!(
                        selected.iter().all(|name| names.contains(name)),
                        "Unknown configured HyperCore perp DEX"
                    );
                }
                Ok(dexes)
            })
            .await
    }
}
