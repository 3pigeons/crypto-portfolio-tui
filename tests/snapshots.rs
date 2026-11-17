use crypto_portfolio_tui::{
    demo,
    model::{ChainStatus, Portfolio},
    snapshots::{SavedSnapshot, SnapshotArchive, SnapshotStore},
    ui::{self, View, historical::timeline},
};
use jiff::{SignedDuration, Timestamp};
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
            "portfolio-snapshots-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )))
    }
    fn store(&self) -> SnapshotStore {
        SnapshotStore::new(self.0.clone())
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn saved(total: i64, at: jiff::Timestamp, partial: bool) -> SavedSnapshot {
    let mut state = demo::portfolio();
    // Keep a single known-valued claim for exact chart values.
    let mut source = state.sources.values().next().unwrap().clone();
    source.positions.truncate(1);
    source.positions[0].net_usd = Some(Decimal::from(total));
    state.sources.clear();
    state.sources.insert("solana/test/Wallet".into(), source);
    if partial {
        state
            .errors
            .insert("solana/test".into(), "Missing source".into());
    }
    SavedSnapshot::capture(&state, Some(format!("Observation {total}")), at).unwrap()
}

#[test]
fn legacy_rfc3339_timestamps_preserve_offsets_nanoseconds_and_snapshot_names() {
    let dir = Directory::new();
    let utc = "2026-11-18T12:34:56.123456789Z";
    let at: Timestamp = utc.parse().unwrap();
    let mut portfolio = demo::portfolio();
    for source in portfolio.sources.values_mut() {
        source.fetched_at = at;
    }
    let mut payload =
        serde_json::to_value(SavedSnapshot::capture(&portfolio, None, at).unwrap()).unwrap();
    // Existing files use RFC 3339 strings. Offset forms must retain the same
    // instant and all nine fractional digits when loaded and saved again.
    payload["captured_at"] = "2026-11-18T20:34:56.123456789+08:00".into();
    for source in payload["sources"].as_object_mut().unwrap().values_mut() {
        source["fetched_at"] = "2026-11-18T12:34:56.123456789+00:00".into();
    }
    let legacy: SavedSnapshot = serde_json::from_value(payload).unwrap();
    assert_eq!(legacy.point.captured_at, at);
    assert!(
        legacy
            .sources
            .values()
            .all(|source| source.fetched_at == at)
    );
    let path = dir.store().save(legacy).unwrap();
    assert!(
        path.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("20261118T123456.123456789Z-")
    );
    let written: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(written["captured_at"], utc);
    let mut archive = SnapshotArchive::default();
    archive.reload(&dir.0).unwrap();
    assert_eq!(archive.points[0].captured_at, at);
    assert!(archive.warnings.is_empty());
}

#[test]
fn full_observation_and_exact_decimals_survive_a_new_store_and_process_style_reload() {
    let dir = Directory::new();
    let store = dir.store();
    let mut portfolio = demo::portfolio();
    let position = &mut portfolio
        .sources
        .get_mut("solana/DemoMainWallet/Wallet")
        .unwrap()
        .positions[0];
    let exact = Decimal::from_str_exact("1234567890.1234567890123456789").unwrap();
    position.amount = Some(exact);
    let total = portfolio.total();
    let path = store
        .save(
            SavedSnapshot::capture(&portfolio, Some("Month end".into()), Timestamp::now()).unwrap(),
        )
        .unwrap();
    drop(store);
    let reloaded: SavedSnapshot = serde_json::from_reader(fs::File::open(&path).unwrap()).unwrap();
    assert_eq!(reloaded.point.net_worth_usd, total);
    assert_eq!(
        reloaded.sources["solana/DemoMainWallet/Wallet"].positions[0].amount,
        Some(exact)
    );
    assert_eq!(reloaded.point.label.as_deref(), Some("Month end"));
    assert_eq!(reloaded.point.wallet_count, 1);
    assert_eq!(
        reloaded.point.chains["solana"].state_cursor,
        Some(300_000_020)
    );
    let json: serde_json::Value = serde_json::from_reader(fs::File::open(&path).unwrap()).unwrap();
    assert!(json.get("history").is_none());
    assert!(json.get("asset_series").is_none());
    let mut archive = SnapshotArchive::default();
    archive.reload(dir.store().directory()).unwrap();
    assert_eq!(archive.points.len(), 1);
    assert_eq!(archive.points[0].net_worth_usd, total);
    assert!(archive.warnings.is_empty());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn archive_is_read_only_and_loads_external_new_points_in_capture_time_order() {
    let dir = Directory::new();
    let mut archive = SnapshotArchive::default();
    archive.reload(&dir.0).unwrap();
    assert!(!dir.0.exists());
    let now = Timestamp::now();
    let store = dir.store();
    store.save(saved(300, now, false)).unwrap();
    store
        .save(saved(
            100,
            now - SignedDuration::from_hours(24 * (30)),
            false,
        ))
        .unwrap();
    archive.reload(&dir.0).unwrap();
    assert_eq!(
        archive
            .points
            .iter()
            .map(|p| p.net_worth_usd)
            .collect::<Vec<_>>(),
        vec![Decimal::from(100), Decimal::from(300)]
    );
    let second = store
        .save(saved(
            200,
            now - SignedDuration::from_hours(24 * (2)),
            false,
        ))
        .unwrap();
    archive.reload(&dir.0).unwrap();
    assert_eq!(archive.points.len(), 3);
    assert_eq!(archive.points[1].net_worth_usd, Decimal::from(200));
    fs::remove_file(second).unwrap();
    archive.reload(&dir.0).unwrap();
    assert_eq!(archive.points.len(), 2);
}

#[test]
fn concurrent_explicit_triggers_at_the_same_time_produce_distinct_complete_files() {
    let dir = Directory::new();
    let now = Timestamp::now();
    let threads: Vec<_> = (0..8)
        .map(|n| {
            let path = dir.0.clone();
            std::thread::spawn(move || SnapshotStore::new(path).save(saved(n, now, false)).unwrap())
        })
        .collect();
    let paths: std::collections::BTreeSet<_> =
        threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(paths.len(), 8);
    let mut archive = SnapshotArchive::default();
    archive.reload(&dir.0).unwrap();
    assert_eq!(archive.points.len(), 8);
    assert!(archive.warnings.is_empty());
    assert!(
        fs::read_dir(&dir.0)
            .unwrap()
            .all(|e| e.unwrap().path().extension().unwrap() == "json")
    );
}

#[test]
fn corrupt_future_schema_and_interrupted_files_never_create_fake_zero_points() {
    let dir = Directory::new();
    let store = dir.store();
    let now = Timestamp::now();
    store.save(saved(25, now, false)).unwrap();
    let future = store.save(saved(99, now, false)).unwrap();
    let mut json: serde_json::Value =
        serde_json::from_reader(fs::File::open(&future).unwrap()).unwrap();
    json["schema_version"] = 999.into();
    fs::write(future, serde_json::to_vec(&json).unwrap()).unwrap();
    fs::write(dir.0.join("broken.json"), b"{interrupted").unwrap();
    fs::write(dir.0.join(".unpublished.tmp"), b"{interrupted").unwrap();
    let mut archive = SnapshotArchive::default();
    archive.reload(&dir.0).unwrap();
    assert_eq!(archive.points.len(), 1);
    assert_eq!(archive.points[0].net_worth_usd, Decimal::from(25));
    assert_eq!(archive.warnings.len(), 2);
    fs::write(dir.0.join("broken.json"), b"{}").unwrap();
    archive.reload(&dir.0).unwrap();
    assert_eq!(archive.warnings.len(), 2);
}

#[test]
fn partial_and_missing_chain_observations_are_explicit_and_empty_portfolios_cannot_save() {
    let mut portfolio = demo::portfolio();
    assert!(
        !SavedSnapshot::capture(&portfolio, None, Timestamp::now())
            .unwrap()
            .point
            .partial
    );
    portfolio
        .chains
        .insert("ethereum".into(), ChainStatus::default());
    assert!(
        SavedSnapshot::capture(&portfolio, None, Timestamp::now())
            .unwrap()
            .point
            .partial
    );
    portfolio.chains.remove("ethereum");
    portfolio.sources.values_mut().next().unwrap().positions[0].net_usd = None;
    let snapshot = SavedSnapshot::capture(&portfolio, None, Timestamp::now()).unwrap();
    assert!(snapshot.point.partial);
    assert_eq!(snapshot.point.unpriced_positions, 1);
    assert!(SavedSnapshot::capture(&Portfolio::default(), None, Timestamp::now()).is_err());
    assert!(
        SavedSnapshot::capture(&portfolio, Some("bad\nlabel".into()), Timestamp::now()).is_err()
    );
}

#[test]
fn timeline_uses_elapsed_time_and_marks_only_changes_in_recorded_coverage() {
    let now = Timestamp::now();
    let points = vec![
        saved(10, now, false).point,
        saved(20, now + SignedDuration::from_hours(24), false).point,
        saved(2, now + SignedDuration::from_hours(24 * (2)), true).point,
        saved(30, now + SignedDuration::from_hours(24 * (90)), false).point,
    ];
    let data = timeline(&points);
    assert_eq!(data.points.len(), 4);
    assert_eq!(data.coverage_changes, vec![data.points[2], data.points[3]]);
    assert_eq!(data.points[1].0 - data.points[0].0, 86400.0);
    assert_eq!(data.points[3].0 - data.points[0].0, 90.0 * 86400.0);
}

#[test]
fn historical_rendering_handles_empty_single_zero_negative_and_partial_values() {
    for values in [vec![], vec![0], vec![-10], vec![-10, 20, 0]] {
        let dir = Directory::new();
        let store = dir.store();
        let now = Timestamp::now();
        for (i, value) in values.iter().enumerate() {
            store
                .save(saved(
                    *value,
                    now + SignedDuration::from_hours(24 * (i as i64)),
                    i == 1,
                ))
                .unwrap();
        }
        let mut view = View::default();
        view.historical.enabled = true;
        view.historical.reload(&store);
        for (width, height) in [(140, 42), (70, 23)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal
                .draw(|f| {
                    ui::draw(
                        f,
                        &Portfolio::default(),
                        &mut view,
                        &Default::default(),
                        &Default::default(),
                        false,
                    )
                })
                .unwrap();
            let text = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|c| c.symbol())
                .collect::<String>();
            assert!(text.contains("HISTORICAL"));
            assert!(text.contains("net worth"));
            if values.is_empty() {
                assert!(text.contains("No saved snapshots yet"));
            } else {
                assert!(text.contains("Selected"));
            }
        }
    }
}

#[test]
fn browsing_an_older_observation_survives_external_additions_and_latest_can_follow() {
    let dir = Directory::new();
    let store = dir.store();
    let now = Timestamp::now();
    store.save(saved(10, now, false)).unwrap();
    store
        .save(saved(20, now + SignedDuration::from_hours(24), false))
        .unwrap();
    let mut view = ui::historical::HistoricalView::default();
    view.reload(&store);
    assert_eq!(view.table.selected(), Some(1));
    view.select_end(false);
    let selected = view.archive.points[0].id.clone();
    store
        .save(saved(30, now + SignedDuration::from_hours(24 * (2)), false))
        .unwrap();
    view.reload(&store);
    assert_eq!(
        view.archive.points[view.table.selected().unwrap()].id,
        selected
    );
    view.select_end(true);
    store
        .save(saved(40, now + SignedDuration::from_hours(24 * (3)), false))
        .unwrap();
    view.reload(&store);
    assert_eq!(view.table.selected(), Some(3));
}

#[test]
fn an_entirely_partial_history_renders_a_visible_line_between_saved_points() {
    let now = Timestamp::now();
    let points = vec![
        saved(100, now, true).point,
        saved(150, now + SignedDuration::from_hours(24 * (30)), true).point,
        saved(120, now + SignedDuration::from_hours(24 * (60)), true).point,
    ];
    let data = timeline(&points);
    assert_eq!(data.points.len(), 3);
    assert!(data.coverage_changes.is_empty());
    let mut view = View::default();
    view.historical.enabled = true;
    view.historical.archive.points = points;
    view.historical.table.select(Some(0));
    let mut terminal = Terminal::new(TestBackend::new(100, 42)).unwrap();
    terminal
        .draw(|f| {
            ui::draw(
                f,
                &Portfolio::default(),
                &mut view,
                &Default::default(),
                &Default::default(),
                false,
            )
        })
        .unwrap();
    let buffer = terminal.backend().buffer();
    let legend_y = buffer
        .content
        .chunks(100)
        .position(|row| {
            row.iter()
                .map(|c| c.symbol())
                .collect::<String>()
                .contains("● Priced net worth")
        })
        .unwrap();
    let line_pixels = (5..legend_y as u16)
        .flat_map(|y| (1..99).map(move |x| &buffer[(x, y)]))
        .filter(|cell| {
            cell.fg == ratatui::style::Color::Cyan
                && cell
                    .symbol()
                    .chars()
                    .any(|c| ('\u{2801}'..='\u{28ff}').contains(&c))
        })
        .count();
    assert!(
        line_pixels > 10,
        "Expected connected priced-value line, found {line_pixels} line cells"
    );
}
