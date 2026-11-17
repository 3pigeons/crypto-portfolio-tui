use super::{WALLET, account, adapter, config, number};
use crypto_portfolio_tui::{model::Portfolio, snapshots::SavedSnapshot, tracker::ChainAdapter};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use wiremock::{Mock, MockServer, Request, ResponseTemplate, matchers::method};

#[derive(Clone)]
struct Responses {
    accounts: Value,
    pool: Value,
    prices: Value,
}

struct Fixture {
    server: MockServer,
    responses: Arc<Mutex<Responses>>,
    calls: Arc<Mutex<BTreeMap<String, usize>>>,
}

impl Fixture {
    async fn new() -> Self {
        let server = MockServer::start().await;
        let mut main = account(10);
        main["assets"].as_array_mut().unwrap().push(json!({
            "asset_id":2,"symbol":"LIT","balance":"7.25","locked_balance":"1",
            "margin_balance":"0","margin_mode":"disabled"
        }));
        main["shares"].as_array_mut().unwrap().push(json!({
            "public_pool_index":200,"shares_amount":10,"principal_amount":"100"
        }));
        main["pending_unlocks"] = json!([
            {"asset_index":2,"amount":"2.5","unlock_timestamp":1},
            {"asset_index":2,"amount":"1.25","unlock_timestamp":9999999999999_u64}
        ]);
        let mut sub = account(11);
        sub["shares"].as_array_mut().unwrap().push(json!({
            "public_pool_index":200,"shares_amount":5,"principal_amount":"50"
        }));
        sub["pending_unlocks"] = json!([{"asset_index":2,"amount":"0.5","unlock_timestamp":1}]);
        let mut pool = account(100);
        pool["index"] = json!(200);
        pool["account_index"] = json!(200);
        pool["account_type"] = json!(4);
        pool["total_asset_value"] = json!("0");
        pool["collateral"] = json!("0");
        pool["positions"] = json!([]);
        pool["assets"] = json!([{
            "asset_id":2,"symbol":"LIT","balance":"1250.5","locked_balance":"0",
            "margin_balance":"0","margin_mode":"disabled"
        }]);
        let responses = Arc::new(Mutex::new(Responses {
            accounts: json!({"code":200,"total":4,"accounts":[main,sub,account(100),pool.clone()]}),
            pool,
            prices: json!({"code":200,"asset_details":[
                {"asset_id":3,"symbol":"USDC","index_price":"1"},
                {"asset_id":1,"symbol":"ETH","index_price":"2000"},
                {"asset_id":2,"symbol":"LIT","index_price":"2"}
            ]}),
        }));
        let calls = Arc::new(Mutex::new(BTreeMap::<String, usize>::new()));
        let recorded = calls.clone();
        let data = responses.clone();
        Mock::given(method("GET"))
            .respond_with(move |r: &Request| {
                assert!(!r.headers.contains_key("authorization"));
                let data = data.lock().unwrap();
                let query: BTreeMap<_, _> = r.url.query_pairs().collect();
                let (key, body) = match r.url.path() {
                    "/api/v1/assetDetails" => ("prices", data.prices.clone()),
                    "/api/v1/account" => {
                        assert_eq!(query["active_only"], "true");
                        match (query["by"].as_ref(), query["value"].as_ref()) {
                            ("l1_address", WALLET) => ("wallet", data.accounts.clone()),
                            ("index", "100") => (
                                "pool100",
                                json!({"code":200,"total":1,"accounts":[account(100)]}),
                            ),
                            ("index", "200") => (
                                "pool200",
                                json!({"code":200,"total":1,"accounts":[data.pool]}),
                            ),
                            _ => panic!("Unexpected account lookup"),
                        }
                    }
                    _ => panic!("Unexpected endpoint"),
                };
                *recorded.lock().unwrap().entry(key.into()).or_default() += 1;
                ResponseTemplate::new(200).set_body_json(body)
            })
            .mount(&server)
            .await;
        Self {
            server,
            responses,
            calls,
        }
    }
}

