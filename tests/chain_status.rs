use crypto_portfolio_tui::{
    demo,
    model::{ChainStatus, Portfolio},
    ui::{
        self, Focus, View,
        chain_status::{self, Health},
    },
};
use jiff::Timestamp;
use ratatui::{Terminal, backend::TestBackend, style::Color};
const CHAINS: &[&str] = &[
    "arbitrum",
    "avalanche",
    "base",
    "bsc",
    "ethereum",
    "hyperliquid",
    "monad",
    "robinhood",
    "solana",
    "thru",
];

#[test]
fn bitcoin_status_shows_data_age_and_refresh_countdown_without_a_block_claim() {
    let mut p = portfolio();
    let mut source = p.sources.values().next().unwrap().clone();
    source.chain = "bitcoin".into();
    source.source = "Spot".into();
    source.state_cursor = None;
    source.cursor = Timestamp::now().as_second() as u64;
    p.chains.clear();
    p.sources.clear();
    p.chains.insert(
        "bitcoin".into(),
        ChainStatus {
            cursor: Some(source.cursor),
            snapshot_cursor: None,
            next_refresh_cursor: Some(source.cursor + 60),
            last_head_at: Some(Timestamp::now()),
            refreshing: false,
            progress: None,
        },
    );
    p.sources.insert("bitcoin/wallet/Spot".into(), source);
    let header = chain_status::header_line(&p, Some("bitcoin"), 160).to_string();
    assert!(
        header.contains("data ") && header.contains("In "),
        "{header}"
    );
    let mut view = View {
        chain: Some("bitcoin".into()),
        ..Default::default()
    };
    view.toggle_status(&p);
    let (lines, _) = render(&p, &mut view, 140, 36);
    let text = lines.join("\n");
    assert!(
        text.contains("next refresh") && text.contains("Oldest balance data"),
        "{text}"
    );
    assert!(!text.contains("Head block"));
}
fn portfolio() -> Portfolio {
    let mut p = demo::portfolio();
    let template = p.sources["solana/DemoMainWallet/Wallet"].clone();
    p.chains.clear();
    p.sources.clear();
    p.history.clear();
    for (i, chain) in CHAINS.iter().enumerate() {
        let cursor = 500_000_000 + i as u64;
        p.chains.insert(
            (*chain).into(),
            ChainStatus {
                progress: None,
                cursor: Some(cursor + 40),
                snapshot_cursor: Some(cursor),
                last_head_at: Some(Timestamp::now()),
                next_refresh_cursor: Some(cursor + 100),
                refreshing: false,
            },
        );
        let mut source = template.clone();
        source.chain = (*chain).into();
        source.cursor = cursor;
        source.state_cursor = Some(cursor);
        p.sources.insert(format!("{chain}/wallet/Wallet"), source);
    }
    p
}
fn render(
    p: &Portfolio,
    v: &mut View,
    width: u16,
    height: u16,
) -> (Vec<String>, ratatui::buffer::Buffer) {
    let mut t = Terminal::new(TestBackend::new(width, height)).unwrap();
    t.draw(|f| ui::draw(f, p, v, &Default::default(), &Default::default(), false))
        .unwrap();
    let buffer = t.backend().buffer().clone();
    let lines = buffer
        .content
        .chunks(width as usize)
        .map(|r| r.iter().map(|c| c.symbol()).collect::<String>())
        .collect();
    (lines, buffer)
}
#[test]
fn ten_chains_use_three_header_lines_and_the_same_table_origin_as_one_chain() {
    let many = portfolio();
    let mut one = many.clone();
    one.chains.retain(|c, _| c == "solana");
    one.sources.retain(|_, s| s.chain == "solana");
    let (many_lines, _) = render(&many, &mut View::default(), 160, 44);
    let (one_lines, _) = render(&one, &mut View::default(), 160, 44);
    let row = |lines: &Vec<String>| {
        lines
            .iter()
            .position(|l| l.contains("wallet assets"))
            .unwrap()
    };
    assert_eq!(row(&many_lines), row(&one_lines));
    assert_eq!(row(&many_lines), 4);
    for label in [
        "ARB", "AVAX", "BASE", "BSC", "ETH", "HYPE", "MON", "RH", "SOL", "THRU",
    ] {
        assert!(many_lines[2].contains(label), "{}", many_lines[2]);
    }
    assert!(many_lines[2].contains("i: status"));
    assert!(!many_lines[..4].join("\n").contains("500000000"));
    assert!(many_lines.iter().any(|l| l.contains("protocol positions")));
}

