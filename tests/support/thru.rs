#![allow(dead_code)]
#[path = "../../src/chains/thru/proto.rs"]
pub mod proto;
use crypto_portfolio_tui::{
    chains::thru::{
        Thru,
        addresses::{self, TOKEN_PROGRAM},
    },
    config::Config,
};
use jiff::Timestamp;
use prost::Message;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, AtomicUsize, Ordering},
    },
};
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{method, path_regex},
};

pub fn wallet() -> String {
    addresses::encode(&[0x11; 32])
}
pub fn wallet2() -> String {
    addresses::encode(&[0x22; 32])
}
pub fn mint() -> String {
    addresses::encode(&[0x33; 32])
}
pub fn custom() -> String {
    addresses::encode(&[0x44; 32])
}
pub fn other_mint() -> String {
    addresses::encode(&[0x55; 32])
}
pub fn derived(owner: &str, mint: &str) -> String {
    let seed = Sha256::new()
        .chain_update(addresses::decode(owner).unwrap())
        .chain_update(addresses::decode(mint).unwrap())
        .chain_update([0u8; 32])
        .finalize();
    addresses::encode(
        &Sha256::new()
            .chain_update(addresses::decode(TOKEN_PROGRAM).unwrap())
            .chain_update([0])
            .chain_update(seed)
            .finalize()
            .into(),
    )
}
pub fn frame(flag: u8, bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![flag];
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(bytes);
    out
}
pub fn response(value: impl Message) -> ResponseTemplate {
    let mut body = frame(0, &value.encode_to_vec());
    body.extend(frame(0x80, b"grpc-status:0\r\ngrpc-message:\r\n"));
    ResponseTemplate::new(200)
        .insert_header("content-type", "application/grpc-web+proto")
        .set_body_bytes(body)
}
pub fn decode<T: Message + Default>(request: &Request) -> T {
    assert_eq!(request.body[0], 0);
    assert_eq!(
        u32::from_be_bytes(request.body[1..5].try_into().unwrap()) as usize,
        request.body.len() - 5
    );
    T::decode(&request.body[5..]).unwrap()
}
pub fn pubkey(value: &str) -> proto::Pubkey {
    proto::Pubkey {
        value: addresses::decode(value).unwrap().to_vec(),
    }
}
pub fn raw(
    address: &str,
    owner: &str,
    data: Vec<u8>,
    balance: u64,
    flags: u8,
    slot: u64,
) -> proto::RawAccount {
    let mut meta = vec![0; 64];
    meta[..4].copy_from_slice(&[0xa3, 0xc7, 1, flags]);
    meta[4..8].copy_from_slice(&(data.len() as u32).to_le_bytes());
    meta[8..16].copy_from_slice(&7u64.to_le_bytes());
    meta[16..48].copy_from_slice(&addresses::decode(owner).unwrap());
    meta[48..56].copy_from_slice(&balance.to_le_bytes());
    proto::RawAccount {
        address: Some(pubkey(address)),
        raw_meta: meta,
        raw_data: Some(data),
        version_context: Some(proto::AccountContext {
            slot: Some(slot - 1),
            seq: Some(7),
        }),
    }
}
pub fn token(mint: &str, owner: &str, amount: u64) -> Vec<u8> {
    let mut data = vec![2];
    data.extend(addresses::decode(mint).unwrap());
    data.extend(addresses::decode(owner).unwrap());
    data.extend(amount.to_le_bytes());
    data.push(0);
    data
}
pub fn mint_data(decimals: u8, ticker: &str) -> Vec<u8> {
    let mut data = vec![0; 116];
    data[0] = 1;
    data[1] = decimals;
    data[107] = ticker.len() as u8;
    data[108..108 + ticker.len()].copy_from_slice(ticker.as_bytes());
    data
}

