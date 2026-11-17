//! One-shot CLI collection. Each adapter keeps its own bootstrap and guards.
use super::adapters;
use crate::{
    config::Config,
    model::{ChainStatus, Portfolio},
};
use anyhow::Result;
use jiff::Timestamp;

pub async fn snapshot(config: &Config) -> Result<Portfolio> {
    let runtimes = adapters(config)?;
    let mut portfolio = Portfolio::default();
    for runtime in runtimes {
        let collection =
            crate::scheduling::collection::Collection::new(runtime.collection.clone(), None);
        let read = async {
            let cursor = runtime.adapter.head().await?;
            let sources = runtime.adapter.read_sources(cursor).await;
            Ok::<_, anyhow::Error>((cursor, sources))
        };
        let result = collection
            .run(
                async {
                    let (_, result) = tokio::join!(runtime.adapter.bootstrap(), read);
                    result
                },
                None,
            )
            .await;
        let (cursor, results) = match result {
            Ok(result) => result?,
            Err(error) => {
                portfolio
                    .errors
                    .insert(format!("{}/collection", runtime.id), format!("{error:#}"));
                continue;
            }
        };
        portfolio.chains.insert(
            runtime.id.clone(),
            ChainStatus {
                cursor: Some(cursor),
                snapshot_cursor: None,
                last_head_at: Some(Timestamp::now()),
                next_refresh_cursor: Some(cursor.saturating_add(runtime.refresh_every)),
                refreshing: false,
                progress: None,
            },
        );
        let observed = results
            .iter()
            .filter_map(|(_, result)| result.as_ref().ok().and_then(|s| s.state_cursor))
            .max()
            .unwrap_or(cursor);
        portfolio
            .chains
            .get_mut(&runtime.id)
            .unwrap()
            .next_refresh_cursor = Some(observed.saturating_add(runtime.refresh_every));
        portfolio.apply_batch(&runtime.id, results);
    }
    portfolio.sample();
    Ok(portfolio)
}