#[test]
fn quota_wait_and_request_progress_are_visible_without_creating_an_issue() {
    let mut p = portfolio();
    let status = p.chains.get_mut("hyperliquid").unwrap();
    status.refreshing = true;
    status.progress = Some(crypto_portfolio_tui::scheduling::collection::Progress {
        stage: "Reading data".into(),
        completed_requests: 28,
        scheduled_requests: 60,
        active_requests: 4,
        waiting_requests: 12,
        retry_attempts: 2,
        quota_wait_seconds: 8,
        elapsed_seconds: 22,
        budget_seconds: Some(100),
    });
    let mut view = View {
        status_open: true,
        ..Default::default()
    };
    view.status_table.select(Some(5));
    let (lines, _) = render(&p, &mut view, 180, 44);
    let text = lines.join("\n");
    assert!(text.contains("28 requests completed"), "{text}");
    assert!(text.contains("4 active") && text.contains("12 queued"));
    assert!(text.contains("Waiting before next request: 8s."));
    assert!(text.contains("No issues."));
    assert_eq!(
        chain_status::health(&p, "hyperliquid", &p.chains["hyperliquid"]),
        Health::Refreshing
    );
}
#[test]
fn health_handles_initial_failures_refreshes_overdue_cadences_and_api_sources() {
    let mut p = Portfolio::default();
    let mut status = ChainStatus::default();
    p.errors
        .insert("solana/initial".into(), "Waiting for first refresh".into());
    assert_eq!(chain_status::health(&p, "solana", &status), Health::Waiting);
    status.refreshing = true;
    assert_eq!(
        chain_status::health(&p, "solana", &status),
        Health::Refreshing
    );
    p.errors.insert("solana/RPC".into(), "Cannot poll".into());
    assert_eq!(chain_status::health(&p, "solana", &status), Health::Failed);
    p = portfolio();
    status = p.chains["solana"].clone();
    p.errors
        .insert("solana-other/RPC".into(), "Other chain".into());
    assert_eq!(chain_status::health(&p, "solana", &status), Health::Current);
    let next = status.next_refresh_cursor.unwrap();
    let cadence = next - status.snapshot_cursor.unwrap();
    status.cursor = Some(next + 1);
    assert_eq!(chain_status::health(&p, "solana", &status), Health::Current);
    status.cursor = Some(next + cadence);
    assert_eq!(chain_status::health(&p, "solana", &status), Health::Stale);
    status.refreshing = true;
    assert_eq!(
        chain_status::health(&p, "solana", &status),
        Health::Refreshing
    );
    let mut api = p.chains["hyperliquid"].clone();
    api.snapshot_cursor = None;
    p.sources
        .values_mut()
        .filter(|s| s.chain == "hyperliquid")
        .for_each(|s| s.state_cursor = None);
    assert_eq!(
        chain_status::health(&p, "hyperliquid", &api),
        Health::Current
    );
    p.chains.insert("hyperliquid".into(), api);
    let line = chain_status::header_line(&p, Some("hyperliquid"), 160).to_string();
    assert!(line.contains("data ") && line.contains("In 60 blocks"));
}
#[test]
fn strip_colors_match_health_and_narrow_headers_keep_the_status_hint() {
    let mut p = portfolio();
    p.chains.get_mut("base").unwrap().refreshing = true;
    p.errors.insert("ethereum/snapshot".into(), "Failed".into());
    p.sources.retain(|_, s| s.chain != "thru");
    let (_, buffer) = render(&p, &mut View::default(), 160, 44);
    let line = chain_status::header_line(&p, None, 160);
    for (label, color) in [
        ("BASE", Color::Yellow),
        ("ETH", Color::LightRed),
        ("THRU", Color::DarkGray),
        ("SOL", Color::LightGreen),
    ] {
        assert!(
            line.spans
                .iter()
                .any(|s| s.content.contains(label) && s.style.fg == Some(color))
        );
    }
    assert_eq!(buffer[(0, 4)].symbol(), "┌");
    let (narrow, _) = render(&p, &mut View::default(), 70, 23);
    assert!(narrow[2].contains("i: status"));
    assert!(narrow[2].contains('+'));
    assert!(narrow.iter().any(|l| l.contains("protocol positions")));
}
#[test]
fn selected_chain_shows_its_details_and_status_modal_preserves_live_filters_and_selections() {
    let p = portfolio();
    let mut v = View {
        chain: Some("solana".into()),
        wallet: Some("DemoMainWallet".into()),
        focus: Focus::Protocol,
        ..Default::default()
    };
    v.protocol_table.select(Some(3));
    v.details_scroll = 8;
    let (lines, _) = render(&p, &mut v, 160, 44);
    assert!(lines[2].contains("solana"));
    assert!(lines[2].contains("head slot"));
    assert!(lines[2].contains("In 60 slots"));
    // Rendering clamps a nonexistent position selection; use a real wallet row
    // to check that opening/closing the status panel changes no live selection.
    v.focus = Focus::Wallet;
    v.wallet_table.select(Some(1));
    v.legend_open = true;
    v.toggle_status(&p);
    assert!(!v.legend_open);
    assert_eq!(v.status_table.selected(), Some(8));
    let (lines, _) = render(&p, &mut v, 160, 44);
    let text = lines.join("\n");
    assert!(text.contains("chain status · live"));
    assert!(text.contains("avalanche"));
    assert!(text.contains("hyperliquid"));
    v.move_status_selection(&p, false);
    v.toggle_status(&p);
    assert_eq!(v.chain.as_deref(), Some("solana"));
    assert_eq!(v.wallet.as_deref(), Some("DemoMainWallet"));
    assert_eq!(v.focus, Focus::Wallet);
    assert_eq!(v.wallet_table.selected(), Some(1));
    assert_eq!(v.details_scroll, 8);
}
#[test]
fn advancing_head_does_not_look_like_a_failed_chains_balance_snapshot() {
    let mut p = portfolio();
    p.sources.retain(|_, source| source.chain != "ethereum");
    let status = p.chains.get_mut("ethereum").unwrap();
    status.snapshot_cursor = None;
    status.next_refresh_cursor = status.cursor.map(|head| head + 1);
    p.errors.insert(
        "ethereum/initial".into(),
        "Waiting for first refresh".into(),
    );
    p.errors.insert(
        "ethereum/snapshot".into(),
        "Upstream HTTP 403 Forbidden".into(),
    );
    let mut v = View::default();
    v.toggle_status(&p);
    let (lines, _) = render(&p, &mut v, 150, 48);
    let row = lines
        .iter()
        .find(|line| line.contains("ethereum") && line.contains("failed"))
        .unwrap();
    assert!(
        row.contains("No data") && row.contains("Retry in 1 block"),
        "{row}"
    );
    let text = lines.join("\n");
    assert!(text.contains("1 issues"));
    assert!(!text.contains("Waiting for first refresh"));
    assert!(text.contains("No balances collected yet"));
}

