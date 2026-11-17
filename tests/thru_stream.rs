#[path = "support/thru.rs"]
mod fixture;

use crypto_portfolio_tui::{
    chains::thru::addresses::{self, TOKEN_PROGRAM},
    config::Config,
    model::{ChainStatus, collection::CollectionScope},
    tracker::{self, Engine},
};
use fixture::{frame, proto, raw, wallet};
use prost::Message;
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    time::{sleep, timeout},
};

const WAIT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct ServerState {
    polled_height: AtomicU64,
    polls: AtomicUsize,
}

async fn serve(
    stream: TcpStream,
    state: Arc<ServerState>,
    subscriptions: mpsc::Sender<mpsc::Sender<Vec<u8>>>,
    block_time: i64,
) -> std::io::Result<()> {
    let mut stream = BufReader::new(stream);
    let mut line = String::new();
    stream.read_line(&mut line).await?;
    let path = line.split_whitespace().nth(1).unwrap().to_owned();
    let mut len = 0;
    loop {
        line.clear();
        if stream.read_line(&mut line).await? == 0 || line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            len = value.trim().parse().unwrap();
        }
    }
    let mut request = vec![0; len];
    stream.read_exact(&mut request).await?;
    let stream = stream.get_mut();
    let headers =
        "HTTP/1.1 200 OK\r\nContent-Type: application/grpc-web+proto\r\nConnection: close\r\n";
    if path == "/thru.services.v1.StreamingService/StreamHeight" {
        assert_eq!(request, frame(0, &[]));
        stream
            .write_all(format!("{headers}Transfer-Encoding: chunked\r\n\r\n").as_bytes())
            .await?;
        let (send, mut chunks) = mpsc::channel::<Vec<u8>>(8);
        subscriptions.send(send).await.unwrap();
        loop {
            tokio::select! {
                _ = stream.read_u8() => return Ok(()),
                chunk = chunks.recv() => {
                    let Some(chunk) = chunk else { return stream.shutdown().await };
                    stream.write_all(format!("{:x}\r\n", chunk.len()).as_bytes()).await?;
                    stream.write_all(&chunk).await?;
                    stream.write_all(b"\r\n").await?;
                }
            }
        }
    }
    let method = path
        .strip_prefix("/thru.services.v1.QueryService/")
        .unwrap();
    let payload = match method {
        "GetChainInfo" => proto::ChainInfo { chain_id: 2 }.encode_to_vec(),
        "GetHeight" => {
            state.polls.fetch_add(1, Relaxed);
            proto::Height {
                finalized: state.polled_height.load(Relaxed),
            }
            .encode_to_vec()
        }
        "GetBlock" => {
            let query = proto::BlockRequest::decode(&request[5..]).unwrap();
            assert_eq!((query.view, query.min_consensus), (1, 3));
            proto::Block {
                header: Some(proto::BlockHeader {
                    slot: query.slot,
                    block_hash: Some(fixture::pubkey(&wallet())),
                    block_time: Some(proto::Timestamp {
                        seconds: block_time,
                        nanos: 0,
                    }),
                    chain_id: 2,
                }),
            }
            .encode_to_vec()
        }
        "BatchGetRawAccounts" => {
            let query = proto::BatchRequest::decode(&request[5..]).unwrap();
            let slot = query.version_context.unwrap().slot.unwrap();
            let owner = addresses::encode(&[0; 32]);
            let accounts = query
                .items
                .into_iter()
                .filter_map(|item| {
                    let key = addresses::encode(&item.address.unwrap().value.try_into().unwrap());
                    let value = match key.as_str() {
                        TOKEN_PROGRAM => raw(&key, &owner, vec![1, 2, 3], 0, 1, slot),
                        _ if key == wallet() => raw(&key, &owner, vec![], 1_500_000_000, 0, slot),
                        _ => return None,
                    };
                    Some(proto::BatchEntry {
                        key,
                        value: Some(value),
                    })
                })
                .collect();
            proto::BatchResponse { accounts }.encode_to_vec()
        }
        _ => panic!("Unexpected Thru RPC {method}"),
    };
    let mut response = frame(0, &payload);
    response.extend(frame(0x80, b"grpc-status:0\r\n"));
    stream
        .write_all(format!("{headers}Content-Length: {}\r\n\r\n", response.len()).as_bytes())
        .await?;
    stream.write_all(&response).await
}

fn height(slot: u64) -> Vec<u8> {
    frame(0, &proto::Height { finalized: slot }.encode_to_vec())
}

async fn wait_for(engine: &mut Engine, predicate: impl Fn(&ChainStatus) -> bool) {
    let ready = timeout(
        WAIT,
        engine
            .state
            .wait_for(|portfolio| predicate(&portfolio.chains["thru"])),
    )
    .await
    .is_ok_and(|result| result.is_ok());
    assert!(
        ready,
        "Thru status: {:?}, errors: {:?}",
        engine.state.borrow().chains,
        engine.state.borrow().errors,
    );
}

#[tokio::test]
async fn finalized_stream_drives_guarded_refreshes_and_recovers_through_polling() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config: Config = toml::from_str(&format!(
        r#"[[wallets]]
label = "Stream test"
address = "{}"
chains = ["thru"]

[chains.thru]
rpc_url = "http://{}"
poll_interval_ms = 100
refresh_every_slots = 100

[chains.thru.protocols]
clob = false
amm = false
"#,
        wallet(),
        listener.local_addr().unwrap(),
    ))
    .unwrap();
    let state = Arc::new(ServerState::default());
    state.polled_height.store(300, Relaxed);
    let (subscriptions, mut connections) = mpsc::channel(4);
    let listener_task = tokio::spawn({
        let state = state.clone();
        async move {
            let block_time = jiff::Timestamp::now().as_second();
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                tokio::spawn(serve(
                    stream,
                    state.clone(),
                    subscriptions.clone(),
                    block_time,
                ));
            }
        }
    });
    let mut engine = Engine::start(tracker::adapters(&config).unwrap(), None).unwrap();

    let first = timeout(WAIT, connections.recv()).await.unwrap().unwrap();
    wait_for(&mut engine, |status| status.snapshot_cursor == Some(300)).await;
    let update = height(301);
    first.send(update[..3].to_vec()).await.unwrap();
    first.send(update[3..].to_vec()).await.unwrap();
    wait_for(&mut engine, |status| status.cursor == Some(301)).await;
    let polls = state.polls.load(Relaxed);
    sleep(Duration::from_millis(350)).await;
    assert_eq!(state.polls.load(Relaxed), polls);
    assert_eq!(
        engine.state.borrow().chains["thru"].snapshot_cursor,
        Some(300)
    );

    first
        .send([height(301), height(450)].concat())
        .await
        .unwrap();
    wait_for(&mut engine, |status| status.snapshot_cursor == Some(450)).await;
    assert_eq!(state.polls.load(Relaxed), polls);

    state.polled_height.store(600, Relaxed);
    drop(first);
    wait_for(&mut engine, |status| status.snapshot_cursor == Some(600)).await;
    assert!(state.polls.load(Relaxed) > polls);

    let second = timeout(WAIT, connections.recv()).await.unwrap().unwrap();
    second.send(height(750)).await.unwrap();
    wait_for(&mut engine, |status| status.snapshot_cursor == Some(750)).await;
    assert!(engine.state.borrow().errors.is_empty());

    engine.select_scope(CollectionScope {
        chain: Some("solana".into()),
        wallet: None,
    });
    timeout(WAIT, second.closed()).await.unwrap();
    drop(engine);
    listener_task.abort();
}
