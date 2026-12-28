//! The dispatcher: find tend tasks whose action is due, run it, and write the outcome back.
//!
//! What's due, for a pending task with a registered `tend_type`:
//!
//! | Trigger | Runs the action when | Then |
//! |---|---|---|
//! | `promote` | `tend_stage` is `task` and `tend_state` is empty | follow until terminal |
//! | `schedule` | `tend_state` is empty and `scheduled` is unset or past | follow, or `done` completes it |
//! | `none` | never | |
//!
//! A task in a non-terminal state (requested, wanted, grabbed) whose type has a `follow` command
//! is followed every `follow_every`. Clearing `tend_state` (forgelink's retry) makes it due again.
//! A task left `running` by a dispatcher that stopped mid-run is re-run.

use std::{
    collections::{HashMap, HashSet},
    sync::mpsc,
    time::{Duration, Instant},
};

use chrono::{DateTime, Utc};
use color_eyre::eyre::Result;
use serde_json::Value;
use tend::{Outcome, Registry, State, TaskType, Trigger, uda};

use crate::{
    config::{self, Config},
    run::{self, Finished, Job},
    taskw::{self, Task},
};

/// What a sweep decided for one task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Run(Job),
    /// Left `running` with nothing of ours running it: a previous dispatcher stopped mid-run.
    Rerun,
    Skip,
}

/// The pure part of a sweep, for one task.
pub fn decide(task: &Value, ty: &TaskType, now: DateTime<Utc>, ours: bool, follow_due: bool) -> Decision {
    if ours {
        return Decision::Skip;
    }
    let state = State::parse(taskw::s(task, uda::STATE));
    let stage = taskw::s(task, uda::STAGE);
    // Listed, or logged ad hoc: looked up once, and never acted on or followed, so nothing is
    // requested. A list item that was promoted and unmarked keeps its action's state: skipped.
    if stage == tend::Stage::Logged.as_str() || stage == tend::Stage::List.as_str() {
        return match state {
            None if !ty.lookup.is_empty() => Decision::Run(Job::Lookup),
            Some(State::Running) => Decision::Rerun,
            _ => Decision::Skip,
        };
    }
    match state {
        None => {
            let due = match ty.on {
                Trigger::Promote => stage == "task",
                Trigger::Schedule => taskw::date(task, "scheduled").is_none_or(|at| at <= now),
                Trigger::None => false,
            };
            if due { Decision::Run(Job::Act) } else { Decision::Skip }
        }
        Some(State::Running) => Decision::Rerun,
        Some(s) if !s.is_terminal() && !ty.follow.is_empty() && follow_due => Decision::Run(Job::Follow),
        Some(_) => Decision::Skip,
    }
}

pub enum Event {
    Wake(&'static str),
    Finished(Finished),
}

pub struct Dispatcher {
    pub registry: Registry,
    pub cfg: Config,
    pub task: Task,
    tx: mpsc::Sender<Event>,
    running: HashSet<String>,
    /// When each followed task was last checked.
    followed: HashMap<String, Instant>,
    /// Unknown types already warned about, so each is logged once.
    warned: HashSet<String>,
    sync_wanted: bool,
    sync_enabled: bool,
    /// Attributes an outcome may set here. An unknown name in `name:value` makes Taskwarrior
    /// read the whole argument as description text, replacing the title, so those are skipped.
    known: std::collections::BTreeSet<String>,
}

impl Dispatcher {
    pub fn new(registry: Registry, cfg: Config, task: Task, tx: mpsc::Sender<Event>) -> Self {
        let sync_enabled = match cfg.sync {
            config::Sync::On => true,
            config::Sync::Off => false,
            config::Sync::Auto => task.sync_configured(),
        };
        tracing::info!(sync_enabled, setting = ?cfg.sync, "sync after writes decided: on/off as set, or auto from whether this replica has a sync server");
        let known = task.known_fields().unwrap_or_else(|e| {
            tracing::warn!(error = %e, "task _udas failed: outcomes may set only Taskwarrior's own attributes and tend's");
            ["description", "project", "due", "scheduled"].into_iter().map(String::from).chain(uda::ALL.iter().map(|(n, _, _)| (*n).to_string())).collect()
        });
        tracing::info!(fields = known.len(), "attributes outcomes may set, from task _udas plus Taskwarrior's own");
        Self {
            known,
            registry,
            cfg,
            task,
            tx,
            running: HashSet::new(),
            followed: HashMap::new(),
            warned: HashSet::new(),
            sync_wanted: false,
            sync_enabled,
        }
    }