#[tokio::test]
async fn staking_shares_and_pending_unstakes_count_once_across_accounts_and_snapshots() {
    let fixture = Fixture::new().await;
    let reader = adapter(&config(&fixture.server.uri()));
    let mut portfolio = Portfolio::default();
    assert!(
        portfolio.apply_batch("lighter", reader.read_sources(100).await),
        "{:?}",
        portfolio.errors
    );
    // Existing spot/perps/LLP 4320 + spot LIT 14.5 + staked LIT 375.15 + pending LIT 8.5.
    assert_eq!(portfolio.total(), number("4718.15"));
    assert!(!portfolio.incomplete());
    let stakes = &portfolio.sources[&format!("lighter/{WALLET}/Staking")];
    assert_eq!(stakes.positions.len(), 5);
    assert!(stakes.state_cursor.is_none());
    assert_eq!(stakes.positions[0].amount, Some(number("125.05")));
    assert_eq!(stakes.positions[3].amount, Some(number("62.525")));
    assert!(stakes.positions[1].details.contains("unlock timestamp 1 "));
    assert!(
        stakes.positions[2]
            .details
            .contains("9999999999999 (Unix milliseconds)")
    );
    let pools = &portfolio.sources[&format!("lighter/{WALLET}/Public pools")];
    assert_eq!(
        pools.positions.len(),
        2,
        "Staking shares must not also count as USDC pool NAV"
    );
    assert_eq!(fixture.calls.lock().unwrap().values().sum::<usize>(), 4);
    assert_eq!(
        fixture.calls.lock().unwrap()["pool200"],
        1,
        "Deduplicate shared staking pool reads"
    );
    portfolio.sample();
    assert_eq!(
        portfolio.history.back().unwrap().assets["lighter/token/lighter:2"],
        number("398.15")
    );
    let saved = SavedSnapshot::capture(&portfolio, None, jiff::Timestamp::now()).unwrap();
    assert_eq!(saved.point.net_worth_usd, number("4718.15"));
    assert!(!saved.point.partial);
    let allocation =
        crypto_portfolio_tui::snapshots::allocation::Allocation::from_snapshot(&saved).unwrap();
    assert_eq!(allocation.net_usd, number("4718.15"));
    assert_eq!(
        allocation.groups[&crypto_portfolio_tui::snapshots::allocation::Grouping::Asset]
            .iter()
            .find(|a| a.key == "asset/lighter/lighter:2")
            .unwrap()
            .assets_usd,
        number("398.15")
    );
    assert!(
        serde_json::to_string(&portfolio.output())
            .unwrap()
            .contains("Staked LIT")
    );

    // Rewards increase backing/share; neither historical rewards nor principal are added.
    fixture.responses.lock().unwrap().pool["assets"][0]["balance"] = json!("1500.5");
    assert!(portfolio.apply_batch("lighter", reader.read_sources(130).await));
    assert_eq!(portfolio.total(), number("4793.15"));
}

#[tokio::test]
async fn missing_lit_prices_and_unsupported_pool_holdings_remain_unpriced() {
    let fixture = Fixture::new().await;
    let reader = adapter(&config(&fixture.server.uri()));
    let initial = fixture.responses.lock().unwrap().clone();
    for price in [Value::Null, json!("0"), json!("-1")] {
        fixture.responses.lock().unwrap().prices["asset_details"][2]["index_price"] = price;
        let mut portfolio = Portfolio::default();
        assert!(portfolio.apply_batch("lighter", reader.read_sources(100).await));
        assert_eq!(portfolio.total(), number("4320"));
        assert_eq!(portfolio.unpriced(), 6);
        let stakes = &portfolio.sources[&format!("lighter/{WALLET}/Staking")];
        assert_eq!(stakes.positions[0].amount, Some(number("125.05")));
        assert!(stakes.positions.iter().all(|p| p.net_usd.is_none()));
    }
    {
        let mut data = fixture.responses.lock().unwrap();
        *data = initial.clone();
        data.prices["asset_details"].as_array_mut().unwrap().pop();
    }
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("lighter", reader.read_sources(100).await));
    assert_eq!(
        portfolio.unpriced(),
        5,
        "Canonical staked LIT stays an accepted unpriced claim"
    );
    assert_eq!(
        portfolio.unverified(),
        1,
        "Spot keeps its existing missing-directory policy"
    );
    {
        let mut data = fixture.responses.lock().unwrap();
        *data = initial;
        data.pool["total_asset_value"] = json!("10");
        data.accounts["accounts"][0]["pending_unlocks"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "asset_index":9,"amount":"7","unlock_timestamp":1
            }));
    }
    assert!(portfolio.apply_batch("lighter", reader.read_sources(130).await));
    assert_eq!(portfolio.total(), number("4343"));
    assert_eq!(
        portfolio.unpriced(),
        3,
        "Two unsupported staking shares plus one unknown unlock"
    );
    fixture.responses.lock().unwrap().pool["total_asset_value"] = json!("-10");
    let mut settings = config(&fixture.server.uri());
    settings.tokens.ignore = vec!["lighter:2".into()];
    assert!(portfolio.apply_batch("lighter", adapter(&settings).read_sources(160).await));
    assert_eq!(
        portfolio.unpriced(),
        3,
        "Ignoring LIT cannot hide an unresolved pool liability"
    );
}

