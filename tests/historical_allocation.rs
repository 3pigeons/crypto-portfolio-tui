use crypto_portfolio_tui::{
    demo,
    model::{AssetComponent, Portfolio, Position, SourceSnapshot, TokenTrust},
    snapshots::{
        SavedSnapshot, SnapshotArchive, SnapshotStore,
        allocation::{Allocation, Grouping},
    },
    ui::{
        self, View,
        historical::{HistoricalFocus, allocation::allocation_color},
    },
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
            "portfolio-allocation-test-{}-{}",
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
fn position(id: &str, name: &str, mint: Option<&str>, assets: i64, debt: i64) -> Position {
    Position {
        id: id.into(),
        name: name.into(),
        mint: mint.map(str::to_owned),
        amount: None,
        accounts: vec![],
        components: vec![],
        reserved_amount: None,
        valuation_error: None,
        assets_usd: Some(assets.into()),
        debt_usd: Some(debt.into()),
        net_usd: Some((assets - debt).into()),
        price_usd: None,
        price_slot: None,
        price_source: None,
        details: String::new(),
        ignored: false,
        trust: Some(TokenTrust::Verified),
        ltv: None,
        liquidation_ltv: None,
    }
}
fn leg(mint: &str, symbol: &str, value: i64, kind: &str) -> AssetComponent {
    AssetComponent {
        mint: mint.into(),
        symbol: symbol.into(),
        amount: value.into(),
        kind: kind.into(),
        trust: TokenTrust::Verified,
        price_usd: Some(Decimal::ONE),
        price_slot: None,
        price_source: Some("Recorded fixture".into()),
        value_usd: Some(value.into()),
    }
}
fn source(chain: &str, wallet: &str, protocol: &str, positions: Vec<Position>) -> SourceSnapshot {
    SourceSnapshot {
        chain: chain.into(),
        wallet: wallet.into(),
        label: wallet.into(),
        source: protocol.into(),
        cursor: 100,
        state_cursor: Some(100),
        fetched_at: Timestamp::now(),
        positions,
        notices: vec![],
        freshness: "Saved fixture; no live reads".into(),
    }
}
fn fixture() -> SavedSnapshot {
    let mut p = Portfolio::default();
    let mut unknown = position("unpriced", "UNPRICED", Some("unpriced"), 0, 0);
    unknown.net_usd = None;
    unknown.assets_usd = None;
    let mut spam = position("spam", "SPAM", Some("spam"), 9999, 0);
    spam.trust = Some(TokenTrust::Unverified);
    let mut ignored = position("ignored", "IGNORED", Some("ignored"), 9999, 0);
    ignored.ignored = true;
    let mut loan = position("loan", "Lending", None, 1500, 600);
    loan.components = vec![
        leg("sol", "SOL", 1000, "collateral"),
        leg("usdc", "USDC", 500, "deposit"),
        leg("usdc", "USDC", 600, "debt"),
    ];
    let sources = vec![
        source(
            "solana",
            "a",
            "Wallet",
            vec![
                position("sol", "SOL", Some("sol"), 1000, 0),
                position("usdc", "USDC", Some("usdc"), 100, 0),
                position("dust", "DUST", Some("dust"), 4, 0),
                unknown,
                spam,
                ignored,
            ],
        ),
        source(
            "solana",
            "b",
            "Wallet",
            vec![
                position("sol", "SOL", Some("sol"), 200, 0),
                position("usdc", "USDC", Some("usdc"), 100, 0),
            ],
        ),
        source(
            "ethereum",
            "a",
            "Wallet",
            vec![position("eth", "ETH", Some("eth"), 500, 0)],
        ),
        source("solana", "a", "Kamino", vec![loan]),
        source(
            "solana",
            "b",
            "LP",
            vec![position("pool", "Opaque LP", None, 50, 0)],
        ),
        source(
            "hyperliquid",
            "a",
            "Perps",
            vec![position("loss", "Negative equity", None, 0, 10)],
        ),
    ];
    for (i, s) in sources.into_iter().enumerate() {
        p.sources.insert(i.to_string(), s);
    }
    SavedSnapshot::capture(&p, Some("Allocation fixture".into()), Timestamp::now()).unwrap()
}
fn sum(
    items: &[crypto_portfolio_tui::snapshots::allocation::AllocationItem],
    assets: bool,
) -> Decimal {
    items
        .iter()
        .map(|i| if assets { i.assets_usd } else { i.debt_usd })
        .sum()
}

#[test]
fn every_group_reconciles_saved_net_worth_and_looks_through_components_once() {
    let saved = fixture();
    let allocation = Allocation::from_snapshot(&saved).unwrap();
    assert_eq!(allocation.assets_usd, Decimal::from(3454));
    assert_eq!(allocation.debt_usd, Decimal::from(610));
    assert_eq!(allocation.net_usd, Decimal::from(2844));
    assert_eq!(allocation.unpriced_positions, 1);
    assert!(allocation.partial);
    for group in [
        Grouping::Asset,
        Grouping::Chain,
        Grouping::Wallet,
        Grouping::Protocol,
    ] {
        assert_eq!(sum(&allocation.groups[&group], true), allocation.assets_usd);
        assert_eq!(sum(&allocation.groups[&group], false), allocation.debt_usd);
    }
    let tokens = &allocation.groups[&Grouping::Asset];
    let sol = tokens.iter().find(|i| i.key == "asset/solana/sol").unwrap();
    assert_eq!(sol.assets_usd, Decimal::from(2200));
    let usdc = tokens
        .iter()
        .find(|i| i.key == "asset/solana/usdc")
        .unwrap();
    assert_eq!(usdc.assets_usd, Decimal::from(700));
    assert_eq!(usdc.debt_usd, Decimal::from(600));
    assert!(!tokens.iter().any(|i| i.label.contains("Lending"))); // No duplicate parent equity.
    assert!(tokens.iter().any(|i| i.label == "LP/Opaque LP"));
    assert!(
        !tokens
            .iter()
            .any(|i| ["SPAM", "IGNORED", "UNPRICED"].contains(&i.label.as_str()))
    );
}

#[test]
fn identity_uses_chain_and_mint_even_for_matching_labels_or_wallet_addresses() {
    let mut saved = fixture();
    saved
        .sources
        .values_mut()
        .find(|s| s.chain == "ethereum")
        .unwrap()
        .positions[0]
        .name = "SOL".into();
    let allocation = Allocation::from_snapshot(&saved).unwrap();
    assert_eq!(
        allocation.groups[&Grouping::Asset]
            .iter()
            .filter(|i| i.label == "SOL")
            .count(),
        2
    );
    assert!(
        allocation.groups[&Grouping::Wallet]
            .iter()
            .any(|i| i.key == "wallet/solana/a")
    );
    assert!(
        allocation.groups[&Grouping::Wallet]
            .iter()
            .any(|i| i.key == "wallet/ethereum/a")
    );
    assert_eq!(
        allocation.groups[&Grouping::Protocol]
            .iter()
            .filter(|i| i.label == "Wallet")
            .count(),
        1
    );
}

#[test]
fn others_groups_dust_without_hiding_material_debt_and_keeps_exact_totals() {
    let allocation = Allocation::from_snapshot(&fixture()).unwrap();
    let rows = allocation.grouped(Grouping::Asset, Decimal::ONE).unwrap();
    let others = rows.iter().find(|r| r.item.label == "Others").unwrap();
    assert_eq!(others.item.assets_usd, Decimal::from(4));
    assert_eq!(others.children.len(), 1);
    // Negative equity is only 0% of assets, but its debt exceeds 1% of debt.
    assert!(rows.iter().any(|r| r.item.label == "Perps/Negative equity"));
    assert_eq!(
        rows.iter().map(|r| r.item.assets_usd).sum::<Decimal>(),
        allocation.assets_usd
    );
    assert_eq!(
        rows.iter().map(|r| r.item.debt_usd).sum::<Decimal>(),
        allocation.debt_usd
    );
    assert!(
        allocation
            .grouped(Grouping::Asset, Decimal::ZERO)
            .unwrap()
            .iter()
            .all(|r| r.children.is_empty())
    );
}

#[test]
fn negative_equity_and_missing_gross_data_are_visible_without_negative_pie_slices() {
    let mut saved = fixture();
    saved.sources.clear();
    let mut claim = position("claim", "Net-only claim", None, 0, 0);
    claim.net_usd = Some(Decimal::from(-20));
    claim.assets_usd = None;
    claim.debt_usd = None;
    saved.sources.insert(
        "claim".into(),
        source("hyperliquid", "a", "Perps", vec![claim]),
    );
    saved.point.net_worth_usd = Decimal::from(-20);
    let allocation = Allocation::from_snapshot(&saved).unwrap();
    assert_eq!(allocation.assets_usd, Decimal::ZERO);
    assert_eq!(allocation.debt_usd, Decimal::from(20));
    assert_eq!(allocation.unresolved_positions, 1);
    assert!(allocation.partial);
    let rows = allocation.grouped(Grouping::Asset, Decimal::ONE).unwrap();
    assert_eq!(rows.len(), 1);
}

#[test]
fn corrupt_or_inconsistent_valuations_do_not_recalculate_snapshot_totals() {
    let mut saved = fixture();
    saved.point.net_worth_usd += Decimal::ONE;
    assert!(Allocation::from_snapshot(&saved).is_err());
    saved.point.net_worth_usd -= Decimal::ONE;
    saved
        .sources
        .values_mut()
        .find(|s| s.source == "Kamino")
        .unwrap()
        .positions[0]
        .assets_usd = Some(Decimal::from(5000));
    assert!(Allocation::from_snapshot(&saved).is_err());
}

#[test]
fn incomplete_component_breakdown_stays_a_single_claim_instead_of_losing_debt() {
    let mut saved = fixture();
    let loan = &mut saved
        .sources
        .values_mut()
        .find(|s| s.source == "Kamino")
        .unwrap()
        .positions[0];
    loan.components[2].value_usd = None;
    let allocation = Allocation::from_snapshot(&saved).unwrap();
    let parent = allocation.groups[&Grouping::Asset]
        .iter()
        .find(|i| i.label == "Kamino/Lending")
        .unwrap();
    assert_eq!(parent.assets_usd, Decimal::from(1500));
    assert_eq!(parent.debt_usd, Decimal::from(600));
    assert_eq!(allocation.net_usd, saved.point.net_worth_usd);
}

fn render(view: &mut View, width: u16, height: u16) -> String {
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
        .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}
#[test]
fn selecting_old_snapshots_updates_allocation_without_live_portfolio_or_current_prices() {
    let dir = Directory::new();
    let store = dir.store();
    let mut first = fixture();
    first.point.captured_at -= jiff::SignedDuration::from_hours(24 * (30));
    store.save(first).unwrap();
    let current = demo::portfolio();
    store
        .save(SavedSnapshot::capture(&current, Some("Latest".into()), Timestamp::now()).unwrap())
        .unwrap();
    let mut view = View::default();
    view.historical.enabled = true;
    view.historical.reload(&store);
    assert_eq!(
        view.historical.allocation.data.as_ref().unwrap().net_usd,
        current.total()
    );
    view.historical.select_end(false);
    assert_eq!(
        view.historical.allocation.data.as_ref().unwrap().net_usd,
        Decimal::from(2844)
    );
    let text = render(&mut view, 160, 44);
    assert!(text.contains("selected allocation"));
    assert!(text.contains("all-chain priced net worth"));
    assert!(text.contains("$2844.00"));
    assert!(text.contains("SOL"));
    view.historical.focus = HistoricalFocus::Allocation;
    view.historical.allocation.cycle_grouping();
    assert!(render(&mut view, 160, 44).contains("allocation · chain"));
    assert_eq!(
        view.historical.allocation.data.as_ref().unwrap().net_usd,
        Decimal::from(2844)
    );
}

#[test]
fn colors_survive_sort_changes_group_switches_and_others_expansion_keeps_chart() {
    let dir = Directory::new();
    dir.store().save(fixture()).unwrap();
    let mut view = View::default();
    view.historical.enabled = true;
    view.historical.reload(&dir.store());
    let color = rendered_marker_color(&mut view, "■ SOL");
    let collapsed = render(&mut view, 160, 44);
    assert!(collapsed.contains("Others"));
    view.historical.focus = HistoricalFocus::Allocation;
    view.historical.allocation.select_end(true);
    render(&mut view, 160, 44);
    view.historical.allocation.toggle_others();
    let expanded = render(&mut view, 160, 44);
    assert!(expanded.contains("DUST"));
    assert!(expanded.contains("Others"));
    assert!(expanded.contains("all-chain priced net worth"));
    assert_eq!(color, rendered_marker_color(&mut view, "■ SOL"));
    view.historical.allocation.cycle_grouping();
    render(&mut view, 160, 44);
    for _ in 0..3 {
        view.historical.allocation.cycle_grouping();
    }
    assert_eq!(color, rendered_marker_color(&mut view, "■ SOL"));
    let mut restarted = View::default();
    restarted.historical.enabled = true;
    restarted.historical.reload(&dir.store());
    assert_eq!(color, rendered_marker_color(&mut restarted, "■ SOL"));
    assert_eq!(
        view.historical.allocation.data.as_ref().unwrap().assets_usd,
        Decimal::from(3454)
    );
}

#[test]
fn narrow_screens_switch_panels_and_failed_holdings_never_leave_previous_allocation_visible() {
    let dir = Directory::new();
    let store = dir.store();
    let path = store.save(fixture()).unwrap();
    let mut view = View::default();
    view.historical.enabled = true;
    view.historical.reload(&store);
    assert!(render(&mut view, 80, 30).contains("all-chain priced net worth"));
    view.historical.cycle_focus();
    let text = render(&mut view, 80, 30);
    assert!(text.contains("selected allocation"));
    assert!(text.contains("SOL"));
    let mut value: serde_json::Value =
        serde_json::from_reader(fs::File::open(&path).unwrap()).unwrap();
    value["sources"] = serde_json::json!({});
    fs::write(path, serde_json::to_vec(&value).unwrap()).unwrap();
    view.historical.reload(&store);
    assert!(view.historical.allocation.data.is_none());
    assert!(view.historical.allocation.error.is_some());
    assert!(render(&mut view, 160, 44).contains("Allocation unavailable"));
    assert_eq!(view.historical.archive.points.len(), 1);
}

#[test]
fn archive_loads_holdings_lazily_and_reports_whether_files_changed() {
    let dir = Directory::new();
    let store = dir.store();
    let path = store.save(fixture()).unwrap();
    let mut archive = SnapshotArchive::default();
    assert!(archive.reload(&dir.0).unwrap());
    assert!(!archive.reload(&dir.0).unwrap());
    let id = archive.points[0].id.clone();
    let loaded = archive.load_snapshot(&id).unwrap();
    assert_eq!(loaded.sources.len(), 6);
    let mut value: serde_json::Value =
        serde_json::from_reader(fs::File::open(&path).unwrap()).unwrap();
    value["net_worth_usd"] = "999".into();
    fs::write(path, serde_json::to_vec(&value).unwrap()).unwrap();
    assert!(archive.load_snapshot(&id).is_err());
}

fn rendered_marker_color(view: &mut View, label: &str) -> ratatui::style::Color {
    let mut terminal = Terminal::new(TestBackend::new(160, 44)).unwrap();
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
    for (y, row) in terminal.backend().buffer().content.chunks(160).enumerate() {
        let line = row.iter().map(|c| c.symbol()).collect::<String>();
        if let Some(byte) = line.find(label) {
            let x = line[..byte].chars().count();
            let color = terminal.backend().buffer()[(x as u16, y as u16)].fg;
            assert_eq!(color, allocation_color("asset/solana/sol"));
            return color;
        }
    }
    panic!("Missing rendered marker {label}");
}

#[test]
fn exactly_one_percent_is_not_others_and_zero_totals_do_not_divide_by_zero() {
    let mut p = Portfolio::default();
    p.sources.insert(
        "wallet".into(),
        source(
            "ethereum",
            "a",
            "Wallet",
            vec![
                position("big", "BIG", Some("big"), 99, 0),
                position("one", "ONE", Some("one"), 1, 0),
            ],
        ),
    );
    let saved = SavedSnapshot::capture(&p, None, Timestamp::now()).unwrap();
    let allocation = Allocation::from_snapshot(&saved).unwrap();
    let rows = allocation.grouped(Grouping::Asset, Decimal::ONE).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r.children.is_empty()));
    for s in p.sources.values_mut() {
        for position in &mut s.positions {
            position.assets_usd = Some(Decimal::ZERO);
            position.net_usd = Some(Decimal::ZERO);
        }
    }
    let saved = SavedSnapshot::capture(&p, None, Timestamp::now()).unwrap();
    let allocation = Allocation::from_snapshot(&saved).unwrap();
    assert!(
        allocation
            .grouped(Grouping::Asset, Decimal::ONE)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn adding_gross_assets_does_not_erase_original_subcent_net_precision() {
    let mut large = position("large", "Large gross claim", None, 1, 0);
    large.assets_usd = Some(Decimal::from_str_exact("1000000000000000.1234567890123").unwrap());
    large.debt_usd = Some(Decimal::from_str_exact("999999999999999.1234567890123").unwrap());
    let tiny = Decimal::from_str_exact("0.00000000000000000001").unwrap();
    let mut small = position("small", "Small", Some("small"), 0, 0);
    small.assets_usd = Some(tiny);
    small.net_usd = Some(tiny);
    let mut p = Portfolio::default();
    p.sources.insert(
        "wallet".into(),
        source("ethereum", "a", "Wallet", vec![large, small]),
    );
    let saved = SavedSnapshot::capture(&p, None, Timestamp::now()).unwrap();
    let allocation = Allocation::from_snapshot(&saved).unwrap();
    assert_eq!(allocation.net_usd, Decimal::ONE + tiny);
    assert_eq!(allocation.net_usd, saved.point.net_worth_usd);
}
