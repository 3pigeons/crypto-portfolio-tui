//! Wallet token indexes supply candidate identities only. Quantities and
//! receipt ownership are subsequently read from the canonical RPC block.
use super::address;
use crate::{chains::evm::Evm, config::evm::ETHEREUM_ROUTESCAN_API_URL};
use alloy_primitives::Address;
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::{collections::BTreeSet, str::FromStr};

const ROUTESCAN_PAGE_SIZE: usize = 500;
const CUSTOM_PAGE_SIZE: usize = 100;
const MAX_TOKENS: usize = 50_000;

impl Evm {
    pub(super) async fn bootstrap_wallet_inventory(&self, owner: &str) -> Result<BTreeSet<String>> {
        let base = &self.config.protocols.routescan_api_url;
        let page_size = if base == ETHEREUM_ROUTESCAN_API_URL {
            ROUTESCAN_PAGE_SIZE
        } else {
            CUSTOM_PAGE_SIZE
        };
        self.read_wallet_inventory(owner, page_size).await
    }

    async fn read_wallet_inventory(
        &self,
        owner: &str,
        page_size: usize,
    ) -> Result<BTreeSet<String>> {
        let base = &self.config.protocols.routescan_api_url;
        let queue = self
            .http
            .provider_policy(base, "routescan", Self::wallet_event_endpoint)?;
        let mut tokens = BTreeSet::new();
        // One extra empty page proves completion when exactly MAX_TOKENS
        // identities fill the last allowed page. No provider URLs are followed.
        for page in 1..=MAX_TOKENS / page_size + 1 {
            let policy = queue.request("wallet inventory", Some("events"));
            let value = self
                .http
                .json_with_policy(
                    self.http.client.get(base).query(&[
                        ("module", "account".to_owned()),
                        ("action", "addresstokenbalance".to_owned()),
                        ("address", owner.to_owned()),
                        ("page", page.to_string()),
                        ("offset", page_size.to_string()),
                    ]),
                    Some(&policy),
                )
                .await
                .context("Routescan wallet token inventory")?;
            let rows = inventory_rows(&value)?;
            ensure!(rows.len() <= page_size, "Oversized wallet inventory page");
            for row in rows {
                let token = Address::from_str(
                    row["TokenAddress"]
                        .as_str()
                        .context("Missing inventory token address")?,
                )?;
                ensure!(token != Address::ZERO, "Zero inventory token address");
                ensure!(
                    tokens.insert(address(token)),
                    "Repeated wallet inventory token/page"
                );
                ensure!(tokens.len() <= MAX_TOKENS, "Wallet inventory exceeds limit");
            }
            if rows.len() < page_size {
                return Ok(tokens);
            }
        }
        bail!("Wallet inventory exceeds page limit")
    }
}