    pub fn busy(&self) -> bool {
        !self.running.is_empty()
    }

    /// Look at every pending tend task and start what's due, up to `max_runs` at once.
    #[tracing::instrument(skip(self), fields(reason = %reason, tasks = tracing::field::Empty, started = tracing::field::Empty))]
    pub fn sweep(&mut self, reason: &str) -> Result<usize> {
        let mut tasks = self.task.export(&["status:pending", "tend_type.any:"])?;
        // A film logged ad hoc is finished as it's logged, so its lookup is still to run.
        let logged = self.task.export(&[
            "status:completed",
            "tend_type.any:",
            &format!("{}:{}", uda::STAGE, tend::Stage::Logged),
            "(",
            &format!("{}.none:", uda::STATE),
            "or",
            &format!("{}:running", uda::STATE),
            ")",
        ])?;
        tracing::debug!(pending = tasks.len(), finished_logged = logged.len(), "swept pending tend tasks, and finished ad hoc ones not yet looked up");
        tasks.extend(logged);
        let now = Utc::now();
        let mut started = 0;
        for t in &tasks {
            let uuid = taskw::s(t, "uuid").to_string();
            let ty_name = taskw::s(t, uda::TYPE).to_string();
            let Some(ty) = self.registry.types.get(&ty_name).cloned() else {
                if self.warned.insert(ty_name.clone()) {
                    tracing::warn!(%uuid, ty = %ty_name, "task has a type the registry doesn't know: left alone");
                }
                continue;
            };
            let follow_due = self.followed.get(&uuid).is_none_or(|at| at.elapsed() >= ty.follow_interval());
            match decide(t, &ty, now, self.running.contains(&uuid), follow_due) {
                Decision::Skip => {}
                Decision::Rerun => {
                    tracing::warn!(%uuid, ty = %ty_name, "found running with nothing of ours running it (the dispatcher stopped mid-run): clearing the state so it runs again");
                    self.task.modify(&uuid, &[format!("{}:", uda::STATE)])?;
                    self.sync_wanted = true;
                }
                Decision::Run(job) => {
                    if self.running.len() >= self.cfg.max_runs.max(1) {
                        tracing::info!(%uuid, ty = %ty_name, max_runs = self.cfg.max_runs, "due but max_runs reached: waiting for a run to finish");
                        continue;
                    }
                    if job != Job::Follow {
                        // Mark it first, so forgelink shows it as running and a sweep woken by
                        // this write doesn't start it twice. The first act is dated, so
                        // promoting it again (after a pause or unmark) doesn't rerun it.
                        let mut mods = vec![format!("{}:running", uda::STATE), format!("{}:", uda::STATUS)];
                        if job == Job::Act && taskw::s(t, uda::ACTED).is_empty() {
                            tracing::info!(%uuid, ty = %ty_name, "first run of this entry's action: tend_acted set, so promoting it again keeps the action's state");
                            mods.push(format!("{}:now", uda::ACTED));
                        }
                        self.task.modify(&uuid, &mods)?;
                    }
                    let trace_id = Some(taskw::s(t, uda::TRACE)).filter(|s| !s.is_empty()).map(str::to_string);
                    let adopted = trace_id.is_some();
                    let trace_id = trace_id.unwrap_or_else(crate::telemetry::new_trace_id);
                    tracing::info!(%uuid, ty = %ty_name, ?job, %trace_id, adopted, "starting: trace adopted from the task's tend_trace when forgelink set one, else new");
                    self.running.insert(uuid.clone());
                    run::spawn(job, ty_name, ty, t.clone(), trace_id, self.tx.clone());
                    started += 1;
                }
            }
        }
        let span = tracing::Span::current();
        span.record("tasks", tasks.len());
        span.record("started", started);
        Ok(started)
    }

