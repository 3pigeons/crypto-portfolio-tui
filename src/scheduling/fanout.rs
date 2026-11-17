//! Bounded fan-out. Ready work replaces any completed member immediately;
//! ordered variants restore input order after execution.
use anyhow::Result;
use futures_util::{StreamExt, TryStreamExt, stream};
use std::future::Future;

pub async fn ordered<F: Future>(limit: usize, jobs: impl IntoIterator<Item = F>) -> Vec<F::Output> {
    assert!(limit > 0, "Fan-out concurrency must be positive");
    let indexed = jobs
        .into_iter()
        .enumerate()
        .map(|(index, job)| async move { (index, job.await) })
        .collect::<Vec<_>>();
    let mut results = stream::iter(indexed)
        .buffer_unordered(limit)
        .collect::<Vec<_>>()
        .await;
    results.sort_unstable_by_key(|(index, _)| *index);
    results.into_iter().map(|(_, value)| value).collect()
}
pub async fn unordered<F: Future>(
    limit: usize,
    jobs: impl IntoIterator<Item = F>,
) -> Vec<F::Output> {
    assert!(limit > 0, "Fan-out concurrency must be positive");
    stream::iter(jobs).buffer_unordered(limit).collect().await
}
pub async fn try_ordered<T, F: Future<Output = Result<T>>>(
    limit: usize,
    jobs: impl IntoIterator<Item = F>,
) -> Result<Vec<T>> {
    assert!(limit > 0, "Fan-out concurrency must be positive");
    let indexed = jobs
        .into_iter()
        .enumerate()
        .map(|(index, job)| async move { job.await.map(|value| (index, value)) })
        .collect::<Vec<_>>();
    let mut results = stream::iter(indexed)
        .buffer_unordered(limit)
        .try_collect::<Vec<_>>()
        .await?;
    results.sort_unstable_by_key(|(index, _)| *index);
    Ok(results.into_iter().map(|(_, value)| value).collect())
}
