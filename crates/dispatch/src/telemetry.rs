//! Logging: JSON lines to a daily rolling file per mode under `$XDG_STATE_HOME/tend/logs`, never
//! stdout (actions print their outcome there, and `--flow` owns the terminal).
//!
//! Every run of an action happens inside a `run` span carrying a `trace_id`. The ID comes from
//! the task's `tend_trace` UDA when forgelink set one (the keypress that promoted it), otherwise
//! it's new, and it's passed to the action as `TEND_TRACE_ID`.

use std::path::PathBuf;

use color_eyre::eyre::{Context as _, Result};
use tracing_appender::{
    non_blocking::WorkerGuard,
    rolling::{RollingFileAppender, Rotation},
};
use tracing_subscriber::{EnvFilter, Layer, prelude::*};

pub fn new_trace_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..16].to_string()
}

pub fn state_dir() -> PathBuf {
    dirs::state_dir().unwrap_or_else(|| PathBuf::from("/tmp")).join("tend")
}

pub struct Telemetry {
    pub _guard: WorkerGuard,
    pub flow: flowmap::Flow,
}

/// `mode` names the log file (`tend-dispatch.<date>.jsonl`, `tend-act.<date>.jsonl`), so the
/// service and a one-off action never interleave lines. Filter from `TEND_LOG`, default
/// `info,tend=debug`.
pub fn init(mode: &str) -> Result<Telemetry> {
    let dir = state_dir().join("logs");
    std::fs::create_dir_all(&dir).wrap_err_with(|| format!("creating log dir {}", dir.display()))?;
    let appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix(format!("tend-{mode}"))
        .filename_suffix("jsonl")
        .max_log_files(30)
        .build(&dir)
        .wrap_err("building rolling file appender")?;
    let (writer, guard) = tracing_appender::non_blocking(appender);
    let directives =
        || EnvFilter::try_from_env("TEND_LOG").unwrap_or_else(|_| EnvFilter::new("info,tend=debug"));
    let (flow_layer, flow) = flowmap::layer(&topology());
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .json()
                .with_current_span(true)
                .with_span_list(true)
                .with_writer(writer)
                .with_filter(directives()),
        )
        .with(flow_layer.with_filter(directives()))
        .with(tracing_error::ErrorLayer::default())
        .init();
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!(panic = %info, "panic");
        prev(info);
    }));
    tracing::info!(mode, log_dir = %dir.display(), version = env!("CARGO_PKG_VERSION"), "telemetry initialised");
    Ok(Telemetry { _guard: guard, flow })
}

/// tend's components, left to right in the direction data flows: Taskwarrior changes wake the
/// watcher, the dispatcher decides what to run, runs start the apps' actions (and the built-in
/// paper, book and audiobook actions call their APIs), and results go back to Taskwarrior. Spans with a
/// `peer` field (taskwarrior, each app, arxiv, crossref, unpaywall, openlibrary, audnexus, the registry
/// and theme files) land in Systems.
pub fn topology() -> flowmap::Topology {
    flowmap::Topology::new("tend")
        .column("Start")
        .node("main", "main", &["tend"])
        .node("watch", "watcher", &["tend::watch"])
        .node("registry", "registry", &["tend::registry"])
        .node("palette", "theme", &["palette"])
        .column("Decide")
        .node("dispatch", "dispatcher", &["tend::dispatch", "tend::schedule"])
        .column("Run")
        .node("run", "action runs", &["tend::run"])
        .node("paper", "papers", &["tend::act::paper"])
        .node("book", "books", &["tend::act::book"])
        .node("audiobook", "audiobooks", &["tend::act::audiobook"])
        .column("Store")
        .node("taskw", "task CLI", &["tend::taskw"])
        .node("http", "HTTP", &["tend::act::http"])
        .externals("Systems")
}