pub struct State {
    pub fault: Mutex<Option<&'static str>>,
    pub chain_id: AtomicU32,
    pub block_reads: AtomicUsize,
    pub batch_size: AtomicUsize,
    pub slots: Mutex<Vec<u64>>,
    pub methods: Mutex<BTreeMap<String, usize>>,
    pub started: i64,
}
impl State {
    pub fn fault(&self, value: &'static str) {
        *self.fault.lock().unwrap() = Some(value);
    }
    pub fn clear(&self) {
        *self.fault.lock().unwrap() = None;
    }
    pub fn count(&self, name: &str) -> usize {
        *self.methods.lock().unwrap().get(name).unwrap_or(&0)
    }
}
pub struct Fixture {
    pub server: MockServer,
    pub state: Arc<State>,
}
impl Fixture {
    pub async fn new() -> Self {
        let server = MockServer::start().await;
        let state = Arc::new(State {
            fault: Mutex::default(),
            chain_id: AtomicU32::new(2),
            block_reads: AtomicUsize::new(0),
            batch_size: AtomicUsize::new(2),
            slots: Mutex::default(),
            methods: Mutex::default(),
            started: Timestamp::now().as_second(),
        });
        let observed = state.clone();
        Mock::given(method("POST"))
            .and(path_regex("^/thru.services.v1.QueryService/"))
            .respond_with(move |request: &Request| rpc(request, &observed))
            .mount(&server)
            .await;
        Self { server, state }
    }
    pub fn config(&self) -> Config {
        toml::from_str(&format!(
            r#"[[wallets]]
label="Betanet"
address="{1}"
chains = ["thru"]


[chains.thru]
rpc_url="{0}"
account_batch_size=2
[chains.thru.protocols]
clob=false
perps=false
amm=false
[chains.thru.tokens]
discover_mints=true
extra=["{2}"]
accounts=["{3}"]
"#,
            self.server.uri(),
            wallet(),
            mint(),
            custom()
        ))
        .unwrap()
    }
    pub fn adapter(&self) -> Thru {
        let config = self.config();
        let crypto_portfolio_tui::config::ChainSettings::Thru(chain) = &config.chains["thru"]
        else {
            panic!()
        };
        Thru::new(chain.clone(), config.tokens).unwrap()
    }
}
fn rpc(request: &Request, state: &State) -> ResponseTemplate {
    let method = request.url.path().rsplit('/').next().unwrap();
    *state
        .methods
        .lock()
        .unwrap()
        .entry(method.into())
        .or_default() += 1;
    let fault = *state.fault.lock().unwrap();
    if fault == Some("grpc-error") {
        return ResponseTemplate::new(200)
            .insert_header("content-type", "application/grpc-web+proto")
            .set_body_bytes(frame(
                0x80,
                b"grpc-status:7\r\ngrpc-message:https://secret.invalid/api?key=SECRET\r\n",
            ));
    }
    match method {
        "GetChainInfo" => response(proto::ChainInfo {
            chain_id: state.chain_id.load(Ordering::SeqCst),
        }),
        "GetHeight" => response(proto::Height { finalized: 300 }),
        "GetBlock" => {
            let q: proto::BlockRequest = decode(request);
            assert_eq!(q.view, 1);
            assert_eq!(q.min_consensus, 3);
            let read = state.block_reads.fetch_add(1, Ordering::SeqCst);
            let hash = if fault == Some("reorg") && read % 2 == 1 {
                q.slot + 1
            } else {
                q.slot
            };
            let mut bytes = vec![0; 32];
            bytes[24..].copy_from_slice(&hash.to_be_bytes());
            response(proto::Block {
                header: Some(proto::BlockHeader {
                    slot: q.slot + u64::from(fault == Some("wrong-slot")),
                    block_hash: Some(proto::Pubkey { value: bytes }),
                    block_time: Some(proto::Timestamp {
                        seconds: state.started,
                        nanos: 0,
                    }),
                    chain_id: if fault == Some("wrong-block-chain") {
                        1
                    } else {
                        2
                    },
                }),
            })
        }
        "ListAccounts" => {
            if fault == Some("catalog-budget") {
                return ResponseTemplate::new(200)
                    .insert_header("content-type", "application/grpc-web+proto")
                    .insert_header("grpc-status", "8")
                    .insert_header(
                        "grpc-message",
                        "database budget; https://secret.invalid/?key=SECRET",
                    )
                    .set_body_bytes(Vec::new());
            }
            let q: proto::ListAccountsRequest = decode(request);
            assert_eq!(q.view, 1);
            assert!(q.version_context.unwrap().current.is_some());
            let filter = q.filter.unwrap();
            assert!(filter.expression.as_ref().unwrap().contains("uint(116)"));
            assert_eq!(
                filter.params["owner_bytes"].bytes_value,
                Some(addresses::decode(TOKEN_PROGRAM).unwrap().to_vec())
            );
            let page = q.page.unwrap();
            assert_eq!(page.page_size, Some(500));
            if fault == Some("empty-registry") {
                return response(proto::ListAccountsResponse::default());
            }
            let second = page.page_token.is_some();
            response(proto::ListAccountsResponse {
                accounts: vec![proto::Account {
                    address: Some(pubkey(&if second { other_mint() } else { mint() })),
                }],
                page: Some(proto::PageResponse {
                    next_page_token: if second { None } else { Some("next".into()) },
                }),
            })
        }
        "BatchGetRawAccounts" => {
            let q: proto::BatchRequest = decode(request);
            assert_eq!(q.view, 4);
            assert!(q.items.len() <= state.batch_size.load(Ordering::SeqCst) + 1);
            let slot = q.version_context.unwrap().slot.unwrap();
            state.slots.lock().unwrap().push(slot);
            let mut accounts = Vec::new();
            for item in q.items {
                let key = addresses::encode(&item.address.unwrap().value.try_into().unwrap());
                let found = if key == TOKEN_PROGRAM {
                    Some(raw(
                        &key,
                        &addresses::encode(&[0; 32]),
                        vec![1, 2, 3],
                        0,
                        1,
                        slot,
                    ))
                } else if key == wallet() {
                    Some(raw(
                        &key,
                        &addresses::encode(&[0; 32]),
                        vec![],
                        if slot == 300 {
                            1_500_000_000
                        } else {
                            2_500_000_000
                        },
                        0,
                        slot,
                    ))
                } else if key == wallet2() {
                    Some(raw(
                        &key,
                        &addresses::encode(&[0; 32]),
                        vec![],
                        500_000_000,
                        0,
                        slot,
                    ))
                } else if key == derived(&wallet(), &mint()) {
                    let body = if fault == Some("closed") {
                        vec![0; 74]
                    } else {
                        token(
                            &mint(),
                            &wallet(),
                            if slot == 300 { 2_500_000 } else { 1_000_000 },
                        )
                    };
                    Some(raw(&key, TOKEN_PROGRAM, body, 0, 0, slot))
                } else if key == derived(&wallet(), &other_mint()) {
                    Some(raw(
                        &key,
                        TOKEN_PROGRAM,
                        token(&other_mint(), &wallet(), 250_000_000),
                        0,
                        0,
                        slot,
                    ))
                } else if key == custom() {
                    Some(raw(
                        &key,
                        TOKEN_PROGRAM,
                        token(
                            &mint(),
                            &if fault == Some("transferred") {
                                wallet2()
                            } else {
                                wallet()
                            },
                            500_000,
                        ),
                        0,
                        0,
                        slot,
                    ))
                } else if key == mint() && fault != Some("missing-mint") {
                    Some(raw(&key, TOKEN_PROGRAM, mint_data(6, "TEST"), 0, 0, slot))
                } else if key == other_mint() {
                    Some(raw(
                        &key,
                        TOKEN_PROGRAM,
                        mint_data(9, "UNKNOWN"),
                        0,
                        0,
                        slot,
                    ))
                } else {
                    None
                };
                if let Some(mut value) = found {
                    match fault {
                        Some("large-balance") => {
                            if value.raw_data.as_ref().is_some_and(|data| data.len() == 74)
                                && key != derived(&wallet(), &other_mint())
                            {
                                value.raw_data.as_mut().unwrap()[65..73]
                                    .copy_from_slice(&u64::MAX.to_le_bytes());
                            }
                            if key == wallet() {
                                value.raw_meta[48..56].copy_from_slice(&u64::MAX.to_le_bytes());
                            }
                        }
                        Some("future-version") => {
                            value.version_context.as_mut().unwrap().slot = Some(slot + 1)
                        }
                        Some("missing-context") => value.version_context = None,
                        Some("bad-sequence") => {
                            value.version_context.as_mut().unwrap().seq = Some(8)
                        }
                        Some("bad-meta") => {
                            value.raw_meta.pop();
                        }
                        Some("missing-data") => value.raw_data = None,
                        Some("bad-length") => value.raw_meta[4] = 255,
                        Some("wrong-address") => value.address = Some(pubkey(&wallet2())),
                        Some("bad-program") if key == TOKEN_PROGRAM => value.raw_meta[3] = 0,
                        Some("bad-mint-owner") if key == mint() => value.raw_meta[16..48].fill(0),
                        Some("old-token-layout") if key == derived(&wallet(), &mint()) => {
                            value.raw_data.as_mut().unwrap().remove(0);
                            value.raw_meta[4..8].copy_from_slice(&73u32.to_le_bytes());
                        }
                        Some("old-mint-layout") if key == mint() => {
                            value.raw_data.as_mut().unwrap().remove(0);
                            value.raw_meta[4..8].copy_from_slice(&115u32.to_le_bytes());
                        }
                        Some("bad-token-type") if key == derived(&wallet(), &mint()) => {
                            value.raw_data.as_mut().unwrap()[0] = 0;
                        }
                        Some("bad-mint-type") if key == mint() => {
                            value.raw_data.as_mut().unwrap()[0] = 2;
                        }
                        Some("native-receiver") => value.raw_meta[3] |= 0x80,
                        Some("wrong-token-owner") if key == derived(&wallet(), &mint()) => {
                            value.raw_data.as_mut().unwrap()[33..65].fill(0)
                        }
                        Some("wrong-token-mint") if key == derived(&wallet(), &mint()) => {
                            value.raw_data.as_mut().unwrap()[1..33].fill(0)
                        }
                        Some("frozen") if key == derived(&wallet(), &mint()) => {
                            value.raw_data.as_mut().unwrap()[73] = 1
                        }
                        _ => {}
                    }
                    accounts.push(proto::BatchEntry {
                        key,
                        value: Some(value),
                    });
                }
            }
            if fault == Some("duplicate") {
                accounts.push(accounts[0].clone());
            }
            if fault == Some("empty-batch") {
                accounts.clear();
            }
            if fault == Some("unrequested") {
                let mut extra = accounts[0].clone();
                extra.key = addresses::encode(&[0x77; 32]);
                accounts.push(extra);
            }
            accounts.reverse();
            response(proto::BatchResponse { accounts })
        }
        _ => panic!("Unexpected Thru method {method}"),
    }
}