#[test]
fn status_panel_scrolls_chains_and_errors_with_missing_head_age() {
    let mut p = portfolio();
    p.chains.get_mut("hyperliquid").unwrap().snapshot_cursor = None;
    p.chains.get_mut("hyperliquid").unwrap().last_head_at = None;
    let error = (0..20)
        .map(|i| format!("error detail {i}\n"))
        .collect::<String>();
    p.errors.insert("hyperliquid/snapshot".into(), error);
    let mut v = View {
        chain: Some("hyperliquid".into()),
        ..Default::default()
    };
    v.toggle_status(&p);
    let (lines, _) = render(&p, &mut v, 70, 23);
    let text = lines.join("\n");
    assert!(text.contains("data age"));
    assert!(text.contains("failed"));
    assert!(text.contains('—'));
    assert!(text.contains("hyperliquid · failed"));
    v.status_details_scroll = 10;
    let (lines, _) = render(&p, &mut v, 70, 23);
    assert!(lines.join("\n").contains("error detail"));
    for _ in 0..30 {
        v.move_status_selection(&p, true);
    }
    let (lines, _) = render(&p, &mut v, 70, 20);
    assert_eq!(v.status_table.selected(), Some(9));
    assert!(v.status_table.offset() > 0);
    assert!(lines.join("\n").contains("THRU"));
}

