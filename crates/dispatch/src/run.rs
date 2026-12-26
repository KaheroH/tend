//! Running one action: a child process with the task on stdin, the trace ID in its environment,
//! and a timeout.

use std::{
    io::{Read as _, Write as _},
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

use serde_json::Value;
use tend::{Outcome, State, TaskType, uda};

use crate::{dispatch::Event, taskw};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Job {
    /// The type's `action`: the first run.
    Act,
    /// The type's `follow`: a check on a run still in progress elsewhere.
    Follow,
    /// The type's `lookup`: metadata for an entry logged ad hoc, once.
    Lookup,
}

#[derive(Debug)]
pub struct Finished {
    pub uuid: String,
    pub ty: String,
    pub job: Job,
    pub trace_id: String,
    pub prev_state: Option<State>,
    pub outcome: Outcome,
}

/// Start the run on its own thread; its [`Finished`] arrives on `tx`.
pub fn spawn(job: Job, ty_name: String, ty: TaskType, task: Value, trace_id: String, tx: mpsc::Sender<Event>) {
    let span = tracing::info_span!("run", uuid = %taskw::s(&task, "uuid"), ty = %ty_name, ?job, trace_id = %trace_id, peer = %ty.app);
    std::thread::spawn(move || {
        let _g = span.enter();
        // A follow starts from the stored state; an act or lookup was marked running just before.
        let prev_state = if job == Job::Follow { State::parse(taskw::s(&task, uda::STATE)) } else { None };
        let argv = match job {
            Job::Act => &ty.action,
            Job::Follow => &ty.follow,
            Job::Lookup => &ty.lookup,
        };
        let outcome = execute(argv, &ty_name, &ty, &task, &trace_id);
        let f = Finished { uuid: taskw::s(&task, "uuid").to_string(), ty: ty_name, job, trace_id, prev_state, outcome };
        if tx.send(Event::Finished(f)).is_err() {
            tracing::warn!("dispatcher gone before the run finished: outcome dropped");
        }
    });
}

/// Run `argv` to completion (or its timeout) and turn what it did into an outcome.
pub fn execute(argv: &[String], ty_name: &str, ty: &TaskType, task: &Value, trace_id: &str) -> Outcome {
    let Some((bin, args)) = argv.split_first() else {
        return Outcome::new(State::Failed, "type has no command");
    };
    let started = Instant::now();
    let mut child = match Command::new(bin)
        .args(args)
        .env(tend::TRACE_ENV, trace_id)
        .env(tend::TYPE_ENV, ty_name)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            tracing::error!(%bin, error = %e, "couldn't start the action");
            return Outcome::new(State::Failed, format!("couldn't start {bin}: {e}"));
        }
    };
    if let Some(mut stdin) = child.stdin.take() {
        let body = serde_json::to_vec(task).unwrap_or_default();
        // An action that ignores stdin may exit before reading it; that's fine.
        let _ = stdin.write_all(&body);
    }
    // Drain both pipes on their own threads, so a chatty action can't fill a pipe and stall.
    let mut out_pipe = child.stdout.take().expect("piped");
    let mut err_pipe = child.stderr.take().expect("piped");
    let out_t = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out_pipe.read_to_string(&mut s);
        s
    });
    let err_t = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = err_pipe.read_to_string(&mut s);
        s
    });
    let limit = ty.timeout();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st.code(),
            Ok(None) if started.elapsed() > limit => {
                tracing::warn!(timeout_s = limit.as_secs(), "action ran past its timeout: killed");
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => {
                tracing::error!(error = %e, "waiting on the action failed");
                break None;
            }
        }
    };
    let stdout = out_t.join().unwrap_or_default();
    let stderr = err_t.join().unwrap_or_default();
    let outcome = crate::dispatch::outcome_of(ty.protocol, status, &stdout, &stderr);
    let level_warn = outcome.state == State::Failed;
    if level_warn {
        tracing::warn!(%bin, exit = ?status, elapsed_ms = started.elapsed().as_millis() as u64, stdout_bytes = stdout.len(), stderr_tail = %tail(&stderr, 300), summary = %outcome.summary, "action failed");
    } else {
        tracing::info!(%bin, exit = ?status, elapsed_ms = started.elapsed().as_millis() as u64, state = %outcome.state, summary = %outcome.summary, "action finished");
    }
    outcome
}

fn tail(s: &str, n: usize) -> &str {
    let start = s.len().saturating_sub(n);
    &s[s.ceil_char_boundary(start)..]
}
