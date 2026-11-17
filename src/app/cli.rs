//! Command-line modes and application startup.
use super::{SessionOptions, run};
use crate::{
    activity::ActivityClient,
    config::{ChartConfig, Config, TokenFilter},
    demo,
    snapshots::{SavedSnapshot, SnapshotStore},
    tracker::{self, Engine},
    ui::{self, View},
};
use anyhow::{Result, ensure};
use clap::Parser;
use std::{
    io::{IsTerminal, Write},
    path::PathBuf,
};

#[derive(Parser)]
#[command(
    version,
    about = "Read-only multichain portfolio tracker with independent chain refresh schedules."
)]
struct Args {
    #[arg(short, long, default_value = "portfolio.toml")]
    config: PathBuf,
    /// Validate wallet assignments and settings offline; emit a JSON summary.
    #[arg(long, conflicts_with_all = ["snapshot", "historical", "demo", "once", "record", "preview"])]
    check_config: bool,
    /// Fetch once and save one durable observation; no TUI is required.
    #[arg(long, conflicts_with_all = ["once", "record", "historical", "demo", "preview"])]
    snapshot: bool,
    /// Optional label on an explicitly saved snapshot.
    #[arg(long, requires = "snapshot")]
    label: Option<String>,
    /// Open saved historical net worth offline, without loading RPC configuration.
    #[arg(long, conflicts_with_all = ["once", "record", "demo", "preview"])]
    historical: bool,
    /// Snapshot directory; defaults to snapshots/ beside the configuration file.
    #[arg(long)]
    snapshots_dir: Option<PathBuf>,
    /// Offline sample portfolio; never connects to a network.
    #[arg(long)]
    demo: bool,
    /// Read once, emit a JSON snapshot, and exit (including source errors).
    #[arg(long)]
    once: bool,
    /// Append snapshots to this JSONL file after each chain refresh.
    #[arg(long, conflicts_with_all = ["once", "demo"])]
    record: Option<PathBuf>,
    /// Render one offline TUI frame as plain text (for previews / small terminals).
    #[arg(long, requires = "demo", conflicts_with = "once")]
    preview: bool,
}

pub async fn start() -> Result<()> {
    let args = Args::parse();
    if args.check_config {
        let config = Config::load(&args.config)?;
        let chains = config
            .chains
            .iter()
            .map(|(chain, settings)| {
                (
                    chain.as_str(),
                    serde_json::json!({"wallets":settings.wallets().len()}),
                )
            })
            .collect::<std::collections::BTreeMap<_, _>>();
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({"valid":true,"chains":chains}))?
        );
        return Ok(());
    }
    let snapshot_directory = args.snapshots_dir.clone().unwrap_or_else(|| {
        args.config
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .join("snapshots")
    });
    let store = SnapshotStore::new(snapshot_directory);
    let config = if args.demo || args.historical {
        None
    } else {
        Some(Config::load(&args.config)?)
    };
    if args.snapshot {
        let state = tracker::snapshot(config.as_ref().unwrap()).await?;
        let saved = SavedSnapshot::capture(&state, args.label, jiff::Timestamp::now())?;
        let partial = saved.point.partial;
        let path = store.save(saved)?;
        println!(
            "{}",
            serde_json::to_string(&serde_json::json!({
                "saved": path, "partial": partial, "net_worth_usd": state.total()
            }))?
        );
        if partial {
            std::process::exit(2);
        }
        return Ok(());
    }
    if args.once {
        let state = if args.demo {
            demo::portfolio()
        } else {
            tracker::snapshot(config.as_ref().unwrap()).await?
        };
        println!("{}", serde_json::to_string_pretty(&state.output())?);
        if state.incomplete() {
            std::process::exit(2);
        }
        return Ok(());
    }
    if args.preview {
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 42))?;
        terminal.draw(|frame| {
            ui::draw(
                frame,
                &demo::portfolio(),
                &mut View::default(),
                &TokenFilter::default(),
                &ChartConfig::default(),
                true,
            )
        })?;
        for row in terminal.backend().buffer().content.chunks(140) {
            println!(
                "{}",
                row.iter().map(|cell| cell.symbol()).collect::<String>()
            );
        }
        return Ok(());
    }
    ensure!(
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
        "TUI requires a terminal; use --once for JSON or --demo --preview for a text preview"
    );
    let runtimes = config
        .as_ref()
        .map(tracker::adapters)
        .transpose()?
        .unwrap_or_default();
    let activity = config
        .as_ref()
        .map(|config| {
            ActivityClient::new(
                config,
                &runtimes,
                args.config
                    .parent()
                    .unwrap_or_else(|| std::path::Path::new("."))
                    .join("activity-cache.json"),
            )
        })
        .transpose()?;
    let engine = config
        .as_ref()
        .map(|_| Engine::start(runtimes, args.record))
        .transpose()?;
    let filter = config
        .as_ref()
        .map(|c| c.tokens.clone())
        .unwrap_or_default();
    let mut terminal = ratatui::init();
    let chart = config.as_ref().map(|c| c.chart.clone()).unwrap_or_default();
    let result = run(
        &mut terminal,
        engine.as_ref(),
        filter,
        chart,
        &store,
        SessionOptions {
            demo: args.demo,
            historical_only: args.historical,
            activity,
        },
    )
    .await;
    ratatui::restore();
    std::io::stdout().flush().ok();
    result
}