fn staking_issue(wallet: &str, event: &str) -> String {
    format!(
        "Wallet staking discovery incomplete for {wallet}: {event} history unavailable or inconsistent; no catalog-wide balance scan was performed"
    )
}

fn with_monad_coverage_note() -> Portfolio {
    let mut p = portfolio();
    p.sources.get_mut("monad/wallet/Wallet").unwrap().notices.push(
        "Native MON staking coverage incomplete: current delegations and their rewards are tracked. Pending withdrawals and rewards for fully exited validators are not discovered and are excluded from this partial total.".into(),
    );
    p
}

fn with_solana_coverage_notes() -> Portfolio {
    let mut p = portfolio();
    let template = p.sources["solana/wallet/Wallet"].clone();
    for (protocol, notices) in [
        (
            "Kamino",
            vec![
                "Kamino leverage positions exist and are outside configured coverage",
                "Kamino liquidity positions exist and are outside configured coverage",
                "Kamino earn positions exist and are outside configured coverage",
                "Kamino privateCredit positions exist and are outside configured coverage",
                "Kamino staking positions exist and are outside configured coverage",
            ],
        ),
        (
            "Kamino Liquidity",
            vec![
                "Kamino farm principal includes active, warming-up, and pending-withdrawal shares; separate farm rewards are excluded",
                "Kamino separate reward-token balances/emissions are excluded",
                "Orca liquidity/trading fees included; farming rewards are not yet valued",
            ],
        ),
        (
            "Orca",
            vec!["Orca liquidity/trading fees included; farming rewards are not yet valued"],
        ),
        (
            "Raydium CLMM",
            vec![
                "Raydium CLMM liquidity/trading fees included; farming rewards are not yet valued",
            ],
        ),
        (
            "Meteora DLMM",
            vec![
                "Meteora DLMM farming rewards are not yet valued",
                "DLMM trading fees belong to a separate fee owner; excluded from this wallet",
            ],
        ),
        (
            "Meteora DAMM v2",
            vec![
                "Meteora DAMM v2 farming rewards are not yet valued",
                "DAMM permanently locked principal excluded; its claimable trading fees are included",
            ],
        ),
        ("Project0", vec!["Project0 emission rewards are excluded"]),
    ] {
        let mut source = template.clone();
        source.source = protocol.into();
        source.positions.clear();
        source.notices = notices.into_iter().map(str::to_owned).collect();
        p.sources
            .insert(format!("solana/wallet/{protocol}"), source);
    }
    let mut other = p.sources["solana/wallet/Kamino Liquidity"].clone();
    other.wallet = "AnotherWallet".into();
    other.label = "Other wallet".into();
    p.sources
        .insert("solana/another/Kamino Liquidity".into(), other);
    p
}

