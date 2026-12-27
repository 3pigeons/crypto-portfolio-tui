use crate::chains::solana::SOL_MINT;
use crate::model::{ChainStatus, Portfolio, Position, SourceSnapshot, TokenTrust};
use jiff::{SignedDuration, Timestamp};
use rust_decimal::Decimal;

pub fn portfolio() -> Portfolio {
    let mut state = Portfolio::default();
    let now = Timestamp::now();
    state.chains.insert(
        "solana".into(),
        ChainStatus {
            progress: None,
            cursor: Some(300_000_020),
            snapshot_cursor: Some(300_000_020),
            last_head_at: Some(now),
            next_refresh_cursor: Some(300_000_040),
            refreshing: false,
        },
    );
    let mut wallet = SourceSnapshot {
        chain: "solana".into(),
        wallet: "DemoMainWallet".into(),
        label: "Main".into(),
        source: "Wallet".into(),
        cursor: 300_000_020,
        state_cursor: Some(300_000_020),
        fetched_at: now,
        notices: vec![],
        freshness: "DEMO fixture · no network requests".into(),
        positions: vec![
            asset(
                "SOL",
                SOL_MINT,
                Decimal::new(12575, 2),
                Decimal::new(1257500, 2),
            ),
            asset(
                "USDC",
                "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v",
                Decimal::from(8420),
                Decimal::from(8420),
            ),
            asset(
                "JitoSOL",
                "J1toso1uCk3RLmjorhTtrVwY9HJ7X8V9yYac6Y7kGCPn",
                Decimal::from(42),
                Decimal::from(5250),
            ),
        ],
    };
    let mut spam = asset(
        "Unknown token",
        "DemoUnpricedMint",
        Decimal::from(100_000_000),
        Decimal::ZERO,
    );
    spam.assets_usd = None;
    spam.net_usd = None;
    spam.trust = Some(TokenTrust::Unverified);
    spam.details = "Not in startup verified set · demo unsolicited token".into();
    wallet.positions.push(spam);
    state
        .sources
        .insert("solana/DemoMainWallet/Wallet".into(), wallet);
    let protocol = SourceSnapshot {
        chain: "solana".into(),
        wallet: "DemoMainWallet".into(),
        label: "Main".into(),
        source: "Kamino".into(),
        cursor: 300_000_020,
        state_cursor: None,
        fetched_at: now,
        notices: vec![],
        freshness: "DEMO fixture · indexed positions".into(),
        positions: vec![
            loan("Lending", "DemoLendingObligation", 20000, 5000),
            loan("Multiply", "DemoMultiplyObligation", 14000, 10000),
        ],
    };
    state
        .sources
        .insert("solana/DemoMainWallet/Kamino".into(), protocol);
    let base = state.sources.clone();
    for i in 0..90 {
        state.sources = base.clone();
        for source in state.sources.values_mut() {
            for (position_index, p) in source.positions.iter_mut().enumerate() {
                if p.accepted() {
                    let phase = (i * 3 + position_index as i64 * 17) % 80;
                    let factor = Decimal::new(800 + (40 - (phase - 40).abs()) * 10, 3);
                    p.net_usd = p.net_usd.map(|v| v * factor);
                }
            }
        }
        state.sample();
        let sample = std::sync::Arc::make_mut(state.history.back_mut().unwrap());
        sample.at = now - SignedDuration::from_secs((90 - i) * 8);
    }
    state.sources = base;
    state.sample();
    state
}

fn asset(name: &str, mint: &str, amount: Decimal, value: Decimal) -> Position {
    Position {
        id: mint.into(),
        name: name.into(),
        mint: Some(mint.into()),
        amount: Some(amount),
        accounts: vec!["DemoMainWallet".into()],
        components: vec![],
        reserved_amount: None,
        valuation_error: None,
        assets_usd: Some(value),
        debt_usd: Some(Decimal::ZERO),
        net_usd: Some(value),
        price_usd: Some(value / amount),
        price_slot: Some(300_000_018),
        price_source: Some("DEMO".into()),
        details: format!("Mint {mint} · DEMO value"),
        ignored: false,
        trust: Some(if mint == SOL_MINT {
            TokenTrust::Native
        } else {
            TokenTrust::Verified
        }),
        ltv: None,
        liquidation_ltv: None,
    }
}

fn loan(name: &str, id: &str, assets: u64, debt: u64) -> Position {
    Position {
        id: id.into(),
        name: name.into(),
        mint: None,
        amount: None,
        accounts: vec![id.into()],
        components: vec![],
        reserved_amount: None,
        valuation_error: None,
        assets_usd: Some(assets.into()),
        debt_usd: Some(debt.into()),
        net_usd: Some(Decimal::from(assets) - Decimal::from(debt)),
        price_usd: None,
        price_slot: None,
        price_source: None,
        details: format!("Obligation {id} · DEMO collateral minus debt"),
        ignored: false,
        trust: None,
        ltv: Some(Decimal::from(debt) / Decimal::from(assets)),
        liquidation_ltv: Some(Decimal::new(85, 2)),
    }
}
