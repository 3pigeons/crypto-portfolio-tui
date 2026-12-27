//! Presentation-only grouping of diagnostics. Original reports stay available
//! in status details; this projection never changes coverage or portfolio data.
use crate::model::Portfolio;
use ratatui::prelude::*;
use std::collections::{BTreeMap, BTreeSet};

mod coverage;

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd)]
enum Cause {
    Waiting,
    StakingDiscovery,
    ReceiptDiscovery,
    CurveDiscovery,
    PendleDiscovery,
    ConvexDiscovery,
    Prices,
    Error(String),
    Notice(String),
}
impl Cause {
    fn notice(message: &str) -> Self {
        if message.starts_with("Wallet staking discovery incomplete") {
            Self::StakingDiscovery
        } else if message.starts_with("Wallet receipt discovery incomplete") {
            Self::ReceiptDiscovery
        } else if message.starts_with("Curve discovery incomplete") {
            Self::CurveDiscovery
        } else if message.starts_with("Pendle discovery incomplete") {
            Self::PendleDiscovery
        } else if message.starts_with("Convex discovery incomplete") {
            Self::ConvexDiscovery
        } else if message.starts_with("EVM pricing unavailable") {
            Self::Prices
        } else {
            Self::Notice(message.into())
        }
    }
    fn priority(&self) -> u8 {
        match self {
            Self::Error(_) => 0,
            Self::Waiting => 2,
            _ => 1,
        }
    }
    fn title(&self) -> &'static str {
        match self {
            Self::Waiting => "Waiting for first refresh",
            Self::StakingDiscovery => "Staking history unavailable",
            Self::ReceiptDiscovery => "Wallet token discovery incomplete",
            Self::CurveDiscovery => "Curve discovery incomplete",
            Self::PendleDiscovery => "Pendle discovery incomplete",
            Self::ConvexDiscovery => "Convex discovery incomplete",
            Self::Prices => "Prices unavailable",
            Self::Error(_) => "Refresh unavailable",
            Self::Notice(_) => "Source notice",
        }
    }
    fn summary(&self) -> &'static str {
        match self {
            Self::Waiting => "waiting for data",
            Self::StakingDiscovery
            | Self::ReceiptDiscovery
            | Self::CurveDiscovery
            | Self::PendleDiscovery
            | Self::ConvexDiscovery => "discovery incomplete",
            Self::Prices => "prices unavailable",
            _ => "needs attention",
        }
    }
    fn explanation(&self) -> Option<&'static str> {
        match self {
            Self::StakingDiscovery => Some("Some positions or rewards may be missing."),
            Self::ReceiptDiscovery => Some("Some wallet token identities may be missing."),
            Self::CurveDiscovery | Self::PendleDiscovery | Self::ConvexDiscovery => {
                Some("Position discovery is incomplete; see the fallback used below.")
            }
            Self::Prices => Some("Affected holdings remain unpriced."),
            _ => None,
        }
    }
}