#[test]
fn known_solana_limits_are_deduplicated_coverage_without_changing_partial_data() {
    let mut p = with_solana_coverage_notes();
    let before = serde_json::to_value(&p).unwrap();
    for (width, height) in [(70, 23), (100, 30), (184, 44)] {
        let (lines, _) = render(&p, &mut View::default(), width, height);
        assert!(lines[height as usize - 2].contains("No issues"));
    }
    let mut view = View {
        chain: Some("solana".into()),
        ..Default::default()
    };
    view.toggle_status(&p);
    let text = render(&p, &mut view, 184, 70).0.join("\n");
    assert!(text.contains("No issues."));
    assert!(text.contains("Coverage (partial):"));
    assert!(text.contains("Kamino: earn positions exist and are outside configured coverage"));
    assert!(text.contains("Kamino: staking positions exist and are outside configured coverage"));
    assert_eq!(text.matches("Kamino farm principal includes").count(), 1);
    for protocol in [
        "Orca",
        "Raydium CLMM",
        "Meteora DLMM",
        "Meteora DAMM v2",
        "Project0",
    ] {
        assert!(text.contains(&format!("{protocol}:")));
    }
    assert_eq!(serde_json::to_value(&p).unwrap(), before);
    p.sample();
    let saved = crypto_portfolio_tui::snapshots::SavedSnapshot::capture(&p, None, Timestamp::now())
        .unwrap();
    assert!(p.incomplete());
    assert!(p.history.back().unwrap().partial);
    assert!(saved.point.partial);
    assert_eq!(saved.point.net_worth_usd, p.total());
    assert_eq!(saved.sources["solana/wallet/Kamino"].notices.len(), 5);
    assert_eq!(
        saved.sources["solana/wallet/Kamino Liquidity"]
            .notices
            .len(),
        3
    );
}

#[test]
fn solana_coverage_does_not_hide_stale_unpriced_unknown_or_failed_reads() {
    let mut p = with_solana_coverage_notes();
    let stale = "lending positionsRefreshedOn is stale (9483168s)";
    let unpriced =
        "LP mockJUP/SOL has an unverified or unpriced underlying; entire position is unpriced";
    let conversion = "Non-unit/slashed Kamino farm principal has an unsupported share conversion; total vault claim remains unknown";
    let unknown = "Kamino new-section positions exist and are outside configured coverage";
    p.sources
        .get_mut("solana/wallet/Kamino")
        .unwrap()
        .notices
        .extend([stale.into(), unknown.into()]);
    p.sources
        .get_mut("solana/wallet/Orca")
        .unwrap()
        .notices
        .push(unpriced.into());
    p.sources
        .get_mut("solana/wallet/Kamino Liquidity")
        .unwrap()
        .notices
        .push(conversion.into());
    p.errors
        .insert("solana/refresh".into(), "Solana RPC timed out".into());
    let before = serde_json::to_value(&p).unwrap();
    let mut view = View {
        chain: Some("monad".into()),
        ..Default::default()
    };
    view.toggle_status(&p);
    assert_eq!(
        view.status_table.selected(),
        p.chains.keys().position(|chain| chain == "solana")
    );
    let text = render(&p, &mut view, 184, 80).0.join("\n");
    for notice in [stale, unpriced, conversion, unknown, "Solana RPC timed out"] {
        assert!(text.contains(notice), "Missing {notice}");
    }
    assert!(text.contains("Last complete snapshot remains visible."));
    assert!(text.contains("Coverage (partial):"));
    assert!(text.contains("chain status · live · 5 issues"));
    assert!(render(&p, &mut View::default(), 184, 44).0[42].contains("! 5 issues"));
    assert_eq!(serde_json::to_value(&p).unwrap(), before);
}

