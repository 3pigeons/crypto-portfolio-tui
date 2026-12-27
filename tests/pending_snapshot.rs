//! A chain is ready once committed balances cover every configured wallet.
use crypto_portfolio_tui::{demo, model::Portfolio};

#[test]
fn an_unread_wallet_waits_but_an_empty_wallet_with_a_validated_read_is_ready() {
    let mut portfolio = Portfolio::default();
    portfolio.chains.insert("solana".into(), Default::default());
    portfolio
        .collection
        .wallets
        .insert("solana".into(), vec!["first".into(), "second".into()]);
    let mut empty = demo::portfolio().sources["solana/DemoMainWallet/Wallet"].clone();
    empty.positions.clear();
    empty.wallet = "first".into();
    assert!(portfolio.apply_scoped_batch(
        "solana",
        Some("first"),
        vec![("solana/first/Wallet".into(), Ok(empty.clone()))],
    ));
    assert_eq!(
        portfolio.chains_without_balances(),
        ["solana".to_owned()].into()
    );

    assert!(!portfolio.apply_scoped_batch(
        "solana",
        Some("second"),
        vec![(
            "solana/second/refresh".into(),
            Err(anyhow::anyhow!("RPC failed"))
        )],
    ));
    assert_eq!(
        portfolio.chains_without_balances(),
        ["solana".to_owned()].into()
    );

    empty.wallet = "second".into();
    assert!(portfolio.apply_scoped_batch(
        "solana",
        Some("second"),
        vec![("solana/second/Wallet".into(), Ok(empty))],
    ));
    assert!(portfolio.chains_without_balances().is_empty());
    assert_eq!(portfolio.total(), 0.into());
}
