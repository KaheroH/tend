//! tend: runs each task type's action when its task is promoted or its scheduled time comes, and
//! holds the built-in actions for papers, books, audiobooks and games.

mod act;
mod config;
mod dispatch;
mod run;
mod schedule;
mod taskw;
mod telemetry;
mod watch;

use std::{
    sync::{Arc, atomic::AtomicBool, mpsc},
    time::Duration,
};

use color_eyre::eyre::{Result, bail};
use tend::Registry;

const USAGE: &str = "usage:
  tend dispatch [--once] [--flow]   run actions as tasks become due; --once sweeps once, waits
                                    for those runs and exits; --flow shows the data flow view
  tend schedule <type> [--at WHEN]  what a timer runs: add a task for <type>'s next run
                                    (WHEN in Taskwarrior syntax, default now)
  tend registry                     the apps and task types the registry declares
  tend act paper|book|audiobook|game
                                    the built-in actions (task JSON on stdin, outcome on stdout)
  tend act game lookup              a game's details only: no library check";

enum Cmd {
    Dispatch { once: bool, flow: bool },
    Schedule { ty: String, at: String },
    Registry,
    Act(String),
}

fn parse_cli() -> std::result::Result<Cmd, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |f: &str| args.iter().any(|a| a == f);
    Ok(match args.first().map(String::as_str) {
        Some("dispatch") => {
            if let Some(bad) = args[1..].iter().find(|a| !["--once", "--flow"].contains(&a.as_str())) {
                return Err(format!("unknown argument {bad:?}\n{USAGE}"));
            }
            Cmd::Dispatch { once: flag("--once"), flow: flag("--flow") }
        }
        Some("schedule") => {
            let ty = args.get(1).filter(|a| !a.starts_with("--")).ok_or(format!("schedule needs a type\n{USAGE}"))?.clone();
            let at = match args.iter().position(|a| a == "--at") {
                Some(i) => args.get(i + 1).ok_or("--at needs a value")?.clone(),
                None => "now".into(),
            };
            Cmd::Schedule { ty, at }
        }
        Some("registry") => Cmd::Registry,
        Some("act") => match args.get(1).map(String::as_str) {
            Some(k @ ("paper" | "book" | "audiobook")) => Cmd::Act(k.into()),
            Some("game") => match args.get(2).map(String::as_str) {
                None => Cmd::Act("game".into()),
                Some("lookup") => Cmd::Act("game-lookup".into()),
                Some(other) => return Err(format!("act game takes only `lookup`, not {other:?}\n{USAGE}")),
            },
            _ => return Err(format!("act needs paper, book, audiobook or game\n{USAGE}")),
        },
        _ => return Err(USAGE.into()),
    })
}

fn main() -> Result<()> {
    let cmd = match parse_cli() {
        Ok(c) => c,
        Err(msg) => {
            eprintln!("{msg}");
            std::process::exit(2);
        }
    };
    color_eyre::install()?;
    let mode = match cmd {
        Cmd::Dispatch { .. } => "dispatch",
        Cmd::Act(_) => "act",
        _ => "cli",
    };
    let tel = telemetry::init(mode)?;
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    if provider.install_default().is_err() {
        tracing::warn!("a rustls crypto provider was already installed");
    }
    let res = match cmd {
        Cmd::Dispatch { once, flow } => dispatch_cmd(once, flow.then(|| tel.flow.clone())),
        Cmd::Schedule { ty, at } => {
            let registry = Registry::load()?;
            let trace_id = tend::protocol::trace_from_env().unwrap_or_else(telemetry::new_trace_id);
            let out = schedule::schedule(&registry, &taskw::Task::default(), &ty, &at, &trace_id)?;
            println!("{out}");
            Ok(())
        }
        Cmd::Registry => {
            print_registry(&Registry::load()?);
            Ok(())
        }
        Cmd::Act(kind) => act_cmd(&kind),
    };
    if let Err(e) = &res {
        tracing::error!(error = ?e, mode, "exited with error");
    } else {
        tracing::info!(mode, "exited");
    }
    res
}