#[test]
fn limited_thru_market_inventory_is_coverage_information_without_recurring_issues() {
    let mut p = portfolio();
    p.sources.get_mut("thru/wallet/Wallet").unwrap().notices.push("Thru DeFi coverage incomplete: bundled/configured markets only; automatic market discovery is disabled".into());
    let text = render(&p, &mut View::default(), 184, 44).0.join("\n");
    assert!(text.contains("No issues"));
    assert!(!text.contains("automatic market discovery"));
    let mut view = View {
        chain: Some("thru".into()),
        ..Default::default()
    };
    view.toggle_status(&p);
    let text = render(&p, &mut view, 184, 44).0.join("\n");
    assert!(text.contains("Coverage (partial):"));
    assert!(text.contains("Thru DeFi: bundled/configured markets only"));
    assert!(p.incomplete());
}

#[test]
fn known_monad_coverage_is_on_demand_information_and_preserves_partial_snapshots() {
    let mut p = with_monad_coverage_note();
    let before = serde_json::to_value(&p).unwrap();
    for (width, height) in [(70, 23), (100, 30), (184, 44)] {
        let (lines, _) = render(&p, &mut View::default(), width, height);
        assert!(lines[height as usize - 2].contains("No issues"));
        assert!(
            !lines
                .join("\n")
                .contains("Native MON staking coverage incomplete")
        );
    }
    let mut view = View {
        chain: Some("monad".into()),
        ..Default::default()
    };
    view.toggle_status(&p);
    assert_eq!(
        view.status_table.selected(),
        p.chains.keys().position(|chain| chain == "monad")
    );
    let text = render(&p, &mut view, 184, 44).0.join("\n");
    assert!(text.contains("No issues."));
    assert!(text.contains("Coverage (partial):"));
    assert!(text.contains("Native MON staking: current delegations"));
    assert!(text.contains("Pending withdrawals"));
    assert!(!text.contains("Native staking coverage incomplete"));
    assert_eq!(serde_json::to_value(&p).unwrap(), before);
    p.sample();
    let saved = crypto_portfolio_tui::snapshots::SavedSnapshot::capture(&p, None, Timestamp::now())
        .unwrap();
    assert!(p.incomplete());
    assert!(p.history.back().unwrap().partial);
    assert!(saved.point.partial);
    assert_eq!(saved.point.net_worth_usd, p.total());
    assert!(
        saved.sources["monad/wallet/Wallet"].notices[0]
            .starts_with("Native MON staking coverage incomplete")
    );
}

#[test]
fn known_monad_coverage_does_not_hide_real_issues_or_steal_their_focus() {
    let mut p = with_monad_coverage_note();
    let ethereum = p.sources.get_mut("ethereum/wallet/Wallet").unwrap();
    ethereum.notices = vec![staking_issue(&ethereum.wallet, "Staked(address,uint256)")];
    let mut view = View {
        chain: Some("monad".into()),
        ..Default::default()
    };
    view.toggle_status(&p);
    assert_eq!(
        view.status_table.selected(),
        p.chains.keys().position(|chain| chain == "ethereum")
    );
    assert!(render(&p, &mut View::default(), 184, 44).0[42].contains("! 1 issue"));

    p.errors.insert(
        "monad/snapshot".into(),
        "Provider failed reading MON staking state".into(),
    );
    p.sources
        .get_mut("monad/wallet/Wallet")
        .unwrap()
        .notices
        .push("Unexpected staking response".into());
    let mut view = View {
        chain: Some("monad".into()),
        ..Default::default()
    };
    view.toggle_status(&p);
    assert_eq!(
        view.status_table.selected(),
        p.chains.keys().position(|chain| chain == "monad")
    );
    let text = render(&p, &mut view, 184, 44).0.join("\n");
    assert!(text.contains("Provider failed reading MON staking state"));
    assert!(text.contains("Unexpected staking response"));
    assert!(text.contains("Coverage (partial):"));
    assert!(text.contains("chain status · live · 3 issues"));
    assert!(render(&p, &mut View::default(), 184, 44).0[42].contains("! 3 issues"));
}

