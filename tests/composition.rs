use crypto_portfolio_tui::{
    chains::solana::SOL_MINT,
    demo,
    model::{Portfolio, TokenTrust, asset_key},
    ui::{
        self, View,
        live_chart::{StackedHistory, asset_color},
    },
};
use ratatui::{Terminal, backend::TestBackend};
use rust_decimal::Decimal;

fn wallet_only() -> Portfolio {
    let mut state = Portfolio::default();
    let mut wallet = demo::portfolio()
        .sources
        .remove("solana/DemoMainWallet/Wallet")
        .unwrap();
    wallet
        .positions
        .retain(|p| p.mint.as_deref() == Some(SOL_MINT));
    state.sources.insert("solana/main/Wallet".into(), wallet);
    state
}

#[test]
fn chart_and_others_follow_chain_and_wallet_filters_using_recorded_contributions() {
    use crypto_portfolio_tui::ui::live_chart::{HistoryScope, scoped_legend_assets};
    let mut state = wallet_only();
    let solana = state.sources.values_mut().next().unwrap();
    solana.positions[0].net_usd = Some(Decimal::from(10000));
    solana.notices.push("Solana-only coverage notice".into());
    let mut first = solana.clone();
    first.chain = "ethereum".into();
    first.wallet = "first".into();
    first.label = "First".into();
    first.notices.clear();
    first.positions[0].id = "native-eth".into();
    first.positions[0].mint = Some("native-eth".into());
    first.positions[0].name = "ETH".into();
    first.positions[0].net_usd = Some(Decimal::from(120));
    let mut dust = first.positions[0].clone();
    dust.id = "dust-a".into();
    dust.mint = Some("dust-a".into());
    dust.name = "DUST_A".into();
    dust.net_usd = Some(Decimal::ONE);
    first.positions.push(dust);
    let mut second = first.clone();
    second.wallet = "second".into();
    second.label = "Second".into();
    second.positions[0].id = "other".into();
    second.positions[0].mint = Some("other".into());
    second.positions[0].name = "OTHER".into();
    second.positions[0].net_usd = Some(Decimal::from(80));
    second.positions[1].id = "dust-b".into();
    second.positions[1].mint = Some("dust-b".into());
    second.positions[1].name = "DUST_B".into();
    state.sources.insert("ethereum/first/Wallet".into(), first);
    state
        .sources
        .insert("ethereum/second/Wallet".into(), second);
    state.sample();
    state
        .sources
        .get_mut("ethereum/first/Wallet")
        .unwrap()
        .positions[0]
        .net_usd = Some(Decimal::from(300));
    state.sample();
    assert_eq!(
        state.history[0].wallets["ethereum/first"].assets["ethereum/token/native-eth"],
        Decimal::from(120)
    );
    let scope = HistoryScope {
        chain: Some("ethereum"),
        wallet: None,
    };
    let entries = scoped_legend_assets(&state, Decimal::ONE, 65, scope);
    assert!(
        entries
            .iter()
            .all(|entry| !entry.key.starts_with("solana/"))
    );
    assert_eq!(
        entries
            .iter()
            .map(|entry| entry.latest_usd)
            .sum::<Decimal>(),
        Decimal::from(382)
    );
    let others = entries
        .iter()
        .find(|entry| entry.label == "Others")
        .unwrap();
    assert_eq!(others.latest_usd, Decimal::from(2));
    assert_eq!(others.children.len(), 2);
    assert!(
        others
            .children
            .iter()
            .all(|entry| entry.key.starts_with("ethereum/"))
    );
    let first_only = HistoryScope {
        chain: Some("ethereum"),
        wallet: Some("first"),
    };
    let first_entries = scoped_legend_assets(&state, Decimal::ONE, 65, first_only);
    assert_eq!(
        first_entries
            .iter()
            .map(|entry| entry.latest_usd)
            .sum::<Decimal>(),
        Decimal::from(301)
    );
    assert!(!first_entries.iter().any(|entry| entry.label == "OTHER"));
    for (scope, expected) in [(scope, "Latest $382.00"), (first_only, "Latest $301.00")] {
        let mut terminal = Terminal::new(TestBackend::new(65, 20)).unwrap();
        terminal
            .draw(|frame| {
                frame.render_widget(
                    StackedHistory {
                        portfolio: &state,
                        others_below_percent: Decimal::ONE,
                        focused: false,
                        scope,
                    },
                    frame.area(),
                )
            })
            .unwrap();
        let text = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(text.contains(expected));
        assert!(!text.contains("partial")); // Solana's notice must not mark ETH partial.
        assert!(!text.contains("■ SOL"));
    }
    // Cover the actual screen wiring as well as the chart widget: normal and
    // expanded legend views must pass the same chain/wallet scope to both.
    for legend_open in [false, true] {
        for (wallet, expected) in [(None, "Latest $382.00"), (Some("first"), "Latest $301.00")] {
            let mut view = View {
                chain: Some("ethereum".into()),
                wallet: wallet.map(str::to_owned),
                legend_open,
                ..Default::default()
            };
            let mut terminal = Terminal::new(TestBackend::new(160, 42)).unwrap();
            terminal
                .draw(|frame| {
                    ui::draw(
                        frame,
                        &state,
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
                .map(|cell| cell.symbol())
                .collect::<String>();
            assert!(text.contains(expected));
            assert!(!text.contains("■ SOL"));
        }
    }
    let color = entries
        .iter()
        .find(|entry| entry.label == "ETH")
        .unwrap()
        .color_index;
    assert_eq!(
        first_entries
            .iter()
            .find(|entry| entry.label == "ETH")
            .unwrap()
            .color_index,
        color
    );
}

#[test]
fn the_same_mint_across_wallets_has_one_segment_and_one_color() {
    let mut state = wallet_only();
    let mut second = state.sources.values().next().unwrap().clone();
    second.wallet = "second".into();
    second.label = "Second".into();
    let key = asset_key(&second, &second.positions[0]);
    let single = second.positions[0].net_usd.unwrap();
    state.sources.insert("solana/second/Wallet".into(), second);
    state.sample();
    let sample = state.history.back().unwrap();
    assert_eq!(sample.assets.len(), 1);
    assert_eq!(sample.assets[&key], single * Decimal::from(2));
    assert_eq!(sample.total_usd, sample.assets.values().copied().sum());
    let expected = asset_color(state.asset_series[&key].color_index);
    let mut terminal = Terminal::new(TestBackend::new(140, 42)).unwrap();
    terminal
        .draw(|frame| {
            ui::draw(
                frame,
                &state,
                &mut View::default(),
                &Default::default(),
                &Default::default(),
                false,
            )
        })
        .unwrap();
    let markers: Vec<_> = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .filter(|c| c.symbol() == "■")
        .collect();
    assert!(markers.len() >= 3); // Two wallet rows and the shared legend entry.
    assert!(markers.iter().all(|cell| cell.fg == expected));
}

#[test]
fn new_removed_and_returning_assets_do_not_reset_history_or_reassign_colors() {
    let mut state = wallet_only();
    state.sample();
    let wallet = state.sources.values().next().unwrap();
    let sol = wallet.positions[0].clone();
    let sol_key = asset_key(wallet, &sol);
    let sol_index = state.asset_series[&sol_key].color_index;
    let mut new = sol.clone();
    new.id = bs58::encode([99; 32]).into_string();
    new.mint = Some(new.id.clone());
    new.name = "NEW".into();
    new.trust = Some(TokenTrust::Verified);
    new.net_usd = Some(Decimal::from(500));
    let new_key = asset_key(wallet, &new);
    state.sources.values_mut().next().unwrap().positions = vec![new.clone(), sol.clone()];
    state.sample();
    let new_index = state.asset_series[&new_key].color_index;
    assert_ne!(new_index, sol_index);
    state.sources.values_mut().next().unwrap().positions = vec![new];
    state.sample();
    state
        .sources
        .values_mut()
        .next()
        .unwrap()
        .positions
        .push(sol);
    state.sample();
    assert_eq!(state.history.len(), 4);
    assert_eq!(state.asset_series[&sol_key].color_index, sol_index);
    assert_eq!(state.asset_series[&new_key].color_index, new_index);
    assert!(!state.history[0].assets.contains_key(&new_key));
    assert!(!state.history[2].assets.contains_key(&sol_key));
    assert!(state.history[3].assets.contains_key(&sol_key));
}

#[test]
fn indexing_notices_and_missing_prices_show_partial_bars_instead_of_an_empty_panel() {
    let mut state = wallet_only();
    state
        .sources
        .values_mut()
        .next()
        .unwrap()
        .notices
        .push("Kamino not indexed yet".into());
    state.sample();
    assert_eq!(state.history.len(), 1);
    assert!(state.history.back().unwrap().partial);
    let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
    terminal
        .draw(|frame| {
            frame.render_widget(
                StackedHistory {
                    portfolio: &state,
                    others_below_percent: Decimal::ONE,
                    focused: false,
                    scope: Default::default(),
                },
                frame.area(),
            )
        })
        .unwrap();
    let text: String = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(text.contains("Latest $"));
    assert!(text.contains("partial"));
    assert!(!text.contains('!')); // Status belongs in the header, not under each column.
    assert!(!text.contains("Waiting"));
    let painted = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .any(|c| ["█", "▀", "▄"].contains(&c.symbol()));
    assert!(painted);
    state
        .errors
        .insert("solana/snapshot".into(), "RPC failed".into());
    state.sample();
    assert_eq!(state.history.len(), 1);
}

#[test]
fn others_uses_combined_wallet_values_and_assets_keep_their_color_when_crossing_threshold() {
    let mut state = wallet_only();
    let source = state.sources.values_mut().next().unwrap();
    let template = source.positions[0].clone();
    source.positions[0].net_usd = Some(Decimal::from(9700));
    for (id, value) in [
        ("SHARED", 60),
        ("SMALL80", 80),
        ("SMALL50A", 50),
        ("SMALL50B", 50),
    ] {
        let mut position = template.clone();
        position.id = id.into();
        position.mint = Some(id.into());
        position.name = id.into();
        position.net_usd = Some(Decimal::from(value));
        source.positions.push(position);
    }
    let mut second = source.clone();
    second.wallet = "second".into();
    second.positions.retain(|p| p.name == "SHARED");
    state.sources.insert("solana/second/Wallet".into(), second);
    state.sample();
    let key = "solana/token/SHARED";
    let original_color = asset_color(state.asset_series[key].color_index);
    let render = |state: &Portfolio| {
        let mut terminal = Terminal::new(TestBackend::new(65, 20)).unwrap();
        terminal
            .draw(|frame| {
                frame.render_widget(
                    StackedHistory {
                        portfolio: state,
                        others_below_percent: Decimal::ONE,
                        focused: false,
                        scope: Default::default(),
                    },
                    frame.area(),
                )
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let text: String = buffer.content.iter().map(|c| c.symbol()).collect();
        (text, buffer.clone())
    };
    let (text, buffer) = render(&state);
    assert!(text.contains("■ Others"));
    assert!(text.contains("■ SHARED")); // 0.6% in each wallet, 1.2% combined.
    assert!(!text.contains("SMALL80"));
    assert!(!text.contains("SMALL50"));
    assert!(
        buffer
            .content
            .iter()
            .any(|c| ["█", "▀", "▄"].contains(&c.symbol())
                && (c.fg == original_color || c.bg == original_color))
    );
    assert_eq!(state.history[0].assets[key], Decimal::from(120));
    assert_eq!(state.history[0].assets.len(), 5);
    assert_eq!(state.history[0].total_usd, Decimal::from(10000));

    for value in [40, 60] {
        for source in state.sources.values_mut() {
            for p in &mut source.positions {
                if p.name == "SHARED" {
                    p.net_usd = Some(Decimal::from(value));
                }
            }
        }
        state.sample();
        assert_eq!(
            asset_color(state.asset_series[key].color_index),
            original_color
        );
    }
    // Re-rendering never rewrites the earlier ungrouped samples.
    render(&state);
    assert_eq!(state.history[0].assets[key], Decimal::from(120));
    assert_eq!(state.history[1].assets[key], Decimal::from(80));
    assert_eq!(state.history[2].assets[key], Decimal::from(120));
    assert_eq!(state.asset_series.len(), 5);
}

#[test]
fn rolling_history_keeps_3600_samples_without_recycling_asset_colors() {
    let mut state = wallet_only();
    state.sample();
    let series = state.asset_series.clone();
    state.sources.values_mut().next().unwrap().positions[0].net_usd = Some(Decimal::from(123));
    for _ in 0..3601 {
        state.sample();
    }
    assert_eq!(state.history.len(), 3600);
    assert_eq!(state.history.front().unwrap().total_usd, Decimal::from(123));
    for (key, asset) in series {
        assert_eq!(state.asset_series[&key].color_index, asset.color_index);
    }
}