struct IssueGroup {
    chain: Option<String>,
    wallet: Option<String>,
    label: String,
    cause: Cause,
    count: usize,
    reports: BTreeSet<String>,
    retained: bool,
}
pub(super) struct Issues {
    groups: Vec<IssueGroup>,
    coverage_notes: BTreeMap<String, BTreeSet<String>>,
}
impl Issues {
    pub fn collect(portfolio: &Portfolio) -> Self {
        let mut groups = BTreeMap::new();
        let mut coverage_notes: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let failed: BTreeSet<_> = portfolio
            .errors
            .keys()
            .filter_map(|key| {
                let (chain, detail) = key.split_once('/')?;
                (detail != "initial").then_some(chain)
            })
            .collect();
        for (key, message) in &portfolio.errors {
            let prefix = key.split('/').next().unwrap_or(key);
            let chain = portfolio
                .chains
                .contains_key(prefix)
                .then(|| prefix.to_owned())
                .or_else(|| {
                    portfolio
                        .sources
                        .values()
                        .find(|s| s.chain == prefix)
                        .map(|s| s.chain.clone())
                });
            let waiting = chain
                .as_ref()
                .is_some_and(|c| key == &format!("{c}/initial"));
            if waiting && failed.contains(prefix) {
                continue;
            }
            let source = portfolio.sources.values().find(|s| {
                chain.as_deref() == Some(&s.chain)
                    && (key == &format!("{}/{}", s.chain, s.wallet)
                        || key.starts_with(&format!("{}/{}/", s.chain, s.wallet)))
            });
            let wallet = source.map(|s| s.wallet.clone());
            let label = source.map_or_else(
                || chain.as_ref().map_or("Application", |_| "Chain").into(),
                |s| s.label.clone(),
            );
            let cause = if waiting {
                Cause::Waiting
            } else {
                Cause::Error(message.clone())
            };
            let retained = !waiting
                && chain
                    .as_ref()
                    .is_some_and(|c| portfolio.sources.values().any(|s| &s.chain == c));
            Self::insert(
                &mut groups,
                chain,
                wallet,
                label,
                cause,
                format!("{key}: {message}"),
                retained,
            );
        }
        for source in portfolio.sources.values() {
            for notice in &source.notices {
                // Known support limits stay in on-demand coverage details.
                // Original notices still mark model/JSON/history as partial.
                if let Some(note) = coverage::note(source, notice) {
                    coverage_notes
                        .entry(source.chain.clone())
                        .or_default()
                        .insert(note);
                    continue;
                }
                let cause = Cause::notice(notice);
                // Some protocol notices are attached to every wallet source.
                // An explicit owner in the report is the affected wallet.
                let owner = match cause {
                    Cause::StakingDiscovery
                    | Cause::ReceiptDiscovery
                    | Cause::CurveDiscovery
                    | Cause::PendleDiscovery => notice
                        .split_once(" for ")
                        .and_then(|(_, rest)| rest.split_once(':'))
                        .map(|(owner, _)| owner),
                    _ => None,
                };
                let reported = owner.and_then(|owner| {
                    portfolio
                        .sources
                        .values()
                        .find(|s| s.chain == source.chain && s.wallet == owner)
                });
                let (wallet, label) = if let Some(owner) = owner {
                    (
                        Some(owner.to_owned()),
                        reported.map_or_else(|| owner.to_owned(), |s| s.label.clone()),
                    )
                } else if matches!(cause, Cause::ConvexDiscovery | Cause::Prices) {
                    (None, "Chain".into())
                } else {
                    (Some(source.wallet.clone()), source.label.clone())
                };
                Self::insert(
                    &mut groups,
                    Some(source.chain.clone()),
                    wallet,
                    label,
                    cause,
                    format!("{}: {notice}", source.source),
                    false,
                );
            }
        }
        let mut groups: Vec<_> = groups.into_values().collect();
        groups.sort_by(|a, b| {
            a.cause
                .priority()
                .cmp(&b.cause.priority())
                .then_with(|| a.chain.cmp(&b.chain))
                .then_with(|| a.wallet.cmp(&b.wallet))
                .then_with(|| a.cause.cmp(&b.cause))
        });
        Self {
            groups,
            coverage_notes,
        }
    }
    pub fn coverage_details(&self, chain: &str) -> Vec<String> {
        let Some(notes) = self.coverage_notes.get(chain) else {
            return Vec::new();
        };
        let mut lines = vec![String::new(), "Coverage (partial):".into()];
        lines.extend(notes.iter().map(|note| format!("  {note}")));
        lines
    }
    fn insert(
        groups: &mut BTreeMap<(Option<String>, Option<String>, Cause), IssueGroup>,
        chain: Option<String>,
        wallet: Option<String>,
        label: String,
        cause: Cause,
        report: String,
        retained: bool,
    ) {
        let group = groups
            .entry((chain.clone(), wallet.clone(), cause.clone()))
            .or_insert_with(|| IssueGroup {
                chain,
                wallet,
                label,
                cause,
                count: 0,
                reports: BTreeSet::new(),
                retained: false,
            });
        group.count += 1;
        group.reports.insert(report);
        group.retained |= retained;
    }
    pub fn count(&self) -> usize {
        self.groups.iter().map(|g| g.count).sum()
    }
    pub fn chain_count(&self, chain: &str) -> usize {
        self.groups
            .iter()
            .filter(|g| g.chain.as_deref() == Some(chain))
            .map(|g| g.count)
            .sum()
    }
    pub fn preferred_chain(&self, portfolio: &Portfolio, selected: Option<&str>) -> Option<usize> {
        let priority = self
            .groups
            .iter()
            .filter(|g| g.chain.is_some())
            .map(|g| g.cause.priority())
            .min()?;
        let affected = |chain: &str| {
            self.groups
                .iter()
                .any(|g| g.chain.as_deref() == Some(chain) && g.cause.priority() == priority)
        };
        selected
            .filter(|c| affected(c))
            .and_then(|c| portfolio.chains.keys().position(|key| key == c))
            .or_else(|| portfolio.chains.keys().position(|c| affected(c)))
    }
    pub fn summary(&self, width: u16) -> Line<'static> {
        let count = self.count();
        let message = if count == 0 {
            "No issues".into()
        } else {
            let chains: BTreeSet<_> = self.groups.iter().map(|g| g.chain.as_deref()).collect();
            let subject = if chains.len() == 1 {
                let first = &self.groups[0];
                let summary = if self
                    .groups
                    .iter()
                    .all(|g| g.cause.summary() == first.cause.summary())
                {
                    first.cause.summary()
                } else {
                    "needs attention"
                };
                format!("{} {summary}", chain_name(first.chain.as_deref()))
            } else {
                chains
                    .into_iter()
                    .map(|chain| {
                        let n: usize = self
                            .groups
                            .iter()
                            .filter(|g| g.chain.as_deref() == chain)
                            .map(|g| g.count)
                            .sum();
                        format!("{} {n}", chain_name(chain))
                    })
                    .collect::<Vec<_>>()
                    .join(" · ")
            };
            format!(
                "! {count} {} · {subject}",
                if count == 1 { "issue" } else { "issues" }
            )
        };
        Line::from(Span::styled(
            elide(&message, width as usize),
            Style::default().fg(if count == 0 {
                Color::DarkGray
            } else {
                Color::Yellow
            }),
        ))
    }
    pub fn details(&self, chain: Option<&str>) -> Vec<String> {
        let mut lines = Vec::new();
        for group in self
            .groups
            .iter()
            .filter(|g| g.chain.is_none() || g.chain.as_deref() == chain)
        {
            lines.push(String::new());
            let scope = if group.chain.is_none() {
                "Application".into()
            } else if group.wallet.is_none() {
                chain_name(group.chain.as_deref())
            } else {
                format!("{} / {}", chain_name(group.chain.as_deref()), group.label)
            };
            let title = if group.chain.is_none() {
                "Application issue"
            } else {
                group.cause.title()
            };
            lines.push(format!(
                "{scope} · {title}{}",
                if group.count > 1 {
                    format!(" · {} related reports", group.count)
                } else {
                    String::new()
                }
            ));
            if let Some(explanation) = group.cause.explanation() {
                lines.push(explanation.into());
            }
            if group.retained {
                lines.push("Last complete snapshot remains visible.".into());
            }
            lines.push("Details:".into());
            lines.extend(group.reports.iter().map(|report| format!("  {report}")));
        }
        lines
    }
}
fn chain_name(chain: Option<&str>) -> String {
    match chain {
        None => "Application".into(),
        Some("hyperliquid") => "HyperCore".into(),
        Some("bsc") => "BSC".into(),
        Some(name) => {
            let mut chars = name.chars();
            chars
                .next()
                .map(|c| c.to_uppercase().collect::<String>() + chars.as_str())
                .unwrap_or_default()
        }
    }
}
pub(super) fn elide(text: &str, width: usize) -> String {
    if Line::raw(text).width() <= width {
        return text.into();
    }
    let mut result = String::new();
    for c in text.chars() {
        if Line::raw(format!("{result}{c}…")).width() > width {
            break;
        }
        result.push(c);
    }
    if width > 0 {
        result.push('…');
    }
    result
}
