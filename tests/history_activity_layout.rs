//! History and recent activity share a page but keep their own selections/data.
use crypto_portfolio_tui::{
    activity::{ActivityData, Transaction, TransactionStatus, WalletActivity},
    demo,
    model::Portfolio,
    snapshots::{SavedSnapshot, SnapshotStore},
    ui::{self, View, historical::HistoricalFocus},
};
use jiff::{SignedDuration, Timestamp};
use ratatui::{Terminal, backend::TestBackend};
use rust_decimal::Decimal;
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!(
            "history-activity-layout-{}-{}",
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
fn view(store: &SnapshotStore) -> View {
    let mut v = View::default();
    v.historical.enabled = true;
    v.historical.reload(store);
    v.activity.available = true;
    v.activity.loaded = true;
    v.activity.limit = 50;
    let wallet = WalletActivity {
        chain: "solana".into(),
        wallet: "DemoMainWallet".into(),
        label: "Main".into(),
        fetched_at: Some(Timestamp::now()),
        error: None,
        transactions: (0..50)
            .map(|i| Transaction {
                signature: format!("signature-{i:03}"),
                slot: Some(1000 - i),
                block_offset: None,
                at: Some(Timestamp::now() - SignedDuration::from_mins(i as i64)),
                status: TransactionStatus::Success,
                summary: "Transaction".into(),
                details: None,
            })
            .collect(),
    };
    v.activity.data = ActivityData {
        wallets: BTreeMap::from([(wallet.key(), wallet)]),
        cache_error: None,
    };
    v.activity.move_selection(false, 0);
    v
}
fn render(view: &mut View, width: u16, height: u16) -> Vec<String> {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|f| {
            ui::draw(
                f,
                &Portfolio::default(),
                view,
                &Default::default(),
                &Default::default(),
                false,
            )
        })
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .chunks(width as usize)
        .map(|row| row.iter().map(|c| c.symbol()).collect())
        .collect()
}
fn snapshots(store: &SnapshotStore) {
    for i in 0..4 {
        let mut p = demo::portfolio();
        let position = &mut p
            .sources
            .get_mut("solana/DemoMainWallet/Wallet")
            .unwrap()
            .positions[0];
        position.net_usd = position.net_usd.map(|v| v + Decimal::from(i * 100));
        position.assets_usd = position.net_usd;
        store
            .save(
                SavedSnapshot::capture(
                    &p,
                    None,
                    Timestamp::now() - SignedDuration::from_hours(24 * (4 - i)),
                )
                .unwrap(),
            )
            .unwrap();
    }
}
#[test]
fn wide_history_keeps_all_panels_visible_and_activity_does_not_change_saved_selection() {
    let dir = Directory::new();
    let store = SnapshotStore::new(dir.0.clone());
    snapshots(&store);
    let mut v = view(&store);
    let rows = render(&mut v, 160, 44);
    assert!(rows[1].contains("Snapshots") && rows[1].contains("Recent activity"));
    let text = rows.join("\n");
    for title in [
        "all-chain priced net worth",
        "selected allocation",
        "saved observations",
        "recent activity",
    ] {
        assert!(text.contains(title), "Missing {title}");
    }
    let graph = rows
        .iter()
        .find_map(|r| r.find("all-chain priced net worth"))
        .unwrap();
    let activity = rows.iter().find_map(|r| r.find("recent activity")).unwrap();
    assert!(
        activity > graph + 60,
        "Activity belongs to the right column"
    );
    let saved = v.historical.table.selected();
    let allocation = v.historical.allocation.table.selected();
    let snapshot_value = v.historical.allocation.data.as_ref().unwrap().net_usd;
    v.historical.cycle_panel(false, true);
    assert!(v.historical.focus == HistoricalFocus::Allocation);
    v.historical.cycle_panel(false, true);
    assert!(v.historical.focus == HistoricalFocus::Activity);
    v.activity.move_selection(true, 15);
    let text = render(&mut v, 160, 44).join("\n");
    assert!(text.contains("signature-015"));
    assert!(text.contains("all-chain priced net worth"));
    assert_eq!(v.historical.table.selected(), saved);
    assert_eq!(v.historical.allocation.table.selected(), allocation);
    v.historical.move_selection(false, 1);
    render(&mut v, 160, 44);
    assert_ne!(
        v.historical.allocation.data.as_ref().unwrap().net_usd,
        snapshot_value
    );
    assert_eq!(v.activity.table.selected(), Some(15));
    assert_eq!(
        v.activity.rows().len(),
        50,
        "Selecting an old snapshot must not time-filter recent activity"
    );
    v.historical.cycle_panel(true, true);
    assert!(v.historical.focus == HistoricalFocus::Allocation);
    v.historical.cycle_panel(true, true);
    assert!(v.historical.focus == HistoricalFocus::Snapshots);
}
#[test]
fn small_screens_keep_the_graph_above_activity_and_preserve_rows_across_resizes() {
    let dir = Directory::new();
    let store = SnapshotStore::new(dir.0.clone());
    snapshots(&store);
    let mut v = view(&store);
    v.historical.focus = HistoricalFocus::Activity;
    v.activity.move_selection(true, 20);
    for (width, height) in [(100, 32), (70, 23), (140, 34), (160, 44)] {
        let rows = render(&mut v, width, height);
        let text = rows.join("\n");
        assert!(
            text.contains("all-chain priced net worth"),
            "Graph missing at {width}x{height}"
        );
        assert!(text.contains("recent activity"));
        assert!(
            text.contains("slot 980"),
            "Selected transaction details missing at {width}x{height}"
        );
        assert_eq!(v.activity.table.selected(), Some(20));
        if width < 140 {
            let graph = rows
                .iter()
                .position(|r| r.contains("all-chain priced net worth"))
                .unwrap();
            let activity = rows
                .iter()
                .position(|r| r.contains("recent activity"))
                .unwrap();
            assert!(activity > graph);
        }
    }
}
#[test]
fn recent_activity_works_before_first_snapshot_and_offline_history_has_no_activity_panel() {
    let dir = Directory::new();
    let store = SnapshotStore::new(dir.0.clone());
    let mut v = view(&store);
    v.historical.focus = HistoricalFocus::Activity;
    let text = render(&mut v, 160, 44).join("\n");
    assert!(text.contains("No saved snapshots yet"));
    assert!(text.contains("recent activity · 50 shown"));
    assert!(text.contains("signature-000"));
    assert!(!text.contains("$0.00"));
    v.historical.offline = true;
    v.activity.available = false;
    v.historical.focus = HistoricalFocus::Snapshots;
    let text = render(&mut v, 160, 44).join("\n");
    assert!(!text.contains("recent activity"));
    v.historical.cycle_panel(false, false);
    assert!(v.historical.focus == HistoricalFocus::Allocation);
    v.historical.cycle_panel(false, false);
    assert!(v.historical.focus == HistoricalFocus::Snapshots);
}
