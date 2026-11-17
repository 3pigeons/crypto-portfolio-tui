use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT: AtomicU64 = AtomicU64::new(0);
struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "crypto-portfolio-config-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn config(&self, text: &str) -> PathBuf {
        let path = self.0.join("config.toml");
        fs::write(&path, text).unwrap();
        path
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

#[tokio::test]
async fn checking_config_emits_counts_without_requests_writes_or_provider_details() {
    let server = wiremock::MockServer::start().await;
    let dir = Directory::new();
    let path = dir.config(&format!("[[wallets]]\nlabel='Main'\naddress='0x00000000000000000000000000000000000000aa'\nchains=['ethereum','base']\n[chains.ethereum]\nrpc_url_env='CRYPTO_PORTFOLIO_CONFIG_TEST_RPC'\n[chains.base]\nrpc_url='{}'",server.uri()));
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_crypto-portfolio-tui"))
        .args(["--config", path.to_str().unwrap(), "--check-config"])
        .env(
            "CRYPTO_PORTFOLIO_CONFIG_TEST_RPC",
            format!("{}/private-provider-token", server.uri()),
        )
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        value,
        serde_json::json!({"valid":true,"chains":{"base":{"wallets":1},"ethereum":{"wallets":1}}})
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("private-provider-token"));
    assert!(!stdout.contains("0x000000"));
    assert!(output.stderr.is_empty());
    assert!(server.received_requests().await.unwrap().is_empty());
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
}

#[tokio::test]
async fn invalid_config_has_a_nonzero_status_and_no_success_json() {
    let dir = Directory::new();
    let path = dir.config("[[wallets]]\nlabel='Main'\naddress='invalid'\nchains=['ethereum']");
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_crypto-portfolio-tui"))
        .args(["--config", path.to_str().unwrap(), "--check-config"])
        .output()
        .await
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Invalid Ethereum wallet"));
}

#[test]
fn config_check_cannot_be_combined_with_network_or_interactive_modes() {
    for flag in ["--demo", "--once", "--snapshot", "--historical"] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_crypto-portfolio-tui"))
            .args(["--check-config", flag])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("cannot be used"));
    }
}

#[tokio::test]
async fn bitcoin_api_environment_override_is_validated_without_requests_or_disclosure() {
    let server = wiremock::MockServer::start().await;
    let dir = Directory::new();
    let path = dir.config("[[wallets]]\nlabel='BTC'\naddress='178erMJjbvvgxuYvQaEVWgSXe7YuLiw1i4'\nchains=['bitcoin']\n[chains.bitcoin]\napi_url_env='CRYPTO_PORTFOLIO_CONFIG_TEST_BITCOIN_API'");
    for (url, expected) in [
        (format!("{}/private-provider-token", server.uri()), 0),
        ("file:///tmp/no".into(), 1),
    ] {
        let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_crypto-portfolio-tui"))
            .args(["--config", path.to_str().unwrap(), "--check-config"])
            .env("CRYPTO_PORTFOLIO_CONFIG_TEST_BITCOIN_API", url)
            .output()
            .await
            .unwrap();
        assert_eq!(output.status.code(), Some(expected));
        if expected == 0 {
            let value: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(
                value,
                serde_json::json!({"valid":true,"chains":{"bitcoin":{"wallets":1}}})
            );
        }
        assert!(!String::from_utf8_lossy(&output.stdout).contains("private-provider-token"));
        assert!(!String::from_utf8_lossy(&output.stderr).contains("private-provider-token"));
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}
