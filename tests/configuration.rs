use crypto_portfolio_tui::{
    config::{ChainSettings, Config},
    tracker,
};
use rust_decimal::Decimal;

const EVM: &str = "0x00000000000000000000000000000000000000aa";
const SOL: &str = "11111111111111111111111111111111";
fn wallet(chains: &str) -> String {
    format!("[[wallets]]\nlabel='Main'\naddress='{EVM}'\nchains=[{chains}]\n")
}

#[test]
fn one_address_selects_explicit_chains_with_their_own_defaults() {
    let config: Config = toml::from_str(&wallet("'ethereum','base','arbitrum','avalanche','bsc','monad','robinhood','hyperliquid','lighter'")).unwrap();
    config.validate().unwrap();
    assert_eq!(config.chains.len(), 9);
    assert!(!config.chains.contains_key("solana"));
    for chain in config.chains.values() {
        assert_eq!(chain.wallets().len(), 1);
        assert_eq!(chain.wallets()[0].address, EVM);
        assert_eq!(chain.wallets()[0].label, "Main");
    }
    let runtimes = tracker::adapters(&config).unwrap();
    assert_eq!(
        runtimes
            .iter()
            .find(|r| r.id == "ethereum")
            .unwrap()
            .refresh_every,
        5
    );
    assert_eq!(
        runtimes
            .iter()
            .find(|r| r.id == "base")
            .unwrap()
            .refresh_every,
        25
    );
    assert_eq!(
        runtimes
            .iter()
            .find(|r| r.id == "lighter")
            .unwrap()
            .refresh_every,
        30
    );
    let ChainSettings::Ethereum(ethereum) = &config.chains["ethereum"] else {
        panic!()
    };
    assert_eq!(ethereum.rpc_url, "https://ethereum-rpc.publicnode.com");
    assert_eq!(
        ethereum.protocols.routescan_api_url,
        "https://api.routescan.io/v2/network/mainnet/evm/1/etherscan/api"
    );
    assert_eq!(
        ethereum.protocols.uniswap_v4_indexer_url.as_deref(),
        Some("https://api.routescan.io/v2/network/mainnet/evm/1")
    );
}

#[test]
fn native_address_families_use_separate_wallets_and_default_endpoints() {
    let thru = crypto_portfolio_tui::chains::thru::addresses::encode(&[7; 32]);
    let text = format!(
        "[[wallets]]\nlabel='Solana'\naddress='{SOL}'\nchains=['solana']\n[[wallets]]\nlabel='Thru'\naddress='{thru}'\nchains=['thru']"
    );
    let config: Config = toml::from_str(&text).unwrap();
    config.validate().unwrap();
    assert_eq!(config.chains.len(), 2);
    let solana = config.chains["solana"].as_solana().unwrap();
    assert_eq!(solana.rpc_url, "https://api.mainnet-beta.solana.com");
    assert_eq!(solana.refresh_every_slots, 100);
    assert_eq!(config.chains["thru"].wallets()[0].address, thru);
    let wrong: Config = toml::from_str(&wallet("'solana'")).unwrap();
    assert!(wrong.validate().is_err());
}

#[test]
fn chain_overrides_and_shared_display_settings_apply_to_all_assigned_wallets() {
    let text = format!(
        "{}\n[chains.base]\nrpc_url='https://example.com/base'\nrefresh_every_blocks=40\n[chains.base.protocols]\nuniswap_v4=false\n[tokens]\nmin_display_usd='2.50'\n[chart]\nothers_below_percent='0.5'",
        wallet("'base','ethereum'")
    );
    let config: Config = toml::from_str(&text).unwrap();
    config.validate().unwrap();
    let ChainSettings::Base(base) = &config.chains["base"] else {
        panic!()
    };
    assert_eq!(base.rpc_url, "https://example.com/base");
    assert_eq!(base.refresh_every_blocks, 40);
    assert!(!base.protocols.uniswap_v4);
    assert!(base.protocols.aave);
    assert_eq!(config.tokens.min_display_usd, Decimal::new(250, 2));
    assert_eq!(config.chart.others_below_percent, Decimal::new(5, 1));
}

#[test]
fn wallet_first_duplicates_are_rejected_case_insensitively() {
    let first = wallet("'base'");
    let second = first.replace(
        "00000000000000000000000000000000000000aa",
        "00000000000000000000000000000000000000AA",
    );
    let config: Config = toml::from_str(&(first + &second)).unwrap();
    assert!(
        config
            .validate()
            .unwrap_err()
            .to_string()
            .contains("Duplicate")
    );
}

