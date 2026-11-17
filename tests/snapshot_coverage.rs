//! Coverage compares recorded identities and availability, not changing prices.
use crypto_portfolio_tui::{
    demo,
    model::Portfolio,
    snapshots::{SavedSnapshot, SnapshotArchive, SnapshotStore, coverage},
    ui::{self, View},
};
use jiff::Timestamp;
use ratatui::{Terminal, backend::TestBackend};
use rust_decimal::Decimal;
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!(
            "snapshot-coverage-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )))
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn state(unpriced_index: usize) -> Portfolio {
    let mut p = demo::portfolio();
    let s = p.sources.get_mut("solana/DemoMainWallet/Wallet").unwrap();
    s.positions[unpriced_index].net_usd = None;
    s.positions[unpriced_index].assets_usd = None;
    p
}
fn capture(p: &Portfolio) -> SavedSnapshot {
    SavedSnapshot::capture(p, None, Timestamp::now()).unwrap()
}

#[test]
fn repeated_exclusions_and_changing_prices_or_stale_ages_are_not_new_coverage_changes() {
    let mut p = state(1);
    p.sources
        .get_mut("solana/DemoMainWallet/Wallet")
        .unwrap()
        .notices
        .push("lending positionsRefreshedOn is stale (8690524s)".into());
    let first = capture(&p);
    let s = p.sources.get_mut("solana/DemoMainWallet/Wallet").unwrap();
    s.positions[0].net_usd = s.positions[0].net_usd.map(|v| v + Decimal::ONE);
    s.positions[0].assets_usd = s.positions[0].net_usd;
    s.notices[0] = "lending positionsRefreshedOn is stale (8690999s)".into();
    s.fetched_at = Timestamp::now();
    s.cursor += 100;
    let later = capture(&p);
    assert!(first.point.partial && later.point.partial);
    assert_ne!(first.point.net_worth_usd, later.point.net_worth_usd);
    assert!(coverage::changes(&first.point, &later.point).is_empty());
}

#[test]
fn switching_which_asset_is_unpriced_is_detected_even_with_the_same_count() {
    let first = capture(&state(0));
    let second = capture(&state(1));
    assert_eq!(
        first.point.unpriced_positions,
        second.point.unpriced_positions
    );
    assert!(coverage::changes(&first.point, &second.point).contains(&"unpriced holdings changed"));
}

#[test]
fn wallet_scope_source_failures_and_changed_coverage_notes_are_detected() {
    let mut p = state(1);
    p.errors.insert("solana/first".into(), "Unavailable".into());
    p.sources
        .get_mut("solana/DemoMainWallet/Wallet")
        .unwrap()
        .notices
        .push("Rewards excluded".into());
    let first = capture(&p);
    for source in p.sources.values_mut() {
        source.wallet = "Another wallet".into();
    }
    p.errors.clear();
    p.errors
        .insert("solana/second".into(), "Unavailable".into());
    p.sources
        .get_mut("solana/DemoMainWallet/Wallet")
        .unwrap()
        .notices[0] = "Unsupported position type".into();
    let second = capture(&p);
    assert_eq!(first.point.wallet_count, second.point.wallet_count);
    let changes = coverage::changes(&first.point, &second.point);
    assert!(changes.contains(&"wallet coverage changed"));
    assert!(changes.contains(&"source availability changed"));
    assert!(changes.contains(&"source coverage notes changed"));
}

#[test]
fn older_snapshot_files_get_identity_comparison_without_rewriting_or_revaluing_them() {
    let dir = Directory::new();
    let store = SnapshotStore::new(dir.0.clone());
    let first = capture(&state(0));
    let total = first.point.net_worth_usd;
    let path = store.save(first).unwrap();
    let mut value: serde_json::Value =
        serde_json::from_reader(fs::File::open(&path).unwrap()).unwrap();
    value.as_object_mut().unwrap().remove("coverage");
    let original = serde_json::to_vec(&value).unwrap();
    fs::write(&path, &original).unwrap();
    let mut second = capture(&state(1));
    second.point.captured_at += jiff::SignedDuration::from_secs(1);
    store.save(second).unwrap();
    let mut archive = SnapshotArchive::default();
    archive.reload(&dir.0).unwrap();
    assert!(archive.warnings.is_empty());
    assert_eq!(archive.points.len(), 2);
    assert_eq!(archive.points[0].net_worth_usd, total);
    assert!(archive.points[0].partial);
    assert!(archive.points[0].coverage.is_some());
    assert!(
        coverage::changes(&archive.points[0], &archive.points[1])
            .contains(&"unpriced holdings changed")
    );
    let loaded = archive.load_snapshot(&archive.points[0].id).unwrap();
    assert_eq!(loaded.point, archive.points[0]);
    assert_eq!(fs::read(path).unwrap(), original);
}

#[test]
fn history_displays_priced_values_and_change_markers_without_persistent_partial_labels() {
    let dir = Directory::new();
    let store = SnapshotStore::new(dir.0.clone());
    let mut first = capture(&state(0));
    first.point.captured_at -= jiff::SignedDuration::from_hours(24 * (2));
    store.save(first).unwrap();
    let mut second = capture(&state(0));
    second.point.captured_at -= jiff::SignedDuration::from_hours(24);
    store.save(second).unwrap();
    store.save(capture(&state(1))).unwrap();
    let mut v = View::default();
    v.historical.enabled = true;
    v.historical.reload(&store);
    for (width, height) in [(160, 44), (100, 42), (70, 23)] {
        let mut t = Terminal::new(TestBackend::new(width, height)).unwrap();
        t.draw(|f| {
            ui::draw(
                f,
                &Portfolio::default(),
                &mut v,
                &Default::default(),
                &Default::default(),
                false,
            )
        })
        .unwrap();
        let text = t
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect::<String>();
        assert!(text.contains("priced net worth"));
        assert!(!text.contains("PARTIAL"));
        assert!(!text.contains(" · partial"));
        assert!(text.contains("unpriced holdings excluded"));
        assert!(!text.contains("coverage Δ"));
        if width >= 100 {
            assert!(text.contains("Coverage changed vs previous:"));
        }
    }
    let data = ui::historical::timeline(&v.historical.archive.points);
    assert_eq!(data.coverage_changes.len(), 1);
    assert_eq!(data.coverage_changes[0], data.points[2]);
    // Quality remains part of the saved data even though the primary UI is calm.
    assert!(
        v.historical
            .archive
            .points
            .iter()
            .all(|point| point.partial)
    );
}
