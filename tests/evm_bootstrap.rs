use crypto_portfolio_tui::{config::Config, tracker};
use serde_json::{Value, json};
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{method, path},
};

#[tokio::test]
async fn engine_adapters_share_registry_downloads_and_keep_separate_network_checks() {
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/tokens"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"tokens":[
            {"chainId":1,"address":"0x0000000000000000000000000000000000000001","symbol":"ETH-TOKEN"},
            {"chainId":8453,"address":"0x0000000000000000000000000000000000000002","symbol":"BASE-TOKEN"}
        ]}))).expect(2).mount(&server).await;
    Mock::given(method("POST"))
        .respond_with(|request: &Request| {
            let body: Value = request.body_json().unwrap();
            assert_eq!(body["method"], "eth_chainId");
            let id = match request.url.path() {
                "/ethereum" => "0x1",
                "/base" => "0x2105",
                other => panic!("Unexpected RPC {other}"),
            };
            ResponseTemplate::new(200).set_body_json(json!({"id":1,"result":id}))
        })
        .expect(4)
        .mount(&server)
        .await;
    let url = server.uri();
    let config: Config = toml::from_str(&format!(
        r#"[[wallets]]
label="one"
address="0x0000000000000000000000000000000000000001"
chains = ["ethereum"]

[[wallets]]
label="one"
address="0x0000000000000000000000000000000000000001"
chains = ["base"]


[chains.ethereum]
rpc_url="{url}/ethereum"
[chains.ethereum.tokens]
registry_url="{url}/tokens"
[chains.ethereum.protocols]
morpho=false
spark=false
maple=false
fluid=false
pendle=false
curve=false
convex=false
aave=false
compound_v3=false
uniswap_v3=false
uniswap_v4=false
[chains.base]
rpc_url="{url}/base"
[chains.base.tokens]
registry_url="{url}/tokens"
[chains.base.protocols]
morpho=false
aave=false
compound_v3=false
uniswap_v3=false
uniswap_v4=false
"#
    ))
    .unwrap();
    for session in 1..=2 {
        let adapters = tracker::adapters(&config).unwrap();
        futures_util::future::join_all(adapters.iter().map(|runtime| runtime.adapter.bootstrap()))
            .await;
        let requests = server.received_requests().await.unwrap();
        assert_eq!(
            requests.iter().filter(|r| r.method == "GET").count(),
            session
        );
        assert_eq!(
            requests.iter().filter(|r| r.method == "POST").count(),
            2 * session
        );
    }
}