#[tokio::test]
async fn invalid_staking_responses_retain_the_previous_batch_and_original_freshness() {
    let fixture = Fixture::new().await;
    let reader = adapter(&config(&fixture.server.uri()));
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("lighter", reader.read_sources(100).await));
    let old = serde_json::to_value(&portfolio.sources).unwrap();
    let initial = fixture.responses.lock().unwrap().clone();
    let invalid: &[fn(&mut Responses)] = &[
        |d| d.pool["assets"][0]["balance"] = json!("-1"),
        |d| d.pool["assets"][0]["balance"] = json!("bad"),
        |d| d.pool["assets"][0]["balance"] = json!("79228162514264337593543950335"),
        |d| {
            let asset = d.pool["assets"][0].clone();
            d.pool["assets"].as_array_mut().unwrap().push(asset);
        },
        |d| d.pool["assets"][0]["symbol"] = json!("WRONG"),
        |d| d.pool["assets"] = json!([]),
        |d| d.pool["pool_info"]["total_shares"] = json!(0),
        |d| d.pool["pool_info"]["total_shares"] = json!(5),
        |d| d.pool["pool_info"] = Value::Null,
        |d| d.pool["account_type"] = json!(5),
        |d| d.pool["index"] = json!(201),
        |d| d.pool["code"] = json!(500),
        |d| d.prices["asset_details"][2]["symbol"] = json!("WRONG"),
        |d| d.accounts["accounts"][0]["pending_unlocks"][0]["amount"] = json!("-1"),
        |d| d.accounts["accounts"][0]["pending_unlocks"][0]["amount"] = json!("bad"),
        |d| d.accounts["accounts"][0]["pending_unlocks"][0]["unlock_timestamp"] = json!(-1),
        |d| {
            d.accounts["accounts"][0]["pending_unlocks"][0]
                .as_object_mut()
                .unwrap()
                .remove("asset_index");
        },
        |d| {
            let share = d.accounts["accounts"][0]["shares"][1].clone();
            d.accounts["accounts"][0]["shares"]
                .as_array_mut()
                .unwrap()
                .push(share);
        },
    ];
    for (index, mutate) in invalid.iter().enumerate() {
        {
            let mut data = fixture.responses.lock().unwrap();
            *data = initial.clone();
            mutate(&mut data);
        }
        assert!(
            !portfolio.apply_batch("lighter", reader.read_sources(130).await),
            "case {index}"
        );
        assert_eq!(
            serde_json::to_value(&portfolio.sources).unwrap(),
            old,
            "case {index}"
        );
    }
}

#[tokio::test]
async fn ignore_filters_and_exited_stakes_use_normal_portfolio_semantics() {
    let fixture = Fixture::new().await;
    let mut settings = config(&fixture.server.uri());
    settings.tokens.ignore = vec!["lighter:2".into()];
    let mut portfolio = Portfolio::default();
    assert!(portfolio.apply_batch("lighter", adapter(&settings).read_sources(100).await));
    assert_eq!(portfolio.total(), number("4320"));
    assert!(
        portfolio.sources[&format!("lighter/{WALLET}/Staking")]
            .positions
            .iter()
            .all(|p| p.ignored)
    );
    let reader = adapter(&config(&fixture.server.uri()));
    assert!(portfolio.apply_batch("lighter", reader.read_sources(130).await));
    assert_eq!(portfolio.total(), number("4718.15"));
    {
        let mut data = fixture.responses.lock().unwrap();
        for account in data.accounts["accounts"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .take(2)
        {
            account["shares"].as_array_mut().unwrap().pop();
        }
    }
    assert!(portfolio.apply_batch("lighter", reader.read_sources(160).await));
    assert_eq!(portfolio.total(), number("4343"));
    assert_eq!(
        portfolio.sources[&format!("lighter/{WALLET}/Staking")]
            .positions
            .len(),
        3,
        "Pending unstakes survive after the last pool share has been burned"
    );
    {
        let mut data = fixture.responses.lock().unwrap();
        for account in data.accounts["accounts"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .take(2)
        {
            account["pending_unlocks"] = json!([]);
        }
    }
    assert!(portfolio.apply_batch("lighter", reader.read_sources(190).await));
    assert_eq!(portfolio.total(), number("4334.5"));
    assert!(
        portfolio.sources[&format!("lighter/{WALLET}/Staking")]
            .positions
            .is_empty()
    );
    assert!(!portfolio.incomplete());
    assert_eq!(
        fixture.calls.lock().unwrap()["pool200"],
        2,
        "No lookup after exiting the staking pool"
    );
}
