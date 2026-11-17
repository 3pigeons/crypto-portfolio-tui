use base64::{Engine, engine::general_purpose::STANDARD};
use crypto_portfolio_tui::{
    chains::solana::{
        Solana, TOKEN_PROGRAM,
        jupiter::{Price, Prices, Registry},
        protocols::{
            lending::CLOCK,
            lp::accounts::{discriminator, key_bytes},
            positions::{
                Plan,
                jup_staking::{self, JUP_MINT, PROGRAM},
            },
        },
    },
    config::{Config, Wallet},
    model::Portfolio,
    tracker::ChainAdapter,
};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{method, path},
};

type Accounts = BTreeMap<String, Value>;
const NOW: u64 = 1_800_000_000;
fn key(n: u8) -> String {
    bs58::encode([n; 32]).into_string()
}
fn put_key(bytes: &mut [u8], offset: usize, key: &str) {
    bytes[offset..offset + 32].copy_from_slice(&key_bytes(key).unwrap());
}
fn put_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}
fn account(name: &str, mut bytes: Vec<u8>) -> Value {
    bytes[..8].copy_from_slice(&discriminator(name));
    json!({"owner":PROGRAM,"data":[STANDARD.encode(bytes),"base64"]})
}
fn edit(account: &mut Value, f: impl FnOnce(&mut [u8])) {
    let mut bytes = STANDARD
        .decode(account["data"][0].as_str().unwrap())
        .unwrap();
    f(&mut bytes);
    account["data"][0] = json!(STANDARD.encode(bytes));
}
fn token(owner: &str, amount: u64) -> Value {
    json!({"owner":TOKEN_PROGRAM,"data":{"parsed":{"type":"account","info":{
        "owner":owner,"mint":JUP_MINT,"state":"initialized","tokenAmount":{"amount":amount.to_string(),"decimals":6}
    }}}})
}
fn config(url: &str) -> Config {
    toml::from_str(&format!(
        r#"[[wallets]]
label="Test"
address="{0}"
chains = ["solana"]


[chains.solana]
rpc_url="{url}"
refresh_every_slots=20
kamino=false
native_stake=false
jup_staking=true
[chains.solana.jupiter]
nav_fallback=false
[chains.solana.liquidity]
enabled=false
[chains.solana.lending]
juplend=false
project0=false
save=false
"#,
        key(42)
    ))
    .unwrap()
}
fn adapter(url: &str) -> Solana {
    let config = config(url);
    Solana::new(
        config.chains["solana"].as_solana().unwrap().clone(),
        config.tokens,
    )
    .unwrap()
}
fn registry() -> Registry {
    Registry::parse(&json!([{"id":JUP_MINT,"symbol":"JUP","isVerified":true}])).unwrap()
}
fn prices() -> Prices {
    Prices::from([(
        JUP_MINT.into(),
        Price {
            usd: Decimal::new(25, 1),
            block_id: 300,
            provenance: None,
        },
    )])
}
struct Fixture {
    accounts: Accounts,
    escrow: String,
    vault: String,
}
impl Fixture {
    fn new() -> Self {
        let escrow = jup_staking::escrow_key(&key(42)).unwrap();
        let vault = jup_staking::vault_key(&escrow).unwrap();
        let locker = jup_staking::locker_key().unwrap();
        let mut locker_data = vec![0; 665];
        put_key(&mut locker_data, 8, jup_staking::BASE);
        put_key(&mut locker_data, 41, JUP_MINT);
        put_u64(&mut locker_data, 73, 120_000_000);
        let mut escrow_data = vec![0; 322];
        put_key(&mut escrow_data, 8, &locker);
        put_key(&mut escrow_data, 40, &key(42));
        put_key(&mut escrow_data, 73, &vault);
        put_u64(&mut escrow_data, 105, 100_000_000);
        put_u64(&mut escrow_data, 162, 20_000_000);
        put_key(&mut escrow_data, 129, &key(43));
        escrow_data[161] = 1;
        let accounts = Accounts::from([
            (
                key(42),
                json!({"owner":"11111111111111111111111111111111","lamports":0}),
            ),
            (
                key(43),
                json!({"owner":"11111111111111111111111111111111","lamports":0}),
            ),
            (key(10), token(&key(42), 5_000_000)),
            (
                JUP_MINT.into(),
                json!({"owner":TOKEN_PROGRAM,"data":{"parsed":{"type":"mint","info":{"decimals":6,"isInitialized":true,"supply":"1000000000000","mintAuthority":null}}}}),
            ),
            (
                CLOCK.into(),
                json!({"owner":"Sysvar1111111111111111111111111111111111111","data":{"parsed":{"info":{"slot":300,"unixTimestamp":NOW,"epoch":10}}}}),
            ),
            (locker, account("Locker", locker_data)),
            (escrow.clone(), account("Escrow", escrow_data)),
            (vault.clone(), token(&escrow, 125_000_000)), // Five donated JUP aren't recorded stake.
        ]);
        Self {
            accounts,
            escrow,
            vault,
        }
    }
    fn parse(
        &self,
        adapter: &Solana,
    ) -> anyhow::Result<Vec<crypto_portfolio_tui::model::SourceSnapshot>> {
        adapter.parse_positions_snapshot(
            &self.accounts.keys().cloned().collect::<Vec<_>>(),
            &json!({"context":{"slot":300},"value":self.accounts.values().collect::<Vec<_>>()}),
            100,
            &[Plan::JupStaking {
                address: self.escrow.clone(),
            }],
            Some(&registry()),
        )
    }
}
#[test]
fn derives_canonical_governance_addresses_for_a_fixture_owner() {
    assert_eq!(
        jup_staking::locker_key().unwrap(),
        "CVMdMd79no569tjc5Sq7kzz8isbfCcFyBS5TLGsrZ5dN"
    );
    let escrow = jup_staking::escrow_key(&key(42)).unwrap();
    assert_eq!(escrow, "FANGymUkd6oQ4YDCVdoV45QnRP1GK7QVXueBhAHFHbJg");
    assert_eq!(
        jup_staking::vault_key(&escrow).unwrap(),
        "HjZxRqjZ94qLy1c18VW5yL2VskG3jMJHr5Bg3ShimADy"
    );
}
#[test]
fn recorded_principal_and_pending_withdrawals_count_once_without_vault_donations_or_delegate_ownership()
 {
    let fixture = Fixture::new();
    let mut adapter = adapter("http://example.com");
    adapter.config.wallets.push(Wallet {
        address: key(43),
        label: "Vote delegate".into(),
    });
    let mut sources = fixture.parse(&adapter).unwrap();
    assert_eq!(sources.len(), 1);
    adapter.value_components(&mut sources[0], &prices(), 300);
    let source = &sources[0];
    let position = &source.positions[0];
    assert_eq!(source.wallet, key(42));
    assert_eq!(source.source, "Jupiter Staking");
    assert_eq!(position.components[0].amount, Decimal::from(100));
    assert_eq!(position.components[1].amount, Decimal::from(20));
    assert_eq!(position.net_usd, Some(Decimal::from(300)));
    assert_eq!(position.debt_usd, Some(Decimal::ZERO));
    assert!(position.details.contains("maximum lock enabled"));
    assert!(position.details.contains("unclaimed ASR rewards"));
}
#[test]
fn full_unstaking_withdrawable_and_partial_only_states_remain_assets() {
    for (end, kind) in [(NOW + 100, "unstaking"), (NOW - 1, "withdrawable")] {
        let mut fixture = Fixture::new();
        edit(fixture.accounts.get_mut(&fixture.escrow).unwrap(), |b| {
            b[161] = 0;
            put_u64(b, 121, end);
        });
        let sources = fixture.parse(&adapter("http://example.com")).unwrap();
        assert_eq!(sources[0].positions[0].components[0].kind, kind);
    }
    let mut fixture = Fixture::new();
    edit(fixture.accounts.get_mut(&fixture.escrow).unwrap(), |b| {
        put_u64(b, 105, 0)
    });
    let mut sources = fixture.parse(&adapter("http://example.com")).unwrap();
    assert_eq!(sources[0].positions[0].components.len(), 1);
    adapter("http://example.com").value_components(&mut sources[0], &prices(), 300);
    assert_eq!(sources[0].positions[0].net_usd, Some(Decimal::from(50)));
}
#[test]
fn zero_and_closed_escrows_do_not_require_a_funded_vault() {
    let mut fixture = Fixture::new();
    edit(fixture.accounts.get_mut(&fixture.escrow).unwrap(), |b| {
        put_u64(b, 105, 0);
        put_u64(b, 162, 0);
    });
    fixture.accounts.insert(fixture.vault.clone(), Value::Null);
    assert!(
        fixture
            .parse(&adapter("http://example.com"))
            .unwrap()
            .is_empty()
    );
    fixture.accounts.insert(fixture.escrow.clone(), Value::Null);
    assert!(
        fixture
            .parse(&adapter("http://example.com"))
            .unwrap()
            .is_empty()
    );
}
#[test]
fn invalid_identity_mint_vault_principal_and_clock_never_produce_a_staking_value() {
    for case in 0..10 {
        let mut fixture = Fixture::new();
        match case {
            0 => fixture.accounts.get_mut(&fixture.escrow).unwrap()["owner"] = json!(TOKEN_PROGRAM),
            1 => edit(fixture.accounts.get_mut(&fixture.escrow).unwrap(), |b| {
                put_key(b, 40, &key(44))
            }),
            2 => edit(fixture.accounts.get_mut(&fixture.escrow).unwrap(), |b| {
                put_key(b, 8, &key(44))
            }),
            3 => {
                fixture.accounts.get_mut(&fixture.vault).unwrap()["data"]["parsed"]["info"]["owner"] =
                    json!(key(44))
            }
            4 => {
                fixture.accounts.get_mut(&fixture.vault).unwrap()["data"]["parsed"]["info"]["mint"] =
                    json!(key(44))
            }
            5 => {
                fixture.accounts.get_mut(JUP_MINT).unwrap()["data"]["parsed"]["info"]["decimals"] =
                    json!(9)
            }
            6 => {
                fixture
                    .accounts
                    .insert(fixture.vault.clone(), token(&fixture.escrow, 1));
            }
            7 => edit(fixture.accounts.get_mut(&fixture.escrow).unwrap(), |b| {
                put_u64(b, 105, u64::MAX)
            }),
            8 => edit(fixture.accounts.get_mut(&fixture.escrow).unwrap(), |b| {
                b[161] = 2
            }),
            _ => {
                fixture.accounts.get_mut(CLOCK).unwrap()["data"]["parsed"]["info"]["slot"] =
                    json!(299)
            }
        }
        assert!(
            fixture.parse(&adapter("http://example.com")).is_err(),
            "case {case}"
        );
    }
}
#[tokio::test]
async fn staking_uses_the_final_common_slot_and_adds_no_program_scan_or_duplicate_wallet_balance() {
    let server = MockServer::start().await;
    let discovery = Fixture::new();
    let mut final_accounts = discovery.accounts.clone();
    edit(final_accounts.get_mut(&discovery.escrow).unwrap(), |b| {
        put_u64(b, 105, 200_000_000);
        put_u64(b, 162, 30_000_000);
    });
    final_accounts.insert(
        discovery.vault.clone(),
        token(&discovery.escrow, 250_000_000),
    );
    final_accounts.insert(key(10), token(&key(42), 7_000_000));
    Mock::given(method("GET"))
        .and(path("/tokens/v2/tag"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!([{"id":JUP_MINT,"symbol":"JUP","isVerified":true}])),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/price/v3"))
        .respond_with(|r: &Request| {
            assert_eq!(
                r.url.query_pairs().find(|(k, _)| k == "ids").unwrap().1,
                JUP_MINT
            );
            ResponseTemplate::new(200)
                .set_body_json(json!({JUP_MINT:{"usdPrice":2.5,"blockId":300}}))
        })
        .expect(1)
        .mount(&server)
        .await;
    let finals = Arc::new(AtomicUsize::new(0));
    let observed = finals.clone();
    Mock::given(method("POST"))
        .respond_with(move |request: &Request| {
            let body: Value = request.body_json().unwrap();
            let params = &body["params"];
            let result = match body["method"].as_str().unwrap() {
                "getSlot" => json!(300),
                "getTokenAccountsByOwner" => {
                    let tokens = if params[1]["programId"] == TOKEN_PROGRAM {
                        vec![json!({
                            "pubkey": key(10),
                            "account": discovery.accounts[&key(10)],
                        })]
                    } else {
                        vec![]
                    };
                    json!({"context": {"slot": 101}, "value": tokens})
                }
                "getMultipleAccounts" => {
                    let keys = params[0].as_array().unwrap();
                    let final_read =
                        keys.iter().any(|k| k == CLOCK) && keys.iter().any(|k| k == &key(42));
                    let (accounts, slot) = if final_read {
                        observed.fetch_add(1, Ordering::SeqCst);
                        (&final_accounts, 300)
                    } else {
                        let slot = params[1]["minContextSlot"].as_u64().unwrap() + 1;
                        (&discovery.accounts, slot)
                    };
                    let values: Vec<_> = keys
                        .iter()
                        .map(|key| {
                            accounts
                                .get(key.as_str().unwrap())
                                .cloned()
                                .unwrap_or(Value::Null)
                        })
                        .collect();
                    json!({"context": {"slot": slot}, "value": values})
                }
                other => panic!("Unexpected RPC {other}; staking must not perform a program scan"),
            };
            ResponseTemplate::new(200).set_body_json(json!({"result": result}))
        })
        .mount(&server)
        .await;
    let mut adapter = adapter(&server.uri());
    adapter.jupiter.api_url = server.uri();
    let mut portfolio = Portfolio::default();
    assert!(
        portfolio.apply_batch("solana", adapter.read_sources(100).await),
        "{:?}",
        portfolio.errors
    );
    assert_eq!(finals.load(Ordering::SeqCst), 1);
    assert_eq!(portfolio.total(), Decimal::new(5925, 1));
    assert!(
        portfolio
            .sources
            .values()
            .all(|s| s.state_cursor == Some(300))
    );
    let stake = portfolio
        .sources
        .values()
        .find(|s| s.source == "Jupiter Staking")
        .unwrap();
    assert_eq!(stake.positions[0].net_usd, Some(Decimal::from(575)));
    assert_eq!(adapter.rpc_statistics().get("getProgramAccounts"), None);
    // Derived staking state joins the mint/wallet discovery batch. Clock is
    // read only at the final common slot: no separate staking discovery round.
    assert_eq!(
        adapter.rpc_statistics().get("getMultipleAccounts"),
        Some(&2)
    );
    assert!(!portfolio.incomplete());
    portfolio.sample();
    assert_eq!(portfolio.history.len(), 1);
}
