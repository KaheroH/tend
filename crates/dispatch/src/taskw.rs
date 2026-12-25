//! The `task` CLI, the only way tend reads or writes Taskwarrior.
//!
//! Every call passes the tend UDAs as `rc.` overrides, so it works on a host whose taskrc hasn't
//! picked them up yet, plus `rc.confirmation=off` and `rc.recurrence.confirmation=off` so nothing
//! prompts. stdin is /dev/null: a hook that asks a question (timewarrior's "Create new
//! database?") gets EOF instead of hanging the dispatcher.

use std::{
    process::{Command, Stdio},
    time::Instant,
};

use color_eyre::eyre::{Result, bail, eyre};
use serde_json::Value;

#[derive(Clone, Debug)]
pub struct Task {
    pub bin: String,
}

impl Default for Task {
    fn default() -> Self {
        Self { bin: std::env::var("TEND_TASK_BIN").unwrap_or_else(|_| "task".into()) }
    }
}

/// A short form of the arguments for logs: values longer than 60 characters are cut, so a long
/// annotation doesn't flood the log.
fn short_args(args: &[String]) -> Vec<String> {
    args.iter().map(|a| if a.len() > 60 { format!("{}…", &a[..a.floor_char_boundary(60)]) } else { a.clone() }).collect()
}

impl Task {
    fn base(&self) -> Command {
        let mut c = Command::new(&self.bin);
        c.args(tend::uda::rc_overrides())
            .args(["rc.confirmation=off", "rc.recurrence.confirmation=off", "rc.verbose=new-uuid", "rc.gc=off"])
            .stdin(Stdio::null());
        c
    }

    #[tracing::instrument(skip(self, args), fields(peer = "taskwarrior", args = ?short_args(args), status = tracing::field::Empty, elapsed_ms = tracing::field::Empty), err(Display))]
    fn run(&self, args: &[String]) -> Result<String> {
        let started = Instant::now();
        let out = self.base().args(args).output().map_err(|e| eyre!("running {}: {e}", self.bin))?;
        let span = tracing::Span::current();
        span.record("status", out.status.code().unwrap_or(-1));
        span.record("elapsed_ms", started.elapsed().as_millis() as u64);
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            bail!("task {:?} exited {}: {}", short_args(args), out.status, err.trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// `task <filter> export`, as JSON objects.
    pub fn export(&self, filter: &[&str]) -> Result<Vec<Value>> {
        let mut args: Vec<String> = filter.iter().map(|s| (*s).to_string()).collect();
        args.push("export".into());
        let out = self.run(&args)?;
        let v: Value = serde_json::from_str(&out).map_err(|e| eyre!("task export isn't JSON: {e}"))?;
        let tasks = v.as_array().cloned().unwrap_or_default();
        tracing::debug!(filter = ?filter, tasks = tasks.len(), "exported");
        Ok(tasks)
    }

    /// `task <uuid> modify <mods>`. Each mod is one argument (`tend_status:grabbed 43%`), so a
    /// value with spaces stays one value.
    pub fn modify(&self, uuid: &str, mods: &[String]) -> Result<()> {
        if mods.is_empty() {
            return Ok(());
        }
        let mut args = vec![uuid.to_string(), "modify".into()];
        args.extend(mods.iter().cloned());
        self.run(&args).map(drop)
    }

    pub fn annotate(&self, uuid: &str, text: &str) -> Result<()> {
        self.run(&[uuid.to_string(), "annotate".into(), "--".into(), text.to_string()]).map(drop)
    }

    pub fn done(&self, uuid: &str) -> Result<()> {
        self.run(&[uuid.to_string(), "done".into()]).map(drop)
    }

    /// `task add <args>`; returns the new task's UUID.
    pub fn add(&self, args: &[String]) -> Result<String> {
        let mut all = vec!["add".to_string()];
        all.extend(args.iter().cloned());
        let out = self.run(&all)?;
        // rc.verbose=new-uuid prints "Created task <uuid>."
        let re = regex::Regex::new(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}").expect("static regex");
        re.find(&out).map(|m| m.as_str().to_string()).ok_or_else(|| eyre!("task add printed no UUID: {}", out.trim()))
    }

    /// The task's data directory, for the watcher.
    pub fn data_location(&self) -> Result<std::path::PathBuf> {
        let out = self.run(&["_get".into(), "rc.data.location".into()])?;
        let p = out.trim();
        if p.is_empty() {
            bail!("rc.data.location is empty");
        }
        let expanded = p.strip_prefix("~/").map(|rest| dirs::home_dir().unwrap_or_default().join(rest)).unwrap_or_else(|| p.into());
        Ok(expanded)
    }

    /// Whether this replica syncs anywhere (`sync.server.url` or `sync.local.server_dir` set).
    pub fn sync_configured(&self) -> bool {
        ["rc.sync.server.url", "rc.sync.local.server_dir", "rc.sync.gcp.bucket"]
            .iter()
            .any(|k| self.run(&["_get".into(), (*k).into()]).map(|s| !s.trim().is_empty()).unwrap_or(false))
    }

    /// Every attribute a modification may name on this host: Taskwarrior's own writable ones,
    /// the UDAs its taskrc defines (`task _udas`), and tend's, which every call defines.
    pub fn known_fields(&self) -> Result<std::collections::BTreeSet<String>> {
        let mut set: std::collections::BTreeSet<String> =
            ["description", "project", "due", "scheduled", "wait", "until", "priority"].into_iter().map(String::from).collect();
        set.extend(self.run(&["_udas".into()])?.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()));
        set.extend(tend::uda::ALL.iter().map(|(n, _, _)| (*n).to_string()));
        Ok(set)
    }

    pub fn sync(&self) -> Result<()> {
        self.run(&["sync".into()]).map(drop)
    }
}

/// A string UDA or attribute off an exported task; empty when absent.
pub fn s<'a>(task: &'a Value, key: &str) -> &'a str {
    task.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Taskwarrior's export date format (`20261225T140000Z`, UTC).
pub fn date(task: &Value, key: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    let raw = task.get(key)?.as_str()?;
    chrono::NaiveDateTime::parse_from_str(raw, "%Y%m%dT%H%M%SZ").ok().map(|d| d.and_utc())
}
