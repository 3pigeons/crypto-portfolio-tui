//! External processes exercise fresh collection and durable files, without keys
//! or real RPC services. The mock server runs independently of each CLI process.
#[allow(dead_code)]
#[path = "support/evm_network.rs"]
mod fixture;
use crypto_portfolio_tui::{
    chains::evm::network::Network,
    snapshots::{SavedSnapshot, SnapshotArchive},
};
use fixture::{Fixture, WALLET, amount};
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
            "portfolio-snapshot-cli-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn config(f: &Fixture, dir: &Directory) -> PathBuf {
    let url = f.server.uri();
    let path = dir.0.join("portfolio.toml");
    fs::write(
        &path,
        format!(
            r#"[[wallets]]
label='CLI wallet'
address='{WALLET}'
chains = ["avalanche"]


[chains.avalanche]
rpc_url='{url}/rpc'
multicall_batch_size=3
[chains.avalanche.tokens]
registry_url='{url}/tokens'
[chains.avalanche.prices]
api_url='{url}'
[chains.avalanche.protocols]
gmx=false
aave=false
uniswap_v3=false
uniswap_v4=false
"#
        ),
    )
    .unwrap();
    path
}

#[tokio::test]
async fn explicit_cli_snapshots_survive_separate_processes_and_partial_data_is_labelled() {
    let f = Fixture::for_network(Network::Avalanche).await;
    let dir = Directory::new();
    let config = config(&f, &dir);
    for partial in [false, true] {
        f.state.missing_quote.store(partial, Ordering::SeqCst);
        let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_crypto-portfolio-tui"))
            .arg("--config")
            .arg(&config)
            .args([
                "--snapshot",
                "--label",
                if partial {
                    "Incomplete quote coverage"
                } else {
                    "First capture"
                },
            ])
            .output()
            .await
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(if partial { 2 } else { 0 }),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let response: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(response["partial"], partial);
        let file = PathBuf::from(response["saved"].as_str().unwrap());
        assert!(file.starts_with(dir.0.join("snapshots")));
        let saved: SavedSnapshot = serde_json::from_reader(fs::File::open(file).unwrap()).unwrap();
        assert_eq!(saved.point.partial, partial);
        assert_eq!(
            saved.point.net_worth_usd,
            amount(if partial { "120" } else { "126" })
        );
        assert!(saved.sources.values().all(|s| s.state_cursor == Some(300)));
        let mut reopened = SnapshotArchive::default();
        reopened.reload(&dir.0.join("snapshots")).unwrap();
        assert_eq!(reopened.points.len(), if partial { 2 } else { 1 });
    }
}

#[tokio::test]
async fn once_does_not_save_and_snapshot_directory_override_does_not_touch_the_default() {
    let f = Fixture::for_network(Network::Avalanche).await;
    let dir = Directory::new();
    let config = config(&f, &dir);
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_crypto-portfolio-tui"))
        .arg("--config")
        .arg(&config)
        .arg("--once")
        .output()
        .await
        .unwrap();
    assert!(output.status.success());
    assert!(!dir.0.join("snapshots").exists());
    let override_dir = dir.0.join("archive");
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_crypto-portfolio-tui"))
        .arg("--config")
        .arg(&config)
        .arg("--snapshots-dir")
        .arg(&override_dir)
        .arg("--snapshot")
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!dir.0.join("snapshots").exists());
    assert_eq!(fs::read_dir(override_dir).unwrap().count(), 1);
}

#[tokio::test]
async fn collection_failure_writes_no_false_zero_snapshot_and_read_only_view_skips_rpc_config() {
    let f = Fixture::for_network(Network::Avalanche).await;
    let dir = Directory::new();
    let config = config(&f, &dir);
    f.state.wrong_chain.store(true, Ordering::SeqCst);
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_crypto-portfolio-tui"))
        .arg("--config")
        .arg(config)
        .arg("--snapshot")
        .output()
        .await
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(!dir.0.join("snapshots").exists());
    // Non-TTY viewing is rejected before terminal initialization, but a missing
    // RPC config is irrelevant: historical mode loads only the disk archive.
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_crypto-portfolio-tui"))
        .arg("--config")
        .arg(dir.0.join("missing.toml"))
        .arg("--historical")
        .output()
        .await
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("TUI requires a terminal"), "{error}");
    assert!(!error.contains("Read config"));
}