    /// Write a finished run's outcome to its task.
    #[tracing::instrument(skip_all, fields(uuid = %f.uuid, ty = %f.ty, job = ?f.job, trace_id = %f.trace_id, state = %f.outcome.state))]
    pub fn finish(&mut self, f: Finished) -> Result<()> {
        self.running.remove(&f.uuid);
        let Finished { uuid, ty, job, outcome, prev_state, .. } = f;
        let o = outcome;
        let mut mods = vec![format!("{}:{}", uda::STATE, o.state), format!("{}:{}", uda::STATUS, clip(&o.summary, 200))];
        for (k, v) in &o.fields {
            if !valid_field(k) {
                tracing::warn!(field = %k, "outcome field isn't a plain attribute name, or belongs to the dispatcher: skipped");
            } else if !self.known.contains(k) {
                tracing::warn!(field = %k, "outcome field isn't an attribute or UDA on this host: skipped, since Taskwarrior would read it as description text");
            } else {
                mods.push(format!("{k}:{v}"));
            }
        }
        self.task.modify(&uuid, &mods)?;
        if prev_state != Some(o.state) && !o.summary.is_empty() {
            self.task.annotate(&uuid, &format!("tend {}: {}", o.state, o.summary))?;
        }
        for fu in &o.followups {
            self.followup(&ty, fu)?;
        }
        for settled in &o.settles {
            self.settle(settled, &o.followups)?;
        }
        if o.state.is_terminal() || job == Job::Lookup {
            self.followed.remove(&uuid);
        } else {
            self.followed.insert(uuid.clone(), Instant::now());
        }
        // A lookup's `done` doesn't finish the entry: you do, when you've read or watched it.
        if o.state == State::Done && job != Job::Lookup {
            self.task.done(&uuid)?;
        }
        tracing::info!(?job, state = %o.state, prev = ?prev_state, fields = o.fields.len(), followups = o.followups.len(), "outcome written");
        self.sync_wanted = true;
        Ok(())
    }

    /// Create a follow-up task unless one with the same key is still pending.
    fn followup(&self, from: &str, fu: &tend::Followup) -> Result<()> {
        let key_filter = format!("{}:{}", uda::KEY, fu.key);
        if !self.task.export(&["status:pending", &key_filter])?.is_empty() {
            tracing::debug!(key = %fu.key, "follow-up already pending: not created again");
            return Ok(());
        }
        let mut args = vec![
            fu.description.clone(),
            format!("{}:{}", uda::KEY, fu.key),
            format!("{}:task", uda::STAGE),
            // Follow-ups are things for you to do: no state, so nothing runs them.
        ];
        match &fu.ty {
            Some(t) if self.registry.types.contains_key(t) => args.push(format!("{}:{t}", uda::TYPE)),
            Some(t) => tracing::warn!(ty = %t, key = %fu.key, "follow-up names a type the registry doesn't know: created without one"),
            None => {}
        }
        let project = fu.project.clone().unwrap_or_else(|| {
            let app = self.registry.types.get(from).map_or("tend", |t| t.app.as_str());
            format!("life.actions.{app}")
        });
        args.push(format!("project:{project}"));
        if let Some(d) = &fu.due {
            args.push(format!("due:{d}"));
        }
        let uuid = self.task.add(&args)?;
        if let Some(a) = &fu.annotation {
            self.task.annotate(&uuid, a)?;
        }
        tracing::info!(key = %fu.key, %uuid, %project, "follow-up created");
        Ok(())
    }

    /// Complete pending follow-ups of type `ty` that the latest full report no longer lists.
    fn settle(&self, ty: &str, current: &[tend::Followup]) -> Result<()> {
        let keep: HashSet<&str> = current.iter().map(|f| f.key.as_str()).collect();
        let pending = self.task.export(&["status:pending", &format!("{}:{ty}", uda::TYPE)])?;
        let mut settled = 0;
        for t in &pending {
            let key = taskw::s(t, uda::KEY);
            if key.is_empty() || keep.contains(key) {
                continue;
            }
            let uuid = taskw::s(t, "uuid");
            self.task.annotate(uuid, "tend: no longer reported by the app, so dealt with there")?;
            self.task.done(uuid)?;
            settled += 1;
        }
        tracing::info!(ty, pending = pending.len(), reported = current.len(), settled, "follow-ups settled: pending ones the app no longer reports are completed");
        Ok(())
    }

    /// Push this replica's changes if anything was written since the last sync.
    pub fn sync_if_wanted(&mut self) {
        if !std::mem::take(&mut self.sync_wanted) {
            return;
        }
        if !self.sync_enabled {
            tracing::debug!("writes made but sync is off: they reach other replicas on the next sync timer");
            return;
        }
        if let Err(e) = self.task.sync() {
            tracing::warn!(error = %e, "task sync failed: the sync timer will retry");
        }
    }

