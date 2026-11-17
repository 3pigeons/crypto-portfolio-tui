//! Explicit live profiling. Never run by the offline test suite.
use anyhow::{Context, Result, bail};
use clap::Parser;
use crypto_portfolio_tui::{chains::solana::Solana, config::Config, tracker::ChainAdapter};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    time::Instant,
};

#[derive(Parser)]
struct Args {
    config: PathBuf,
    label: Option<String>,
    #[arg(long)]
    expect_mint: Vec<String>,
    #[arg(long)]
    expect_account: Vec<String>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let config = Config::load(&args.config)?;
    let settings = config
        .chains
        .get("solana")
        .and_then(|settings| settings.as_solana())
        .context("Config has no Solana wallets")?;
    let adapter = Solana::new(settings.clone(), config.tokens.clone())?;
    let wallets: Vec<_> = settings
        .wallets
        .iter()
        .filter(|wallet| {
            args.label
                .as_ref()
                .is_none_or(|label| label == &wallet.label)
        })
        .collect();
    if wallets.is_empty() {
        bail!("No wallet matches the selected label");
    }
    let mut failed = false;
    // Profile each wallet independently; a large wallet cannot hide behind an
    // empty one, and all profiles retain the configured provider budgets.
    for wallet in wallets {
        let mut reader = adapter.clone();
        reader.config.wallets = vec![wallet.clone()];
        let before = reader.rpc_statistics();
        let start = Instant::now();
        let result = tokio::time::timeout(std::time::Duration::from_secs(180), async {
            let head = reader.head().await?;
            Ok::<_, anyhow::Error>(reader.read_sources(head).await)
        })
        .await;
        let mut sources = BTreeMap::new();
        let mut errors = 0;
        let mut diagnostics = Vec::new();
        let mut held_mints = BTreeSet::new();
        let mut position_accounts = BTreeSet::new();
        let status = match result {
            Ok(Ok(results)) => {
                for (_, result) in results {
                    match result {
                        Ok(source) => {
                            for position in &source.positions {
                                position_accounts.extend(position.accounts.iter().cloned());
                                position_accounts.insert(position.id.clone());
                                if source.source == "Wallet"
                                    && position.amount.is_some_and(|amount| amount > 0.into())
                                    && let Some(mint) = &position.mint
                                {
                                    held_mints.insert(mint.clone());
                                }
                            }
                            sources.insert(source.source, json!({
                                "positions":source.positions.len(),
                                "nonzero_positions":source.positions.iter().filter(|position|
                                    position.amount.is_some_and(|amount| !amount.is_zero())
                                    || position.components.iter().any(|component| !component.amount.is_zero())
                                    || position.net_usd.is_some_and(|amount| !amount.is_zero())
                                    || position.assets_usd.is_some_and(|amount| !amount.is_zero())
                                    || position.debt_usd.is_some_and(|amount| !amount.is_zero())
                                ).count(),
                                "state_slot":source.state_cursor,
                                "notices":source.notices.len(),
                                "unknown_positions":source.positions.iter().filter(|position| position.valuation_error.is_some()).count(),
                            }));
                        }
                        Err(error) => {
                            errors += 1;
                            diagnostics.push(
                                format!("{error:#}")
                                    .replace(&reader.config.rpc_url, "<rpc>")
                                    .replace(&wallet.address, "<wallet>"),
                            );
                        }
                    }
                }
                if errors == 0 { "complete" } else { "failed" }
            }
            Ok(Err(error)) => {
                errors = 1;
                diagnostics.push(
                    format!("{error:#}")
                        .replace(&reader.config.rpc_url, "<rpc>")
                        .replace(&wallet.address, "<wallet>"),
                );
                "head_failed"
            }
            Err(_) => {
                errors = 1;
                diagnostics.push("Collection exceeded the 180-second benchmark limit".into());
                "timeout"
            }
        };
        failed |= errors > 0;
        let expectations_met = args
            .expect_mint
            .iter()
            .all(|mint| held_mints.contains(mint))
            && args
                .expect_account
                .iter()
                .all(|account| position_accounts.contains(account));
        failed |= !expectations_met;
        let attempts: BTreeMap<_, _> = reader
            .rpc_statistics()
            .into_iter()
            .map(|(method, count)| {
                (
                    method,
                    count - before.get(method).copied().unwrap_or_default(),
                )
            })
            .collect();
        // Omit wallet addresses and RPC URLs; diagnostics above are redacted.
        println!(
            "{}",
            json!({"label":wallet.label,"status":status,
            "elapsed_ms":start.elapsed().as_millis(),"source_errors":errors,
                "sources":sources,"rpc_statistics":attempts,"diagnostics":diagnostics,
                "expectations_met":expectations_met})
        );
    }
    if failed {
        bail!("One or more Solana benchmark profiles failed; inspect the JSON results");
    }
    Ok(())
}