#[test]
fn issue_footer_is_one_line_and_keeps_table_geometry_stable_at_all_supported_widths() {
    let healthy = portfolio();
    let mut affected = healthy.clone();
    let source = affected
        .sources
        .values_mut()
        .find(|s| s.chain == "ethereum")
        .unwrap();
    source.notices = (0..14)
        .map(|n| staking_issue(&source.wallet, &format!("Staked(address,uint256) #{n}")))
        .collect();
    for (width, height) in [(70, 23), (100, 30), (184, 44)] {
        let (clean, _) = render(&healthy, &mut View::default(), width, height);
        let (warning, _) = render(&affected, &mut View::default(), width, height);
        let summary = &warning[height as usize - 2];
        assert!(summary.contains("! 14 issues"), "{summary}");
        assert!(!summary.contains("i:"), "{summary}");
        assert!(warning[height as usize - 1].contains("i: status"));
        assert!(clean[height as usize - 2].contains("No issues"));
        assert!(!warning.join("\n").contains("catalog-wide"));
        assert!(!warning.join("\n").contains("Staked(address"));
        for panel in ["wallet assets", "protocol positions", "details ·"] {
            assert_eq!(
                clean.iter().position(|l| l.contains(panel)),
                warning.iter().position(|l| l.contains(panel))
            );
        }
        if width == 184 {
            assert!(warning[height as usize - 1].contains("q: quit"));
        }
    }
    assert!(
        affected.incomplete(),
        "Formatting must not clear coverage notices"
    );
    assert_eq!(affected.total(), healthy.total());
}

#[test]
fn opening_status_prefers_affected_chains_and_groups_events_without_losing_full_diagnostics() {
    let mut p = portfolio();
    let ethereum = p
        .sources
        .values_mut()
        .find(|s| s.chain == "ethereum")
        .unwrap();
    ethereum.label = "Public sample".into();
    ethereum.notices = vec![
        staking_issue(&ethereum.wallet, "Staked(address,uint256)"),
        staking_issue(&ethereum.wallet, "Deposit(address,uint256)"),
    ];
    let before = serde_json::to_value(&p).unwrap();
    let mut view = View {
        chain: Some("solana".into()),
        wallet: Some("DemoMainWallet".into()),
        ..Default::default()
    };
    view.toggle_status(&p);
    assert_eq!(view.status_table.selected(), Some(4));
    let (lines, _) = render(&p, &mut view, 184, 44);
    let text = lines.join("\n");
    assert!(text.contains("Ethereum / Public sample · Staking history unavailable"));
    assert!(text.contains("2 related reports"));
    assert!(text.contains("Some positions or rewards may be missing."));
    assert!(text.contains("Staked(address,uint256)"));
    assert!(text.contains("Deposit(address,uint256)"));
    assert_eq!(text.matches("Staking history unavailable").count(), 1);
    assert_eq!(view.chain.as_deref(), Some("solana"));
    assert_eq!(view.wallet.as_deref(), Some("DemoMainWallet"));
    assert_eq!(serde_json::to_value(&p).unwrap(), before);
}

#[test]
fn diagnostics_keep_unknown_notices_application_errors_and_all_scrolled_report_text() {
    let mut p = portfolio();
    p.errors.insert(
        "recording".into(),
        "Unable to append portfolio recording".into(),
    );
    p.errors.insert(
        "ethereum/snapshot".into(),
        "Provider failed while reading canonical state".into(),
    );
    let source = p
        .sources
        .values_mut()
        .find(|s| s.chain == "ethereum")
        .unwrap();
    source
        .notices
        .push("An unfamiliar protocol notice\nwith a full second diagnostic line".into());
    source
        .notices
        .extend((0..30).map(|n| staking_issue(&source.wallet, &format!("event-{n:02}"))));
    let mut view = View::default();
    view.toggle_status(&p);
    assert_eq!(view.status_table.selected(), Some(4));
    let mut text = String::new();
    for offset in (0..160).step_by(3) {
        view.status_details_scroll = offset;
        text.push_str(&render(&p, &mut view, 70, 23).0.join("\n"));
    }
    for diagnostic in [
        "Application issue",
        "Unable to append portfolio recording",
        "Last complete snapshot remains visible.",
        "Provider failed while reading canonical state",
        "An unfamiliar protocol notice",
        "with a full second diagnostic line",
        "event-00",
        "event-29",
    ] {
        assert!(text.contains(diagnostic), "Missing {diagnostic}");
    }
}