#[test]
fn per_chain_wallet_fields_are_rejected_even_with_valid_top_level_wallets() {
    for nested in [
        "wallets=[]",
        "wallets=[{label='Old',address='0x00000000000000000000000000000000000000bb'}]",
    ] {
        let text = wallet("'base'") + "\n[chains.base]\n" + nested;
        let error = toml::from_str::<Config>(&text).unwrap_err();
        assert!(
            error.to_string().contains("Use top-level [[wallets]]"),
            "{error}"
        );
    }
    assert!(toml::from_str::<Config>("[chains.base]\nwallets=[]").is_err());
    let unused = wallet("'ethereum'") + "\n[chains.base]\nrefresh_every_blocks=50";
    let error = toml::from_str::<Config>(&unused).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("chains.base has no wallet assignment")
    );
}

#[test]
fn unknown_fields_empty_assignments_duplicate_chains_and_invalid_settings_are_errors() {
    for (text, expected) in [
        (wallet(""), "at least one chain"),
        (wallet("'base','base'"), "Duplicate chain base"),
        (wallet("'unknown'"), "Unsupported chain unknown"),
        (wallet("'base'") + "typo=true", "unknown field"),
        (
            wallet("'base'") + "\n[chains.base]\nrefresh_every_slots=100",
            "chains.base",
        ),
        (String::from("walets=[]"), "unknown field"),
    ] {
        let error = toml::from_str::<Config>(&text).unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
    }
    for text in [
        "wallets=[]",
        "[[wallets]]\nlabel=''\naddress='0x00000000000000000000000000000000000000aa'\nchains=['base']",
    ] {
        let config: Config = toml::from_str(text).unwrap();
        assert!(config.validate().is_err());
    }
}

#[test]
fn minimal_and_advanced_examples_parse_and_validate_after_replacing_the_placeholder() {
    for example in [
        include_str!("../portfolio.example.toml"),
        include_str!("../docs/user/config-reference.toml"),
    ] {
        let config: Config =
            toml::from_str(&example.replace("REPLACE_WITH_YOUR_PUBLIC_WALLET_ADDRESS", SOL))
                .unwrap();
        config.validate().unwrap();
        assert_eq!(config.chains.len(), 1);
        assert_eq!(config.chains["solana"].wallets().len(), 1);
    }
}

#[test]
fn v4_hints_validate_ids_and_owner_identity_on_every_evm_network() {
    for chain in [
        "ethereum",
        "base",
        "arbitrum",
        "avalanche",
        "bsc",
        "monad",
        "robinhood",
    ] {
        let text = format!(
            "{}\n[chains.{chain}.protocols.uniswap_v4_nft_ids]\n'{EVM}'=['9','0xa']",
            wallet(&format!("'{chain}'"))
        );
        let config: Config = toml::from_str(&text).unwrap();
        config.validate().unwrap();
        // Alias IDs (decimal/hex) and case aliases for an owner are duplicates.
        for invalid in [
            text.replace("'0xa'", "'0x9'"),
            text.replace("'0xa'", "'0'"),
            text.replace("'0xa'", "'-1'"),
            text.replace("'0xa'", "'not-an-id'"),
            text.replace(&format!("\n'{EVM}'="), "\n'invalid'="),
        ] {
            let config: Config = toml::from_str(&invalid).unwrap();
            assert!(config.validate().is_err(), "{chain}");
        }
        let config: Config = toml::from_str(&format!(
            "{text}\n'0x{}'=['12']",
            EVM[2..].to_ascii_uppercase()
        ))
        .unwrap();
        assert!(config.validate().is_err());
        let text = format!(
            "{}\n[chains.{chain}.protocols]\nmax_positions_per_wallet=1\n[chains.{chain}.protocols.uniswap_v4_nft_ids]\n'{EVM}'=['9','10']",
            wallet(&format!("'{chain}'"))
        );
        let config: Config = toml::from_str(&text).unwrap();
        assert!(config.validate().is_err());
    }
}
#[test]
fn collection_settings_are_optional_global_and_reject_unknown_fields() {
    let wallet = "[[wallets]]\nlabel='fixture'\naddress='11111111111111111111111111111111'\nchains=['solana']\n";
    let default: crypto_portfolio_tui::config::Config = toml::from_str(wallet).unwrap();
    assert_eq!(default.collection.request_timeout_seconds, 30);
    let configured: crypto_portfolio_tui::config::Config = toml::from_str(&format!(
        "{wallet}\n[collection]\nrequest_timeout_seconds=45\nmaximum_retries=20\n"
    ))
    .unwrap();
    configured.validate().unwrap();
    assert_eq!(configured.collection.request_timeout_seconds, 45);
    assert_eq!(configured.collection.maximum_retries, 20);
    assert!(
        toml::from_str::<crypto_portfolio_tui::config::Config>(&format!(
            "{wallet}\n[collection]\nunknown_limit=1\n"
        ))
        .is_err()
    );
}
