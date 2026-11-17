use super::common::{proto, *};
use crypto_portfolio_tui::{
    chains::thru::{
        Thru,
        addresses::{self, AMM_PROGRAM, CLOB_PROGRAM, TOKEN_PROGRAM},
    },
    config::{ChainSettings, Config},
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{method, path_regex},
};

pub fn addr(byte: u8) -> String {
    addresses::encode(&[byte; 32])
}
pub fn clob() -> String {
    addr(0x80)
}
pub fn lp() -> String {
    addr(0x66)
}
pub fn lp_custom() -> String {
    addr(0x67)
}
pub fn pool() -> String {
    let one = addresses::decode(&mint()).unwrap();
    let two = addresses::decode(&other_mint()).unwrap();
    let seed = Sha256::new()
        .chain_update(one)
        .chain_update(two)
        .chain_update(30u16.to_le_bytes())
        .finalize();
    addresses::encode(
        &Sha256::new()
            .chain_update(addresses::decode(AMM_PROGRAM).unwrap())
            .chain_update([0])
            .chain_update(seed)
            .finalize()
            .into(),
    )
}
pub fn u64_set(data: &mut [u8], at: usize, value: u64) {
    data[at..at + 8].copy_from_slice(&value.to_le_bytes());
}
pub fn u32_set(data: &mut [u8], at: usize, value: u32) {
    data[at..at + 4].copy_from_slice(&value.to_le_bytes());
}
pub fn key_set(data: &mut [u8], at: usize, key: &str) {
    data[at..at + 32].copy_from_slice(&addresses::decode(key).unwrap());
}
#[derive(Clone)]
pub struct Spec {
    pub owner: String,
    pub data: Vec<u8>,
    pub flags: u8,
    pub balance: u64,
}
pub struct State {
    pub accounts: Mutex<BTreeMap<String, Spec>>,
    pub fault: Mutex<Option<&'static str>>,
    pub requests: Mutex<Vec<(String, Vec<u8>)>>,
    pub lists: AtomicUsize,
    pub blocks: AtomicUsize,
    pub now: i64,
}
pub struct DefiFixture {
    pub server: MockServer,
    pub state: Arc<State>,
}
impl DefiFixture {
    pub async fn new() -> Self {
        let server = MockServer::start().await;
        let state = Arc::new(State {
            accounts: Mutex::new(inventory()),
            fault: Mutex::new(None),
            requests: Mutex::new(Vec::new()),
            lists: AtomicUsize::new(0),
            blocks: AtomicUsize::new(0),
            now: jiff::Timestamp::now().as_second(),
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
            r#"
[[wallets]]
label="First"
address="{}"
chains=["thru"]
[[wallets]]
label="Second"
address="{}"
chains=["thru"]
[chains.thru]
rpc_url="{}"
[chains.thru.protocols]
discover_markets=true
clob_markets=[]

amm_pools=[]
[chains.thru.tokens]
extra=["{}","{}","{}"]
accounts=["{}"]
[tokens]
allow=["{}","{}","{}"]
"#,
            wallet(),
            wallet2(),
            self.server.uri(),
            mint(),
            other_mint(),
            lp(),
            lp_custom(),
            mint(),
            other_mint(),
            lp()
        ))
        .unwrap()
    }
    pub fn adapter(&self) -> Thru {
        let config = self.config();
        let ChainSettings::Thru(chain) = &config.chains["thru"] else {
            panic!()
        };
        Thru::new(chain.clone(), config.tokens).unwrap()
    }
    pub fn fault(&self, name: Option<&'static str>) {
        *self.state.fault.lock().unwrap() = name;
    }
    pub fn change(&self, key: &str, f: impl FnOnce(&mut Spec)) {
        f(self.state.accounts.lock().unwrap().get_mut(key).unwrap())
    }
}
fn insert(accounts: &mut BTreeMap<String, Spec>, key: &str, owner: &str, data: Vec<u8>) {
    accounts.insert(
        key.into(),
        Spec {
            owner: owner.into(),
            data,
            flags: 0,
            balance: 0,
        },
    );
}
fn inventory() -> BTreeMap<String, Spec> {
    let mut accounts = BTreeMap::new();
    for program in [TOKEN_PROGRAM, CLOB_PROGRAM, AMM_PROGRAM] {
        insert(&mut accounts, program, &addr(0), vec![1, 2, 3]);
        accounts.get_mut(program).unwrap().flags = 1;
    }
    for (owner, amount) in [(wallet(), 100_000_000), (wallet2(), 200_000_000)] {
        insert(&mut accounts, &owner, &addr(0), vec![]);
        accounts.get_mut(&owner).unwrap().balance = amount;
    }
    for (key, symbol) in [(mint(), "QUOTE"), (other_mint(), "BASE"), (lp(), "LP")] {
        let mut data = mint_data(6, symbol);
        u64_set(&mut data, 2, 10_000_000);
        key_set(&mut data, 42, AMM_PROGRAM);
        insert(&mut accounts, &key, TOKEN_PROGRAM, data);
    }
    insert(
        &mut accounts,
        &derived(&wallet(), &mint()),
        TOKEN_PROGRAM,
        token(&mint(), &wallet(), 10_000_000),
    );
    insert(
        &mut accounts,
        &derived(&wallet(), &lp()),
        TOKEN_PROGRAM,
        token(&lp(), &wallet(), 1_000_000),
    );
    insert(
        &mut accounts,
        &derived(&wallet2(), &lp()),
        TOKEN_PROGRAM,
        token(&lp(), &wallet2(), 250_000),
    );
    insert(
        &mut accounts,
        &lp_custom(),
        TOKEN_PROGRAM,
        token(&lp(), &wallet(), 500_000),
    );
    let mut spot = vec![0; 320 + 3 * 64];
    spot[0] = 0x77;
    u64_set(&mut spot, 8, 500_000);
    u64_set(&mut spot, 16, 2);
    for (at, key) in [
        (32, addr(0x82)),
        (64, addr(0x83)),
        (96, addr(0x84)),
        (128, addr(0x85)),
        (160, addr(0x86)),
        (192, addr(0x87)),
    ] {
        key_set(&mut spot, at, &key);
    }
    for (idx, owner, base, quote, head) in [
        (1, wallet(), 2_000_000, 3_000_000, 1),
        (2, wallet2(), 1_000_000, 0, 0),
    ] {
        let at = 320 + idx * 64;
        key_set(&mut spot, at, &owner);
        u64_set(&mut spot, at + 32, base);
        u64_set(&mut spot, at + 40, quote);
        u32_set(&mut spot, at + 48, head);
        u64_set(&mut spot, at + 56, 1);
    }
    insert(&mut accounts, &clob(), CLOB_PROGRAM, spot);
    insert(
        &mut accounts,
        &addr(0x85),
        TOKEN_PROGRAM,
        token(&other_mint(), CLOB_PROGRAM, 100_000_000),
    );
    insert(
        &mut accounts,
        &addr(0x86),
        TOKEN_PROGRAM,
        token(&mint(), CLOB_PROGRAM, 100_000_000),
    );
    let mut orders = vec![0; 72 + 2 * 64];
    for (index, next, prev, qty) in [(1u32, 2u64, 0, 4), (2u32, 0, 1, 2)] {
        let at = 72 + (index as usize - 1) * 64;
        u64_set(&mut orders, at, next | (prev << 20) | (2 << 40));
        u64_set(&mut orders, at + 8, 0);
        u64_set(&mut orders, at + 16, qty);
        u64_set(&mut orders, at + 56, i64::MAX as u64);
    }
    insert(&mut accounts, &addr(0x82), CLOB_PROGRAM, orders);
    for (key, index, price) in [
        (addr(0x83), 2u32, u64::MAX - 2 - ((1 << 24) - 16) / 8 - 3),
        (addr(0x84), 1, 4),
    ] {
        let mut book = vec![0; 32];
        u64_set(&mut book, 8, price);
        u32_set(&mut book, 16, index);
        u32_set(&mut book, 20, index);
        insert(&mut accounts, &key, CLOB_PROGRAM, book);
    }
    let mut pool_data = vec![0; 203];
    pool_data[0] = 1;
    u64_set(&mut pool_data, 1, 1000);
    pool_data[9..11].copy_from_slice(&30u16.to_le_bytes());
    for (at, key) in [
        (11, AMM_PROGRAM.into()),
        (43, mint()),
        (75, other_mint()),
        (107, addr(0xa0)),
        (139, addr(0xa1)),
        (171, lp()),
    ] {
        key_set(&mut pool_data, at, &key);
    }
    insert(&mut accounts, &pool(), AMM_PROGRAM, pool_data);
    insert(
        &mut accounts,
        &addr(0xa0),
        TOKEN_PROGRAM,
        token(&mint(), AMM_PROGRAM, 100_000_000),
    );
    insert(
        &mut accounts,
        &addr(0xa1),
        TOKEN_PROGRAM,
        token(&other_mint(), AMM_PROGRAM, 200_000_000),
    );
    accounts
}
fn rpc(request: &Request, state: &State) -> ResponseTemplate {
    let method = request.url.path().rsplit('/').next().unwrap();
    let body = request.body[5..].to_vec();
    state.requests.lock().unwrap().push((method.into(), body));
    let fault = *state.fault.lock().unwrap();
    match method {
        "GetChainInfo" => response(proto::ChainInfo { chain_id: 2 }),
        "GetHeight" => response(proto::Height { finalized: 300 }),
        "GetBlock" => {
            let q: proto::BlockRequest = decode(request);
            assert_eq!(q.view, 1);
            assert_eq!(q.min_consensus, 3);
            let n = state.blocks.fetch_add(1, Ordering::SeqCst);
            response(proto::Block {
                header: Some(proto::BlockHeader {
                    slot: q.slot,
                    block_hash: Some(pubkey(&addr(if fault == Some("reorg") && n % 2 == 1 {
                        2
                    } else {
                        1
                    }))),
                    block_time: Some(proto::Timestamp {
                        seconds: state.now,
                        nanos: 0,
                    }),
                    chain_id: 2,
                }),
            })
        }
        "ListAccounts" => {
            state.lists.fetch_add(1, Ordering::SeqCst);
            let q: proto::ListAccountsRequest = decode(request);
            assert_eq!(q.view, 1);
            assert!(q.version_context.unwrap().current.is_some());
            assert_eq!(q.page.as_ref().unwrap().page_size, Some(100));
            let filter = q.filter.unwrap();
            let program = addresses::encode(
                &filter.params["owner_bytes"]
                    .bytes_value
                    .as_ref()
                    .unwrap()
                    .clone()
                    .try_into()
                    .unwrap(),
            );
            if fault == Some("catalog-error") {
                return response(proto::ListAccountsResponse {
                    accounts: vec![proto::Account { address: None }],
                    page: None,
                });
            }
            let key = match program.as_str() {
                CLOB_PROGRAM => clob(),

                AMM_PROGRAM => pool(),
                _ => panic!("Unexpected discovery program"),
            };
            assert!(
                filter
                    .expression
                    .unwrap()
                    .contains("account.meta.data_size")
            );
            response(proto::ListAccountsResponse {
                accounts: vec![proto::Account {
                    address: Some(pubkey(&key)),
                }],
                page: None,
            })
        }
        "BatchGetRawAccounts" => {
            let q: proto::BatchRequest = decode(request);
            assert_eq!(q.view, 4);
            if fault == Some("batch-throttle") {
                return ResponseTemplate::new(200)
                    .insert_header("content-type", "application/grpc-web+proto")
                    .insert_header("grpc-status", "8")
                    .set_body_bytes(Vec::new());
            }
            let slot = q.version_context.unwrap().slot.unwrap();
            let specs = state.accounts.lock().unwrap();
            let mut entries = Vec::new();
            for item in q.items {
                let key = addresses::encode(&item.address.unwrap().value.try_into().unwrap());
                if fault == Some("missing-market") && key == clob() {
                    continue;
                }
                if let Some(spec) = specs.get(&key) {
                    let mut value = raw(
                        &key,
                        &spec.owner,
                        spec.data.clone(),
                        spec.balance,
                        spec.flags,
                        slot,
                    );
                    if fault == Some("future-version") && key == clob() {
                        value.version_context.as_mut().unwrap().slot = Some(slot + 1);
                    }
                    entries.push(proto::BatchEntry {
                        key,
                        value: Some(value),
                    });
                }
            }
            entries.reverse();
            response(proto::BatchResponse { accounts: entries })
        }
        _ => panic!("Unexpected method {method}"),
    }
}