/// A built-in action: same protocol as any app's, so the dispatcher can't tell them apart.
fn act_cmd(kind: &str) -> Result<()> {
    let trace_id = tend::protocol::trace_from_env();
    let adopted = trace_id.is_some();
    let trace_id = trace_id.unwrap_or_else(telemetry::new_trace_id);
    let span = tracing::info_span!("act", kind, trace_id = %trace_id);
    let _g = span.enter();
    tracing::info!(adopted, "action started: trace from TEND_TRACE_ID when the dispatcher passed one");
    let task = tend::protocol::read_task()?;
    let cfg = config::Config::load()?;
    let outcome = match kind {
        "paper" => act::paper::run(&task, &cfg),
        "game" => act::game::run(&task, cfg.igdb_file.as_deref(), false),
        "game-lookup" => act::game::run(&task, cfg.igdb_file.as_deref(), true),
        "audiobook" => act::audiobook::run(&task, &cfg.audible_region),
        _ => act::book::run(&task),
    };
    tracing::info!(state = %outcome.state, summary = %outcome.summary, fields = outcome.fields.len(), "outcome");
    outcome.emit();
    Ok(())
}

fn dispatch_cmd(once: bool, flow: Option<flowmap::Flow>) -> Result<()> {
    let registry = Registry::load()?;
    let cfg = config::Config::load()?;
    let task = taskw::Task::default();
    let (tx, rx) = mpsc::channel();
    // Kept alive for the life of the loop; dropping it stops the wake-ups.
    let _watcher = if once {
        None
    } else {
        match task.data_location().and_then(|dir| watch::start(&dir, tx.clone())) {
            Ok(w) => Some(w),
            Err(e) => {
                tracing::warn!(error = %e, "no watcher: sweeping on the 30 s tick only");
                None
            }
        }
    };
    let mut d = dispatch::Dispatcher::new(registry, cfg, task, tx);
    let quit = Arc::new(AtomicBool::new(false));
    let Some(flow) = flow else {
        return d.run_loop(rx, once, &quit);
    };

    // --flow: the loop on a thread, the view on this one. q (or Esc at the top) quits both.
    let q = quit.clone();
    let worker = std::thread::spawn(move || d.run_loop(rx, once, &q));
    let _theme = palette::watch().ok();
    let mut view = flowmap::FlowView::new(flow);
    let mut terminal = ratatui::init();
    let res: Result<()> = (|| {
        loop {
            terminal.draw(|f| view.render(f, f.area()))?;
            if worker.is_finished() {
                break;
            }
            if crossterm::event::poll(Duration::from_millis(250))?
                && let crossterm::event::Event::Key(k) = crossterm::event::read()?
                && k.kind == crossterm::event::KeyEventKind::Press
                && !view.handle_key(k)
                && matches!(k.code, crossterm::event::KeyCode::Char('q') | crossterm::event::KeyCode::Esc)
            {
                break;
            }
        }
        Ok(())
    })();
    ratatui::restore();
    quit.store(true, std::sync::atomic::Ordering::Relaxed);
    res?;
    match worker.join() {
        Ok(r) => r,
        Err(_) => bail!("dispatcher thread panicked"),
    }
}

fn print_registry(r: &Registry) {
    for (name, app) in &r.apps {
        println!("{name}  {}  host={}  launch={:?}", app.description, app.host.as_deref().unwrap_or("any"), app.launch);
        for u in &app.units {
            println!("    unit   {u}");
        }
        for (tn, t) in r.types_of(name) {
            let area = t.area.as_deref().map(|a| format!(" area={a}")).unwrap_or_default();
            let timer = t.timer.as_deref().map(|a| format!(" timer={a}")).unwrap_or_default();
            let split = t.split.map(|s| format!(" split={}", s.as_str())).unwrap_or_default();
            let local = if t.local { " (types.toml)" } else { "" };
            println!("    type   {tn:<20} on={:?}{area}{split}{timer}  {}{local}", t.on, t.description);
        }
    }
}
