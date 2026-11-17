//! Public call selectors partition learned pacing; params/URLs are never keys.
use super::*;
#[derive(serde::Deserialize)]
struct Selector<'a> {
    #[serde(borrow)]
    method: Option<&'a str>,
    #[serde(borrow, rename = "type")]
    kind: Option<&'a str>,
}
impl Http {
    pub(super) fn operation(
        &self,
        request: &reqwest::Request,
        policy: Option<&dyn RequestPolicy>,
    ) -> crate::scheduling::Endpoint {
        let selector = request
            .body()
            .and_then(reqwest::Body::as_bytes)
            .filter(|body| body.len() <= 4 * 1024 * 1024)
            .and_then(|body| serde_json::from_slice::<Selector<'_>>(body).ok());
        let selected = selector
            .and_then(|selector| selector.method.or(selector.kind))
            .filter(|name| {
                !name.is_empty()
                    && name.len() <= 80
                    && name.as_bytes()[0].is_ascii_alphabetic()
                    && name
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
            });
        let name = selected.unwrap_or_else(|| {
            policy
                .map(|policy| policy.admission().name())
                .unwrap_or("http")
        });
        self.providers
            .operation(request.url().origin().ascii_serialization(), name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test(start_paused = true)]
    async fn public_selectors_share_pacing_without_using_params_paths_or_credentials() {
        let http = crate::http::tests::isolated();
        let request = |method| {
            http.client.post("https://user:password@rpc.example/private-key?token=secret")
            .json(&serde_json::json!({"method":method,"params":{"wallet":"private-wallet","key":"private-key"}})).build().unwrap()
        };
        let a = http.operation(&request("accountRead"), None);
        let other_request = http
            .client
            .post("https://rpc.example/another-path?token=other")
            .json(&serde_json::json!({"method":"accountRead","params":["another-wallet"]}))
            .build()
            .unwrap();
        let b = http.operation(&other_request, None);
        let c = http.operation(&request("otherRead"), None);
        a.request("read", None)
            .rate_limited(Duration::from_secs(1))
            .await;
        let start = tokio::time::Instant::now();
        drop(c.request("read", None).before_attempt().await);
        assert_eq!(start.elapsed(), Duration::ZERO);
        drop(b.request("read", None).before_attempt().await);
        assert_eq!(start.elapsed(), Duration::from_secs(1));
    }
}
