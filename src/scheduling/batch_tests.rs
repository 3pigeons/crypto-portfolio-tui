use super::{ReadBatch, parallel};
use anyhow::{Result, bail};
use std::{sync::Mutex, time::Duration};

#[tokio::test]
async fn ready_reads_share_rounds_and_dependent_results_return_to_their_owner() -> Result<()> {
    let batch = ReadBatch::<u32, u32>::default();
    let rounds = Mutex::new(Vec::new());
    let work = parallel(
        ("first reader", async {
            let roots = batch.read(vec![1, 2]).await?;
            assert_eq!(roots, [10, 20]);
            batch.read(vec![roots[1]]).await
        }),
        ("second reader", async {
            let roots = batch.read(vec![3]).await?;
            assert_eq!(roots, [30]);
            batch.read(vec![roots[0]]).await
        }),
    );
    let result = batch
        .run(work, |inputs| {
            rounds.lock().unwrap().push(inputs.clone());
            async move { Ok(inputs.into_iter().map(|v| v * 10).collect()) }
        })
        .await?;
    assert_eq!(result, (vec![200], vec![300]));
    assert_eq!(*rounds.lock().unwrap(), [vec![1, 2, 3], vec![20, 30]]);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn an_api_wait_does_not_hold_ready_reads_or_add_a_batching_delay() -> Result<()> {
    let batch = ReadBatch::<u32, u32>::default();
    let rounds = Mutex::new(Vec::new());
    let started = tokio::time::Instant::now();
    let work = parallel(
        ("RPC", async { batch.read(vec![1]).await }),
        ("API then RPC", async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            batch.read(vec![2]).await
        }),
    );
    batch
        .run(work, |inputs| {
            rounds
                .lock()
                .unwrap()
                .push((started.elapsed(), inputs.clone()));
            async move { Ok(inputs) }
        })
        .await?;
    assert_eq!(
        *rounds.lock().unwrap(),
        [(Duration::ZERO, vec![1]), (Duration::from_secs(1), vec![2]),]
    );
    Ok(())
}

#[tokio::test]
async fn transport_failure_short_replies_and_reader_failure_cancel_the_scope() {
    for short in [false, true] {
        let batch = ReadBatch::<u32, u32>::default();
        let work = parallel(
            ("one", async { batch.read(vec![1]).await }),
            ("two", async { batch.read(vec![2]).await }),
        );
        let error = batch
            .run(work, |_| async move {
                if short {
                    Ok(vec![1])
                } else {
                    bail!("transport rejected")
                }
            })
            .await
            .unwrap_err();
        assert!(error.to_string().contains(if short {
            "Incomplete"
        } else {
            "transport rejected"
        }));
    }
    let batch = ReadBatch::<u32, u32>::default();
    let work = parallel(
        ("pending read", async { batch.read(vec![1]).await }),
        ("invalid identity", async {
            Err::<(), _>(anyhow::anyhow!("wrong owner"))
        }),
    );
    let error = batch
        .run(work, |_| async {
            panic!("Failed reader must cancel unsent requests")
        })
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("wrong owner"));
}