fn inventory_rows(value: &Value) -> Result<&[Value]> {
    let rows = value["result"]
        .as_array()
        .context("Missing wallet inventory list")?;
    let explicit_empty = value["status"] == "0"
        && rows.is_empty()
        && value["message"].as_str().is_some_and(|message| {
            ["No records found", "No tokens found"]
                .iter()
                .any(|empty| message.trim().eq_ignore_ascii_case(empty))
        });
    ensure!(
        value["status"] == "1" || explicit_empty,
        "Wallet inventory index reported failure"
    );
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, query_param},
    };

    const OWNER: &str = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn adapter(url: &str) -> Evm {
        let config = toml::from_str(&format!(
            "rpc_url='{url}'\nwallets=[{{label='Test',address='{OWNER}'}}]\n[protocols]\nroutescan_api_url='{url}'"
        )).unwrap();
        Evm::new(config, Default::default()).unwrap()
    }

    fn page(first: usize, count: usize) -> Value {
        let rows: Vec<_> = (first..first + count)
            .map(|n| {
                json!({
                    "TokenAddress":format!("0x{n:040x}"),
                    "TokenQuantity":"bad quantity deliberately ignored", "TokenDivisor":"invalid"
                })
            })
            .collect();
        json!({"status":"1","message":"OK","result":rows})
    }

    #[tokio::test]
    async fn all_pages_supply_identities_without_importing_indexed_quantities() {
        let server = MockServer::start().await;
        for (number, body) in [(1, page(1, 100)), (2, page(101, 100)), (3, page(201, 25))] {
            Mock::given(method("GET"))
                .and(query_param("module", "account"))
                .and(query_param("action", "addresstokenbalance"))
                .and(query_param("address", OWNER))
                .and(query_param("offset", "100"))
                .and(query_param("page", number.to_string()))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .expect(1)
                .mount(&server)
                .await;
        }
        let tokens = adapter(&server.uri())
            .bootstrap_wallet_inventory(OWNER)
            .await
            .unwrap();
        assert_eq!(tokens.len(), 225);
        assert!(tokens.contains(&format!("0x{:040x}", 225)));
    }

    #[tokio::test]
    async fn larger_pages_keep_every_identity_and_require_a_terminal_page() {
        let server = MockServer::start().await;
        for (number, body) in [(1, page(1, 500)), (2, page(501, 500)), (3, page(1001, 0))] {
            Mock::given(method("GET"))
                .and(query_param("offset", "500"))
                .and(query_param("page", number.to_string()))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .expect(1)
                .mount(&server)
                .await;
        }
        let tokens = adapter(&server.uri())
            .read_wallet_inventory(OWNER, ROUTESCAN_PAGE_SIZE)
            .await
            .unwrap();
        let expected = (1..=1000).map(|n| format!("0x{n:040x}")).collect();
        assert_eq!(tokens, expected);
    }

    #[tokio::test]
    async fn exact_page_boundary_requires_a_terminal_page_and_repeated_pages_fail() {
        for repeated in [false, true] {
            let server = MockServer::start().await;
            Mock::given(query_param("page", "1"))
                .respond_with(ResponseTemplate::new(200).set_body_json(page(1, 100)))
                .mount(&server)
                .await;
            Mock::given(query_param("page", "2"))
                .respond_with(ResponseTemplate::new(200).set_body_json(if repeated {
                    page(1, 100)
                } else {
                    page(1, 0)
                }))
                .expect(1)
                .mount(&server)
                .await;
            let result = adapter(&server.uri())
                .bootstrap_wallet_inventory(OWNER)
                .await;
            if repeated {
                assert!(result.unwrap_err().to_string().contains("Repeated"));
            } else {
                assert_eq!(result.unwrap().len(), 100);
            }
        }
    }

    #[tokio::test]
    async fn unavailable_later_pages_do_not_return_a_truncated_success() {
        let server = MockServer::start().await;
        Mock::given(query_param("page", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(page(1, 100)))
            .mount(&server)
            .await;
        Mock::given(query_param("page", "2"))
            .respond_with(ResponseTemplate::new(403))
            .expect(1)
            .mount(&server)
            .await;
        assert!(
            adapter(&server.uri())
                .bootstrap_wallet_inventory(OWNER)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn malformed_oversized_or_invalid_contract_pages_are_not_empty_wallets() {
        for body in [
            json!({"status":"0","message":"NOTOK","result":[]}),
            json!({"status":"1","result":null}),
            page(1, 101),
            page(0, 1),
            json!({"status":"1","result":[{"TokenAddress":"bad address"}]}),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .expect(1)
                .mount(&server)
                .await;
            assert!(
                adapter(&server.uri())
                    .bootstrap_wallet_inventory(OWNER)
                    .await
                    .is_err()
            );
        }
    }

    #[test]
    fn explicit_empty_results_are_distinct_from_errors() {
        for body in [
            page(1, 0),
            json!({"status":"0","message":"No tokens found","result":[]}),
        ] {
            assert!(inventory_rows(&body).unwrap().is_empty());
        }
        for body in [
            json!({}),
            json!({"status":"0","message":"NOTOK","result":[]}),
            json!({"status":"0","message":"No records found","result":"failed"}),
        ] {
            assert!(inventory_rows(&body).is_err());
        }
    }
}
