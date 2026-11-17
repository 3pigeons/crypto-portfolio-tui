//! Explicit known support limits only. Freshness, pricing, discovery failures
//! and unfamiliar notices remain actionable diagnostics.
use crate::model::SourceSnapshot;

pub(super) fn note(source: &SourceSnapshot, notice: &str) -> Option<String> {
    match source.chain.as_str() {
        "monad" => notice
            .strip_prefix("Native MON staking coverage incomplete: ")
            .map(|note| format!("Native MON staking: {note}")),
        "thru" => notice
            .strip_prefix("Thru DeFi coverage incomplete: ")
            .map(|note| format!("Thru DeFi: {note}")),
        "solana" => {
            if notice
                == "Solana account batches may observe different slots; balances and DeFi totals are not an atomic chain snapshot"
            {
                return Some(notice.into());
            }
            let known = match source.source.as_str() {
                "Kamino" => matches!(
                    notice,
                    "Kamino leverage positions exist and are outside configured coverage"
                        | "Kamino liquidity positions exist and are outside configured coverage"
                        | "Kamino earn positions exist and are outside configured coverage"
                        | "Kamino privateCredit positions exist and are outside configured coverage"
                        | "Kamino staking positions exist and are outside configured coverage"
                ),
                "Kamino Liquidity" => {
                    matches!(
                        notice,
                        "Kamino farm principal includes active, warming-up, and pending-withdrawal shares; separate farm rewards are excluded"
                            | "Kamino separate reward-token balances/emissions are excluded"
                    ) || lp_limit(notice)
                }
                "Orca" | "Raydium CLMM" | "Meteora DLMM" | "Meteora DAMM v2" => lp_limit(notice),
                "Project0" => notice == "Project0 emission rewards are excluded",
                _ => false,
            };
            known.then(|| {
                let text = if source.source == "Kamino" {
                    notice.strip_prefix("Kamino ").unwrap_or(notice)
                } else {
                    notice
                };
                format!("{}: {text}", source.source)
            })
        }
        _ => None,
    }
}

fn lp_limit(notice: &str) -> bool {
    matches!(
        notice,
        "Orca liquidity/trading fees included; farming rewards are not yet valued"
            | "Raydium CLMM liquidity/trading fees included; farming rewards are not yet valued"
            | "Meteora DLMM farming rewards are not yet valued"
            | "Meteora DAMM v2 farming rewards are not yet valued"
            | "DLMM trading fees belong to a separate fee owner; excluded from this wallet"
            | "DAMM permanently locked principal excluded; its claimable trading fees are included"
    )
}
