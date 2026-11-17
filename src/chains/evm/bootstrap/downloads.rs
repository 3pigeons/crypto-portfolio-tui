//! One raw registry download per URL in an engine session. Parsed registries,
//! trust policy and all mutable chain state remain local to each adapter.
use crate::http::Http;
use anyhow::Result;
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc};
use tokio::sync::Mutex;
use tokio::sync::OnceCell;

type Download = OnceCell<Result<Arc<Value>, String>>;

#[derive(Clone)]
pub(crate) struct RegistryDownloads {
    http: Http,
    entries: Arc<Mutex<BTreeMap<String, Arc<Download>>>>,
}

impl RegistryDownloads {
    pub fn new() -> Result<Self> {
        Ok(Self {
            http: Http::new()?,
            entries: Arc::default(),
        })
    }

    pub async fn get(&self, url: &str) -> Result<Arc<Value>> {
        let entry = self
            .entries
            .lock()
            .await
            .entry(url.into())
            .or_default()
            .clone();
        let result = entry
            .get_or_init(|| async {
                self.http
                    .json(self.http.client.get(url))
                    .await
                    .map(Arc::new)
                    .map_err(|error| format!("{error:#}"))
            })
            .await;
        result.clone().map_err(anyhow::Error::msg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path},
    };

    #[tokio::test]
    async fn concurrent_chains_share_raw_downloads_but_new_sessions_reload() {
        let server = MockServer::start().await;
        Mock::given(method("GET")).and(path("/tokens"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"tokens":[
                {"chainId":1,"address":"0x0000000000000000000000000000000000000001","symbol":"ETH-TOKEN"},
                {"chainId":8453,"address":"0x0000000000000000000000000000000000000002","symbol":"BASE-TOKEN"}
            ]}))).expect(2).mount(&server).await;
        let downloads = RegistryDownloads::new().unwrap();
        let url = format!("{}/tokens", server.uri());
        let other = downloads.clone();
        let (ethereum, base) = tokio::join!(downloads.get(&url), other.get(&url));
        let ethereum = ethereum.unwrap();
        let base = base.unwrap();
        assert!(Arc::ptr_eq(&ethereum, &base));
        use crate::chains::evm::{bootstrap::Registry, network::Network};
        assert_eq!(
            Registry::parse(&ethereum, Network::Ethereum)
                .unwrap()
                .tokens
                .len(),
            1
        );
        assert_eq!(
            Registry::parse(&base, Network::Base).unwrap().tokens.len(),
            1
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
        RegistryDownloads::new().unwrap().get(&url).await.unwrap();
    }

    #[tokio::test]
    async fn failures_are_shared_for_the_session_and_urls_have_separate_entries() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/missing"))
            .respond_with(ResponseTemplate::new(404))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/other"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"tokens":[]})))
            .expect(1)
            .mount(&server)
            .await;
        let downloads = RegistryDownloads::new().unwrap();
        let url = format!("{}/missing", server.uri());
        let (a, b) = tokio::join!(downloads.get(&url), downloads.get(&url));
        assert!(a.is_err() && b.is_err());
        assert!(downloads.get(&url).await.is_err());
        downloads
            .get(&format!("{}/other", server.uri()))
            .await
            .unwrap();
    }
}