    /// Run until `quit` is set. Sweeps on Taskwarrior changes (debounced), every 30 s for
    /// scheduled times and follow checks, and after each run finishes.
    pub fn run_loop(&mut self, rx: mpsc::Receiver<Event>, once: bool, quit: &std::sync::atomic::AtomicBool) -> Result<()> {
        use std::sync::atomic::Ordering;
        const TICK: Duration = Duration::from_secs(30);
        const SETTLE: Duration = Duration::from_millis(700);
        let mut last_started = self.sweep("start")?;
        let mut next_tick = Instant::now() + TICK;
        let mut wake_at: Option<(Instant, &'static str)> = None;
        let mut sync_at: Option<Instant> = None;
        loop {
            if quit.load(Ordering::Relaxed) {
                tracing::info!(running = self.running.len(), "quit requested: runs still going are left to finish on their own");
                return Ok(());
            }
            // --once: done when nothing runs and the last sweep (after the last finish) started
            // nothing, so work freed up by max_runs still gets its turn.
            if once && !self.busy() && last_started == 0 {
                self.sync_if_wanted();
                return Ok(());
            }
            let now = Instant::now();
            let deadline = [Some(next_tick), wake_at.map(|w| w.0), sync_at].into_iter().flatten().min().unwrap_or(next_tick);
            match rx.recv_timeout(deadline.saturating_duration_since(now).min(Duration::from_millis(500))) {
                Ok(Event::Wake(why)) => {
                    if wake_at.is_none() {
                        wake_at = Some((Instant::now() + SETTLE, why));
                    }
                }
                Ok(Event::Finished(f)) => {
                    if let Err(e) = self.finish(f) {
                        tracing::error!(error = ?e, "writing an outcome failed");
                    }
                    sync_at.get_or_insert(Instant::now() + Duration::from_secs(2));
                    wake_at.get_or_insert((Instant::now(), "run finished"));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            }
            let now = Instant::now();
            if let Some((at, why)) = wake_at
                && at <= now
            {
                wake_at = None;
                last_started = self.sweep(why).unwrap_or_else(|e| {
                    tracing::error!(error = ?e, "sweep failed");
                    0
                });
            }
            if now >= next_tick {
                next_tick = now + TICK;
                if !once {
                    self.sweep("tick").map(drop).unwrap_or_else(|e| tracing::error!(error = ?e, "sweep failed"));
                }
            }
            if sync_at.is_some_and(|at| at <= now) {
                sync_at = None;
                self.sync_if_wanted();
            }
        }
    }
}

fn clip(s: &str, n: usize) -> String {
    let line = s.lines().next().unwrap_or("");
    if line.len() <= n { line.to_string() } else { format!("{}…", &line[..line.floor_char_boundary(n)]) }
}

/// A field an outcome may set: a plain attribute name, so `key:value` can't smuggle in a
/// filter or a second modification.
fn valid_field(k: &str) -> bool {
    // Status and identity belong to the dispatcher: an outcome says `done`, it doesn't write it.
    const RESERVED: &[&str] = &["status", "uuid", "entry", "end", "modified", "tend_state", "tend_status"];
    !RESERVED.contains(&k)
        && !k.is_empty() && k.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') && !k.starts_with(|c: char| c.is_ascii_digit())
}

/// Turn a finished process into an outcome (shared with `tend run`).
pub fn outcome_of(protocol: tend::Protocol, status: Option<i32>, stdout: &str, stderr: &str) -> Outcome {
    let last = |s: &str| s.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
    match (protocol, status) {
        (_, None) => Outcome::new(State::Failed, format!("killed: {}", last(stderr))),
        (tend::Protocol::Exit, Some(0)) => Outcome::new(State::Done, last(stdout)),
        (tend::Protocol::Json, Some(0)) => Outcome::parse(stdout).unwrap_or_else(|e| {
            Outcome::new(State::Failed, format!("stdout isn't an outcome ({e}): {}", clip(&last(stdout), 80)))
        }),
        (_, Some(code)) => {
            let why = last(stderr);
            Outcome::new(State::Failed, if why.is_empty() { format!("exited {code}") } else { format!("exited {code}: {why}") })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tend::Protocol;

    fn ty(on: Trigger, follow: bool) -> TaskType {
        TaskType {
            app: "a".into(),
            on,
            action: vec!["x".into()],
            follow: if follow { vec!["y".into()] } else { vec![] },
            ..Default::default()
        }
    }

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-25T12:00:00Z").unwrap().with_timezone(&Utc)
    }

    #[test]
    fn promote_waits_for_the_task_stage() {
        let t = ty(Trigger::Promote, true);
        assert_eq!(decide(&json!({"tend_stage": "list"}), &t, now(), false, true), Decision::Skip);
        assert_eq!(decide(&json!({"tend_stage": "task"}), &t, now(), false, true), Decision::Run(Job::Act));
        assert_eq!(decide(&json!({"tend_stage": "task"}), &t, now(), true, true), Decision::Skip, "already ours");
    }

    #[test]
    fn schedule_waits_for_its_time() {
        let t = ty(Trigger::Schedule, false);
        assert_eq!(decide(&json!({"scheduled": "20261225T130000Z"}), &t, now(), false, true), Decision::Skip);
        assert_eq!(decide(&json!({"scheduled": "20261225T115959Z"}), &t, now(), false, true), Decision::Run(Job::Act));
        assert_eq!(decide(&json!({}), &t, now(), false, true), Decision::Run(Job::Act));
        assert_eq!(decide(&json!({}), &ty(Trigger::None, false), now(), false, true), Decision::Skip);
    }

    #[test]
    fn follows_only_open_states_when_due() {
        let t = ty(Trigger::Promote, true);
        let grabbed = json!({"tend_stage": "task", "tend_state": "grabbed"});
        assert_eq!(decide(&grabbed, &t, now(), false, true), Decision::Run(Job::Follow));
        assert_eq!(decide(&grabbed, &t, now(), false, false), Decision::Skip, "checked recently");
        assert_eq!(decide(&grabbed, &ty(Trigger::Promote, false), now(), false, true), Decision::Skip, "no follow command");
        let ready = json!({"tend_stage": "task", "tend_state": "ready"});
        assert_eq!(decide(&ready, &t, now(), false, true), Decision::Skip);
        let running = json!({"tend_stage": "task", "tend_state": "running"});
        assert_eq!(decide(&running, &t, now(), false, true), Decision::Rerun);
    }

    #[test]
    fn logged_entries_are_looked_up_once_and_never_acted_on() {
        let mut t = ty(Trigger::Promote, true);
        t.lookup = vec!["z".into()];
        let logged = json!({"tend_stage": "logged"});
        assert_eq!(decide(&logged, &t, now(), false, true), Decision::Run(Job::Lookup));
        let looked = json!({"tend_stage": "logged", "tend_state": "ready"});
        assert_eq!(decide(&looked, &t, now(), false, true), Decision::Skip);
        let grabbed = json!({"tend_stage": "logged", "tend_state": "grabbed"});
        assert_eq!(decide(&grabbed, &t, now(), false, true), Decision::Skip, "never followed");
        let running = json!({"tend_stage": "logged", "tend_state": "running"});
        assert_eq!(decide(&running, &t, now(), false, true), Decision::Rerun);
        assert_eq!(decide(&logged, &ty(Trigger::Promote, true), now(), false, true), Decision::Skip, "no lookup command");
    }

    #[test]
    fn list_items_are_looked_up_and_paused_entries_never_acted_on() {
        let mut t = ty(Trigger::Promote, true);
        t.lookup = vec!["z".into()];
        let listed = json!({"tend_stage": "list"});
        assert_eq!(decide(&listed, &t, now(), false, true), Decision::Run(Job::Lookup));
        let looked = json!({"tend_stage": "list", "tend_state": "done"});
        assert_eq!(decide(&looked, &t, now(), false, true), Decision::Skip);
        let unmarked = json!({"tend_stage": "list", "tend_state": "grabbed"});
        assert_eq!(decide(&unmarked, &t, now(), false, true), Decision::Skip, "an unmarked entry's action isn't followed");
        let paused = json!({"tend_stage": "paused"});
        assert_eq!(decide(&paused, &t, now(), false, true), Decision::Skip, "not acted on");
        let paused_grabbed = json!({"tend_stage": "paused", "tend_state": "grabbed"});
        assert_eq!(decide(&paused_grabbed, &t, now(), false, true), Decision::Run(Job::Follow), "a download keeps being followed");
    }

    #[test]
    fn outcomes_from_processes() {
        assert_eq!(outcome_of(Protocol::Exit, Some(0), "12 brokers\nscan done\n", "").summary, "scan done");
        let f = outcome_of(Protocol::Exit, Some(1), "", "boom\nError: no profile\n");
        assert_eq!((f.state, f.summary.as_str()), (State::Failed, "exited 1: Error: no profile"));
        let j = outcome_of(Protocol::Json, Some(0), r#"{"state":"ready","summary":"in Jellyfin"}"#, "");
        assert_eq!(j.state, State::Ready);
        assert_eq!(outcome_of(Protocol::Json, Some(0), "not json", "").state, State::Failed);
        assert_eq!(outcome_of(Protocol::Json, None, "", "").state, State::Failed);
    }

    #[test]
    fn fields_are_plain_names() {
        assert!(valid_field("tend_ref") && valid_field("pages_total"));
        assert!(!valid_field("status") && !valid_field("status:deleted x") && !valid_field("Project") && !valid_field("") && !valid_field("1x"));
    }
}