#[test]
fn chain_wide_notices_keep_the_explicit_affected_wallet_when_sources_repeat_them() {
    let mut p = portfolio();
    let mut other = p
        .sources
        .values()
        .find(|s| s.chain == "ethereum")
        .unwrap()
        .clone();
    other.wallet = "AnotherWallet".into();
    other.label = "Other wallet".into();
    let notice = staking_issue(&other.wallet, "Staked(address,uint256)");
    other.notices = vec![notice.clone()];
    p.sources
        .values_mut()
        .find(|s| s.chain == "ethereum")
        .unwrap()
        .notices = vec![notice];
    p.sources.insert("ethereum/another/Wallet".into(), other);
    let mut view = View::default();
    view.toggle_status(&p);
    let text = render(&p, &mut view, 184, 44).0.join("\n");
    assert!(
        text.contains("Ethereum / Other wallet · Staking history unavailable · 2 related reports")
    );
    assert_eq!(text.matches("Staking history unavailable").count(), 1);
}

#[test]
fn scope_status_marks_cached_data_and_keeps_paused_chains_out_of_stale_health() {
    let mut p = portfolio();
    p.collection.wallets = p
        .chains
        .keys()
        .map(|chain| {
            (
                chain.clone(),
                vec!["DemoMainWallet".into(), "second-wallet".into()],
            )
        })
        .collect();
    p.collection.scope.chain = Some("solana".into());
    p.collection.scope.wallet = Some("DemoMainWallet".into());
    p.errors
        .insert("ethereum/RPC".into(), "Previous failure".into());
    assert_eq!(
        chain_status::health(&p, "ethereum", &p.chains["ethereum"]),
        Health::Paused
    );
    assert_eq!(
        chain_status::health(&p, "solana", &p.chains["solana"]),
        Health::Current
    );
    let (lines, _) = render(
        &p,
        &mut View {
            chain: Some("solana".into()),
            wallet: Some("DemoMainWallet".into()),
            ..Default::default()
        },
        160,
        44,
    );
    assert!(lines[0].contains("includes paused data"));
    let (lines, _) = render(
        &p,
        &mut View {
            status_open: true,
            ..Default::default()
        },
        160,
        44,
    );
    let text = lines.join("\n");
    assert!(text.contains("paused"));
    assert!(!text.contains("mixed-slot"));
}

#[test]
fn independent_solana_slots_are_coverage_information_without_recurring_issues() {
    let mut p = with_solana_coverage_notes();
    for source in p
        .sources
        .values_mut()
        .filter(|source| source.chain == "solana")
    {
        source.state_cursor = None;
        if source.source == "Wallet" {
            source.notices.push("Solana account batches may observe different slots; balances and DeFi totals are not an atomic chain snapshot".into());
        }
    }
    p.chains.get_mut("solana").unwrap().snapshot_cursor = None;
    let mut view = View {
        chain: Some("solana".into()),
        ..Default::default()
    };
    view.toggle_status(&p);
    let text = render(&p, &mut view, 184, 80).0.join("\n");
    assert!(text.contains("Coverage (partial):"));
    assert!(text.contains("not an atomic chain snapshot"));
    assert!(text.contains("On-chain balances span multiple slots"));
    assert!(text.contains("No issues."));
    assert!(!text.contains("Source notice"));
    assert!(p.incomplete());
}
