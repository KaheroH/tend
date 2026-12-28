//! jot: a phone inbox. Type a note with the on-screen keyboard, tap Save, and it lands in this
//! phone's own taskchampion replica as a `tend_stage:inbox` task. Sync pushes it to htpc whenever
//! Tailscale is up; forgelink's Inbox is where it gets triaged.
//!
//! Everything is reachable by tapping (crossterm mouse events, which Termux sends for touches),
//! so no Esc, Ctrl or arrow keys are needed; those work too when a keyboard is attached.

mod lists;
mod store;
mod ui;

use std::path::PathBuf;

use color_eyre::eyre::{Context as _, Result};
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::{EnvFilter, Layer, prelude::*};

fn log_dir() -> PathBuf {
    dirs::state_dir().unwrap_or_else(|| PathBuf::from("/tmp")).join("tend").join("logs")
}

/// jot's components, in the direction data flows: the UI saves notes into the replica, the lists
/// plan each action's writes (with the registry's types) before the replica applies them, and
/// the sync worker sends the replica's changes to the sync server. Peers (the replica, the sync
/// server, the config, registry and theme files) land in Systems.
fn topology() -> flowmap::Topology {
    flowmap::Topology::new("jot")
        .column("Input")
        .node("ui", "UI", &["jot::ui", "jot"])
        .node("palette", "theme", &["palette"])
        .column("Lists")
        .node("lists", "lists", &["jot::lists"])
        .node("registry", "registry", &["tend"])
        .column("Store")
        .node("store", "replica", &["jot::store"])
        .node("taskchampion", "taskchampion", &["taskchampion"])
        .externals("Systems")
}

fn main() -> Result<()> {
    if std::env::args().nth(1).is_some_and(|a| a == "-h" || a == "--help") {
        println!("usage: jot   (config: {})", store::Config::path().display());
        return Ok(());
    }
    color_eyre::install()?;
    let dir = log_dir();
    std::fs::create_dir_all(&dir).wrap_err_with(|| format!("creating {}", dir.display()))?;
    let appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("jot")
        .filename_suffix("jsonl")
        .max_log_files(14)
        .build(&dir)
        .wrap_err("building the log appender")?;
    let (writer, _guard) = tracing_appender::non_blocking(appender);
    let directives = || EnvFilter::try_from_env("JOT_LOG").unwrap_or_else(|_| EnvFilter::new("info,jot=debug"));
    let (flow_layer, flow) = flowmap::layer(&topology());
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().json().with_current_span(true).with_span_list(true).with_writer(writer).with_filter(directives()))
        .with(flow_layer.with_filter(directives()))
        .with(tracing_error::ErrorLayer::default())
        .init();
    tracing::info!(log_dir = %dir.display(), version = env!("CARGO_PKG_VERSION"), "jot started");
    let _theme = palette::watch().ok();
    let cfg = store::Config::load()?;
    let res = ui::run(cfg, flow);
    if let Err(e) = &res {
        tracing::error!(error = ?e, "jot exited with error");
    }
    res
}
