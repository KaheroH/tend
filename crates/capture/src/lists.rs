//! The Lists view's data, and what each action on an entry writes.
//!
//! An entry is a task with a `tend_type` at stage `list`, `task`, `paused` or `logged`, as
//! forgelink's Lists pane reads them: open ones always, finished and dropped ones when Done is
//! on. Its chunks and open sessions are open tasks whose `forgeparent` is the entry's forgelink
//! key (`task:<uuid>`) and which carry a span (`tend_from`, `tend_to`) or weekdays (`tend_days`).
//! Where an entry stands and how it moves on is [`tend::lifecycle`]'s.
//!
//! Every action is planned here as a list of [`Write`]s with the message to show, then the
//! store applies them in one commit. The writes match forgelink's `d`, `+`, `!` and `Y`, so the
//! Diary, Stats and the dispatcher on htpc read a phone's changes the same way after a sync.

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, Local, TimeZone as _, Utc};
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};
use tend::{Registry, Split, Stage, State, TaskType, lifecycle::{self, Group, Phase}, media, uda};
use tracing::info;
use uuid::Uuid;

/// forgelink's key for a Taskwarrior task, which a chunk's `forgeparent` holds.
pub const TASK_URL: &str = "task:";
/// forgelink's UDA naming the entry a chunk or session belongs to.
pub const PARENT: &str = "forgeparent";

#[derive(Clone, Debug)]
pub struct Entry {
    pub uuid: Uuid,
    /// Every property as the replica stores it (`description`, `project`, UDAs, `entry` as an
    /// epoch).
    pub props: BTreeMap<String, String>,
    pub notes: Vec<(DateTime<Utc>, String)>,
    /// Open chunks and sessions, earliest first.
    pub children: Vec<Child>,
    /// Finished (completed), as opposed to open.
    pub done: bool,
    /// Its finished chunks and sessions: logged progress, so unmarking pauses it.
    pub finished: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Child {
    pub uuid: Uuid,
    pub title: String,
    pub span: Option<(u32, u32)>,
    pub days: Option<String>,
    pub scheduled: Option<DateTime<Utc>>,
    /// Its tags, as the replica stores them (`tag_forgelink`), for the session that follows it.
    pub tags: Vec<String>,
}

impl Entry {
    pub fn get(&self, k: &str) -> Option<&str> {
        self.props.get(k).map(String::as_str).filter(|v| !v.is_empty())
    }
    pub fn title(&self) -> &str {
        self.get("description").unwrap_or("")
    }
    pub fn ty(&self) -> &str {
        self.get(uda::TYPE).unwrap_or("")
    }
    pub fn stage(&self) -> Option<Stage> {
        self.get(uda::STAGE).and_then(Stage::parse)
    }
    pub fn state(&self) -> Option<State> {
        self.get(uda::STATE).and_then(State::parse)
    }
    pub fn phase(&self) -> Option<Phase> {
        Phase::of(self.stage(), self.done, self.get(uda::OUTCOME))
    }
    /// Lists' group: the phase, with in progress split by whether anything was logged.
    pub fn group(&self) -> Option<Group> {
        self.phase().map(|p| Group::of(p, self.started()))
    }
    /// Whether anything was logged on it: progress, or a finished chunk or session.
    pub fn started(&self) -> bool {
        self.finished > 0 || [uda::PAGE, uda::EPISODE, uda::PLAYED].iter().any(|k| self.num(k).is_some_and(|n| n > 0))
    }
    pub fn num(&self, k: &str) -> Option<u32> {
        whole(self.get(k))
    }
    pub fn key(&self) -> String {
        format!("{TASK_URL}{}", self.uuid)
    }
    /// Its tags, as the replica stores them (`tag_forgelink`).
    pub fn tags(&self) -> Vec<String> {
        self.props.keys().filter(|k| k.starts_with("tag_")).cloned().collect()
    }
    /// forgelink's badge: `grabbed · 43%`, or `waiting for the dispatcher` for a promoted entry
    /// nothing has run on yet.
    pub fn badge(&self) -> String {
        let status = self.get(uda::STATUS).unwrap_or("");
        match (self.state(), status.is_empty()) {
            (Some(s), true) => s.to_string(),
            (Some(s), false) => format!("{s} · {status}"),
            (None, _) if self.stage() == Some(Stage::Task) && !self.done => "waiting for the dispatcher".into(),
            (None, _) => String::new(),
        }
    }
}

/// A whole, non-negative number from a numeric UDA (stored as text, maybe `230.0`).
pub fn whole(v: Option<&str>) -> Option<u32> {
    v.and_then(|v| v.trim().parse::<f64>().ok()).filter(|n| *n >= 0.0 && n.fract() == 0.0).map(|n| n as u32)
}

/// The registry, or why there isn't one, and the feelings offered on finishing.
pub struct Types {
    pub reg: Registry,
    pub error: Option<String>,
    pub feelings: Vec<String>,
}

impl Types {
    pub fn load(feelings: Option<Vec<String>>) -> Self {
        let (reg, error) = Registry::load_or_empty();
        let feelings = feelings.unwrap_or_else(|| media::DEFAULT_FEELINGS.iter().map(|f| f.to_string()).collect());
        info!(types = reg.types.len(), registry = error.is_none(), feelings = feelings.len(), "list types loaded: without a registry, areas come from projects and units are inferred");
        Self { reg, error, feelings }
    }

    pub fn def(&self, ty: &str) -> Option<&TaskType> {
        self.reg.types.get(ty)
    }

    /// The type's area, else the project's (`life.<area>.<slug>`), else `lists`.
    pub fn area(&self, e: &Entry) -> String {
        if let Some(a) = self.def(e.ty()).and_then(|d| d.area.clone()) {
            return a;
        }
        let project = e.get("project").unwrap_or("");
        match project.split('.').collect::<Vec<_>>().as_slice() {
            ["life", area, ..] => area.to_string(),
            _ => "lists".into(),
        }
    }

    /// The registry's unit for the type, or one inferred from the area when it doesn't know it.
    pub fn split(&self, e: &Entry) -> Option<Split> {
        match self.def(e.ty()) {
            Some(d) => d.split,
            None => media::infer_split(&self.area(e), e.get(uda::EPISODES_TOTAL).is_some()),
        }
    }

    fn listable(&self, ty: &str) -> bool {
        self.def(ty).is_none_or(TaskType::is_listable)
    }

    /// Whether promoting runs the type's action. Unknown without a registry.
    pub fn acts_on_promote(&self, ty: &str) -> Option<bool> {
        if self.error.is_some() {
            return None;
        }
        Some(self.def(ty).is_some_and(|t| t.on == tend::Trigger::Promote))
    }
}

/// One line of the Lists view, and the entry a tap on it opens.
pub struct Row {
    pub line: Line<'static>,
    pub pick: Option<Uuid>,
}

fn state_style(s: Option<State>) -> Style {
    match s {
        Some(State::Ready | State::Done) => Style::new().fg(palette::tui::ok()),
        Some(State::Failed) => Style::new().fg(palette::tui::error()),
        Some(State::Grabbed | State::Running) => Style::new().fg(palette::tui::accent()),
        Some(State::Requested | State::Wanted) => Style::new().fg(palette::tui::warn()),
        None => Style::new().fg(palette::tui::muted()),
    }
}

fn dim() -> Style {
    Style::new().fg(palette::tui::muted())
}

/// Entries by type, as forgelink's Lists pane groups them: the registry's listable types first
/// (empty ones too), then within each type in progress (begun, then not begun), paused, listed
/// (and with `done`, finished and dropped), alphabetical within each.
pub fn by_type<'a>(entries: &'a [Entry], types: &Types, done: bool) -> BTreeMap<String, Vec<&'a Entry>> {
    let mut map: BTreeMap<String, Vec<&Entry>> = BTreeMap::new();
    for (name, _) in types.reg.listable() {
        map.entry(name.clone()).or_default();
    }
    for e in entries.iter().filter(|e| types.listable(e.ty())) {
        let Some(phase) = e.phase() else { continue };
        if phase.is_open() || done {
            map.entry(e.ty().to_string()).or_default().push(e);
        }
    }
    for v in map.values_mut() {
        v.sort_by(|a, b| a.group().cmp(&b.group()).then_with(|| a.title().to_lowercase().cmp(&b.title().to_lowercase())));
    }
    map
}

/// `2 in progress · 1 not begun · 12 listed`: each group present, in Lists order.
pub fn counts(groups: impl Iterator<Item = Group>) -> String {
    let mut n: BTreeMap<Group, usize> = BTreeMap::new();
    for g in groups {
        *n.entry(g).or_default() += 1;
    }
    let parts: Vec<String> = n.iter().map(|(p, c)| format!("{c} {}", p.label())).collect();
    if parts.is_empty() { "empty".into() } else { parts.join(" · ") }
}

/// `Lists · 3 in progress · 12 listed · 1 failed`.
pub fn summary(entries: &[Entry], types: &Types, done: bool) -> String {
    let all: Vec<&Entry> = by_type(entries, types, done).into_values().flatten().collect();
    let failed = all.iter().filter(|e| !e.done && e.state() == Some(State::Failed)).count();
    let failed = if failed > 0 { format!(" · {failed} failed") } else { String::new() };
    format!("Lists · {}{failed}", counts(all.iter().filter_map(|e| e.group())))
}

pub fn progress(e: &Entry, types: &Types) -> String {
    match media::progress(&types.area(e), |k| e.get(k).map(str::to_string)) {
        Some(p) => format!("  {p}"),
        None => String::new(),
    }
}

fn phase_style(e: &Entry) -> Style {
    match e.phase() {
        Some(Phase::InProgress) => state_style(e.state()),
        Some(Phase::Paused) => Style::new().fg(palette::tui::warn()),
        Some(Phase::Finished) => Style::new().fg(palette::tui::ok()),
        Some(Phase::Dropped) => Style::new().fg(palette::tui::error()),
        _ => dim(),
    }
}

pub fn listing(entries: &[Entry], types: &Types, done: bool) -> Vec<Row> {
    let mut rows = vec![];
    if let Some(err) = &types.error {
        rows.push(Row { line: Line::styled(format!("No registry ({err}): areas from projects, units inferred"), dim()), pick: None });
    }
    let groups = by_type(entries, types, done);
    if groups.is_empty() {
        rows.push(Row { line: Line::styled("Nothing listed in this replica yet.", dim()), pick: None });
    }
    for (ty, list) in groups {
        if !rows.is_empty() {
            rows.push(Row { line: Line::default(), pick: None });
        }
        let area = match types.def(&ty) {
            Some(d) => d.area.clone().unwrap_or_default(),
            None => list.first().map(|e| types.area(e)).unwrap_or_default(),
        };
        rows.push(Row {
            line: Line::from(vec![
                Span::styled(ty.clone(), Style::new().fg(palette::tui::accent())),
                Span::styled(format!(" · {area} · {}", counts(list.iter().filter_map(|e| e.group()))), dim()),
            ]),
            pick: None,
        });
        for e in list {
            let mark = e.group().map_or("?", Group::mark);
            let mut spans = vec![Span::styled(format!("{mark} "), phase_style(e)), Span::raw(e.title().to_string()), Span::styled(progress(e, types), dim())];
            let badge = if e.done || e.stage() == Some(Stage::List) { String::new() } else { e.badge() };
            if !badge.is_empty() {
                spans.push(Span::styled(format!("  {badge}"), state_style(e.state())));
            }
            rows.push(Row { line: Line::from(spans), pick: Some(e.uuid) });
        }
    }
    rows
}

fn local(t: DateTime<Utc>) -> String {
    t.with_timezone(&Local).format("%a %d %b %Y %H:%M").to_string()
}

fn epoch(v: &str) -> Option<DateTime<Utc>> {
    v.parse::<i64>().ok().and_then(|s| Utc.timestamp_opt(s, 0).single())
}

/// Every fact jot has on the entry, for the detail view: its kind, its fields (the area's in
/// order, then any other media field set), the action's UDAs, its open chunks and sessions, its
/// overview and its notes.
pub fn detail(e: &Entry, types: &Types) -> Vec<Line<'static>> {
    let label = |s: &str| Span::styled(format!("{s:<10} "), dim());
    let mut out = vec![Line::styled(e.title().to_string(), Style::new().fg(palette::tui::fg_bright()).add_modifier(Modifier::BOLD))];
    let area = types.area(e);
    let split = types.split(e).map(|s| s.as_str()).unwrap_or("none");
    let phase = e.group().map(Group::label).unwrap_or_default();
    out.push(Line::styled(format!("{} · {area} · {phase} · progress in {split}", e.ty()), dim()));
    if types.def(e.ty()).is_none() {
        out.push(Line::styled("type not in this phone's registry", dim()));
    }
    let badge = e.badge();
    if !badge.is_empty() {
        out.push(Line::styled(badge, state_style(e.state())));
    }
    out.push(Line::default());
    let area_fields = media::fields_for(&area, types.split(e));
    let minutes = |k: &str, v: &str| match (k, whole(Some(v))) {
        (uda::PLAYED | uda::LENGTH, Some(m)) => format!("{v} ({})", tend::registry::minutes(m)),
        _ => v.to_string(),
    };
    for f in &area_fields {
        if let Some(v) = e.get(f.name) {
            out.push(Line::from(vec![label(f.label), Span::raw(minutes(f.name, v))]));
        }
    }
    for (name, _, l) in uda::MEDIA {
        if *name == uda::OVERVIEW || area_fields.iter().any(|f| f.name == *name) {
            continue;
        }
        if let Some(v) = e.get(name) {
            out.push(Line::from(vec![label(&l.to_lowercase()), Span::raw(minutes(name, v))]));
        }
    }
    for (name, l) in [(uda::REF, "ref"), (uda::FILE, "file"), (uda::DAYS, "days"), (uda::TRACE, "trace"), (uda::PREVIOUS, "previous")] {
        if let Some(v) = e.get(name) {
            out.push(Line::from(vec![label(l), Span::raw(v.to_string())]));
        }
    }
    if let Some(p) = e.get("project") {
        out.push(Line::from(vec![label("project"), Span::raw(p.to_string())]));
    }
    for (name, l) in [("entry", "added"), (uda::ACTED, "acted"), ("end", "ended")] {
        if let Some(t) = e.get(name).and_then(epoch) {
            out.push(Line::from(vec![label(l), Span::raw(local(t))]));
        }
    }
    if e.finished > 0 {
        out.push(Line::from(vec![label("logged"), Span::raw(format!("{} finished chunks and sessions", e.finished))]));
    }
    if !e.children.is_empty() {
        out.push(Line::default());
        out.push(Line::styled(format!("Open chunks and sessions ({})", e.children.len()), Style::new().fg(palette::tui::info())));
        for c in &e.children {
            let mut parts = vec![c.title.clone()];
            if let Some(d) = &c.days {
                parts.push(d.clone());
            }
            if let Some(s) = c.scheduled {
                parts.push(s.with_timezone(&Local).format("%a %d %b").to_string());
            }
            out.push(Line::raw(format!("• {}", parts.join(" · "))));
        }
    }
    if let Some(o) = e.get(uda::OVERVIEW) {
        out.push(Line::default());
        out.push(Line::styled("Overview", Style::new().fg(palette::tui::info())));
        out.push(Line::raw(o.to_string()));
    }
    if !e.notes.is_empty() {
        out.push(Line::default());
        out.push(Line::styled(format!("Notes ({})", e.notes.len()), Style::new().fg(palette::tui::info())));
        for (at, text) in &e.notes {
            out.push(Line::from(vec![Span::styled(format!("{} ", at.with_timezone(&Local).format("%d %b %Y")), dim()), Span::raw(text.clone())]));
        }
    }
    out
}

/// One change to the replica. A plan's writes are applied in order, in one commit.
#[derive(Clone, Debug, PartialEq)]
pub enum Write {
    /// Set (or with `None`, remove) properties of an existing task.
    Set { uuid: Uuid, props: Vec<(String, Option<String>)> },
    /// A new pending task with these properties.
    Create { uuid: Uuid, props: Vec<(String, String)> },
    Annotate { uuid: Uuid, text: String },
    Done(Uuid),
    /// Done, with its `end` at a moment other than now (logged for an earlier day), and its
    /// note timestamped then too.
    DoneAt { uuid: Uuid, at: DateTime<Utc>, note: Option<String> },
    Delete(Uuid),
}

/// What logging progress finishes: the entry's open session, its earliest chunk, or (with
/// neither) a new finished session made for it.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Session(Child),
    Chunk(Child),
    New,
}

pub fn target(e: &Entry) -> Target {
    if let Some(s) = e.children.iter().find(|c| c.days.is_some() && c.span.is_none()) {
        return Target::Session(s.clone());
    }
    match e.children.iter().filter(|c| c.span.is_some()).min_by_key(|c| c.span.map(|s| s.0)) {
        Some(c) => Target::Chunk(c.clone()),
        None => Target::New,
    }
}

/// (done so far, total) in the entry's unit.
pub fn done_total(e: &Entry, split: Split) -> (u32, Option<u32>) {
    let (done, total) = split.fields();
    (e.num(done).unwrap_or(0), e.num(total))
}

/// The prompt before where you stopped: ` Dune: you were on page 142 of 604. … `.
pub fn reached_prompt(e: &Entry, split: Split) -> String {
    let (done, total) = done_total(e, split);
    if split == Split::Time {
        let of = total.map(|t| format!(" of ~{}", tend::registry::minutes(t))).unwrap_or_default();
        return format!("{}: {} played{of}. How long this time, and a note? `1h30m Beat the second boss`, with `@ yesterday` after it for another day", e.title(), tend::registry::minutes(done));
    }
    if split == Split::Listen {
        let of = total.map(|t| format!(" of {}", tend::registry::minutes(t))).unwrap_or_default();
        return format!("{}: you were at {}{of}. Where did you stop? `5h10m` or `5:10`, or with the time `5h10m 45m`, and `@ yesterday` for another day", e.title(), split.amount(done));
    }
    let of = total.map(|t| format!(" of {t}")).unwrap_or_default();
    format!("{}: you were on {} {done}{of}. Where did you stop? `230`, or with the time `230 45m`, and `@ yesterday` for another day", e.title(), split.place())
}

/// What a session or chunk logged: where it stopped (not for a chunk, whose span says), time,
/// feelings and note.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Logged {
    pub reached: Option<u32>,
    pub minutes: Option<u32>,
    pub feelings: Vec<String>,
    pub note: Option<String>,
    /// The day it happened, when not today (`230 40m @ yesterday`).
    pub day: Option<chrono::NaiveDate>,
}

fn logged_props(l: &Logged) -> Vec<(String, String)> {
    let mut p = vec![];
    if let Some(m) = l.minutes {
        p.push((uda::MINUTES.to_string(), m.to_string()));
    }
    if !l.feelings.is_empty() {
        p.push((uda::FEELINGS.to_string(), l.feelings.join(",")));
    }
    p
}

fn some(props: Vec<(String, String)>) -> Vec<(String, Option<String>)> {
    props.into_iter().map(|(k, v)| (k, Some(v))).collect()
}

/// Local midnight of `day`, as the epoch a `scheduled` property holds.
fn day_epoch(day: chrono::NaiveDate) -> String {
    let t = day.and_time(chrono::NaiveTime::MIN).and_local_timezone(Local).earliest().map(|t| t.timestamp()).unwrap_or_default();
    t.to_string()
}

/// forgelink's `d` on a chunk or session, or on an entry with neither, a finished session of
/// its own. The entry's progress only moves forward. A finished open session makes the next one
/// on its next weekday after today, unless it reached the end.
pub fn progress_writes(e: &Entry, split: Split, target: &Target, l: &Logged, now: DateTime<Local>) -> Result<(Vec<Write>, String), String> {
    let (field, _) = split.fields();
    let (done, total) = done_total(e, split);
    let mut w = vec![];
    let note = l.note.clone().filter(|n| !n.trim().is_empty());
    // Finish a chunk or session with its note: now, or on the day it was logged for.
    let close = |uuid: Uuid, w: &mut Vec<Write>| match l.day.filter(|d| *d != now.date_naive()) {
        Some(day) => w.push(Write::DoneAt { uuid, at: tend::adhoc::moment(day, now.date_naive()), note: note.clone() }),
        None => {
            if let Some(n) = note.clone() {
                w.push(Write::Annotate { uuid, text: n });
            }
            w.push(Write::Done(uuid));
        }
    };
    if let Target::Chunk(c) = target {
        let (_, to) = c.span.ok_or("This chunk has no span")?;
        let props = logged_props(l);
        if !props.is_empty() {
            w.push(Write::Set { uuid: c.uuid, props: some(props) });
        }
        close(c.uuid, &mut w);
        if to > done {
            w.push(Write::Set { uuid: e.uuid, props: vec![(field.to_string(), Some(to.to_string()))] });
        }
        info!(entry = %e.uuid, chunk = %c.uuid, to, done, moved = to > done, "finishing the earliest open chunk; progress only moves forward");
        let msg = match total {
            Some(t) if to >= t => format!("{}: {} – Finish it when you're done", e.title(), split.all(t)),
            _ => format!("{}: {}", e.title(), split.of(to.max(done), total)),
        };
        return Ok((w, msg));
    }
    let reached = l.reached.ok_or("Where you stopped comes first")?;
    let from = done + 1;
    let ended = split != Split::Time && total.is_some_and(|t| reached >= t);
    let title = format!("{}: {}", e.title(), split.span(from, reached));
    let mut props = vec![
        ("description".to_string(), title.clone()),
        (uda::FROM.to_string(), from.to_string()),
        (uda::TO.to_string(), reached.to_string()),
    ];
    props.extend(logged_props(l));
    let mut next_day = None;
    match target {
        Target::Session(s) => {
            w.push(Write::Set { uuid: s.uuid, props: some(props) });
            close(s.uuid, &mut w);
            if !ended {
                let days_text = s.days.clone().unwrap_or_else(|| "daily".into());
                let days = media::days_from_text(&days_text);
                let today = now.date_naive();
                let after = s.scheduled.map_or(today, |d| d.with_timezone(&Local).date_naive().max(today));
                let day = media::chunk_days(after + Duration::days(1), 1, &days)[0];
                let mut next = vec![
                    ("description".to_string(), format!("{} {}", split.verb(), e.title())),
                    (PARENT.to_string(), e.key()),
                    ("scheduled".to_string(), day_epoch(day)),
                    (uda::DAYS.to_string(), days_text),
                ];
                if let Some(p) = e.get("project") {
                    next.push(("project".to_string(), p.to_string()));
                }
                // The tags the session it follows had (forgelink's own tag, on one it made).
                next.extend(s.tags.iter().map(|t| (t.clone(), String::new())));
                w.push(Write::Create { uuid: Uuid::new_v4(), props: next });
                next_day = Some(day);
            }
        }
        Target::New => {
            let uuid = Uuid::new_v4();
            props.push((PARENT.to_string(), e.key()));
            if let Some(p) = e.get("project") {
                props.push(("project".to_string(), p.to_string()));
            }
            // No session to follow: the entry's own tags.
            props.extend(e.tags().into_iter().map(|t| (t, String::new())));
            w.push(Write::Create { uuid, props });
            close(uuid, &mut w);
        }
        Target::Chunk(_) => unreachable!("handled above"),
    }
    w.push(Write::Set { uuid: e.uuid, props: vec![(field.to_string(), Some(reached.to_string()))] });
    info!(entry = %e.uuid, from, reached, minutes = ?l.minutes, day = ?l.day, ended, next = ?next_day, session = matches!(target, Target::Session(_)), "logging a session: it covers from the one after the entry's last up to where it stopped");
    let next = next_day.map(|d| format!(" – next session {}", d.format("%a %d"))).unwrap_or_default();
    let next = match l.day.filter(|d| *d != now.date_naive()) {
        Some(d) => format!(" on {}{next}", d.format("%a %d %b")),
        None => next,
    };
    let msg = match (split, total) {
        (Split::Time, t) => format!("{}: {} played{}{next}", e.title(), tend::registry::minutes(reached), t.map(|t| format!(" of ~{}", tend::registry::minutes(t))).unwrap_or_default()),
        _ if ended => format!("{}: the end – Finish it when you're done", e.title()),
        (Split::Listen, t) => format!("{}: {}{next}", e.title(), split.of(reached, t)),
        (_, Some(t)) => format!("{}: {reached}/{t} {}{next}", e.title(), split.noun()),
        (_, None) => format!("{}: {} {reached}{next}", e.title(), split.place()),
    };
    Ok((w, msg))
}

/// forgelink's `d` on an entry: feelings and the note on it, done, and its open chunks and
/// sessions deleted, since they plan time that's over. `dropped` marks it given up part-way
/// (`tend_outcome:dropped`), which the Diary and Stats count apart.
pub fn finish_writes(e: &Entry, feelings: &[String], note: Option<String>, dropped: bool) -> (Vec<Write>, String) {
    let mut w = vec![];
    let mut props = vec![];
    if !feelings.is_empty() {
        props.push((uda::FEELINGS.to_string(), Some(feelings.join(","))));
    }
    if dropped {
        props.push((uda::OUTCOME.to_string(), Some(uda::DROPPED.to_string())));
    }
    if !props.is_empty() {
        w.push(Write::Set { uuid: e.uuid, props });
    }
    if let Some(n) = note.filter(|n| !n.trim().is_empty()) {
        w.push(Write::Annotate { uuid: e.uuid, text: n });
    }
    w.push(Write::Done(e.uuid));
    w.extend(e.children.iter().map(|c| Write::Delete(c.uuid)));
    info!(entry = %e.uuid, feelings = feelings.len(), dropped, leftover = e.children.len(), "finishing an entry, deleting its open chunks and sessions");
    let verb = if dropped { "Dropped" } else { "Finished" };
    let msg = match feelings.is_empty() {
        true => format!("{verb} {}", e.title()),
        false => format!("{verb} {} – {}", e.title(), feelings.join(", ")),
    };
    (w, msg)
}

/// Whether finishing `e` now drops it, by its progress (the Finish flow can flip it).
pub fn drops(e: &Entry, types: &Types) -> bool {
    if !matches!(e.phase(), Some(Phase::InProgress | Phase::Paused)) {
        return false;
    }
    let split = types.split(e);
    let (done, total) = split.map_or((0, None), |s| done_total(e, s));
    lifecycle::drops(split, done, total)
}

/// forgelink's `+`: a list or logged entry goes in progress, with the trace this tap runs under,
/// so the dispatcher's run continues it. Until the action has run once (`tend_acted`), the
/// state is the lookup's and is cleared, so the action runs.
pub fn promote_writes(e: &Entry, acts: Option<bool>, trace: &str) -> Result<(Vec<Write>, String), String> {
    if e.done || !matches!(e.stage(), Some(Stage::List | Stage::Logged)) {
        return Err(format!("{} isn't a list item: only those promote", e.title()));
    }
    let acted = e.get(uda::ACTED).is_some();
    let clears = lifecycle::promote_clears(acted);
    let mut props = vec![(uda::STAGE.to_string(), Some("task".to_string())), (uda::TRACE.to_string(), Some(trace.to_string()))];
    if clears {
        props.extend([(uda::STATE.to_string(), None), (uda::STATUS.to_string(), None)]);
    }
    info!(entry = %e.uuid, ty = e.ty(), ?acts, acted, clears, trace, "promoted: in progress; the state is cleared only while the action has never run, so the dispatcher runs it once");
    let msg = match acts {
        _ if acted => format!("{} is in progress again", e.title()),
        Some(true) => format!("Promoted {} – the dispatcher acts on it after htpc syncs", e.title()),
        Some(false) => format!("Promoted {}", e.title()),
        None => format!("Promoted {} (no registry here to say whether anything runs)", e.title()),
    };
    Ok((vec![Write::Set { uuid: e.uuid, props }], msg))
}

/// Pause an entry in progress: off the plan, its open chunks and sessions held back with it
/// (`tend_stage:paused`, `scheduled` cleared on the entry and each of them).
pub fn pause_writes(e: &Entry) -> Result<(Vec<Write>, String), String> {
    if e.phase() != Some(Phase::InProgress) {
        return Err(format!("{} isn't in progress", e.title()));
    }
    let mut w = vec![Write::Set { uuid: e.uuid, props: vec![(uda::STAGE.to_string(), Some(Stage::Paused.to_string())), ("scheduled".to_string(), None)] }];
    w.extend(e.children.iter().map(|c| Write::Set { uuid: c.uuid, props: vec![(uda::STAGE.to_string(), Some(Stage::Paused.to_string())), ("scheduled".to_string(), None)] }));
    info!(entry = %e.uuid, children = e.children.len(), "paused: its open chunks and sessions are unscheduled and held back with it");
    let held = match e.children.len() {
        0 => String::new(),
        n => format!(" – {n} open chunks and sessions held"),
    };
    Ok((w, format!("Paused {}{held}", e.title())))
}

/// Resume a paused entry: in progress again, and its held chunks and sessions back on the plan
/// from today, each session on its next weekday and the chunks in order on theirs.
pub fn resume_writes(e: &Entry, now: DateTime<Local>) -> Result<(Vec<Write>, String), String> {
    if e.phase() != Some(Phase::Paused) {
        return Err(format!("{} isn't paused", e.title()));
    }
    let today = now.date_naive();
    let mut w = vec![Write::Set { uuid: e.uuid, props: vec![(uda::STAGE.to_string(), Some(Stage::Task.to_string()))] }];
    let mut chunks: Vec<&Child> = e.children.iter().filter(|c| c.span.is_some()).collect();
    chunks.sort_by_key(|c| c.span.map(|s| s.0));
    let chunk_days = media::days_from_text(chunks.iter().find_map(|c| c.days.as_deref()).unwrap_or("daily"));
    // Chunks in span order take the days in order, whatever order they were read in.
    let by_chunk: BTreeMap<Uuid, chrono::NaiveDate> = chunks.iter().map(|c| c.uuid).zip(media::chunk_days(today, chunks.len(), &chunk_days)).collect();
    let mut first = None;
    for c in &e.children {
        let day = match by_chunk.get(&c.uuid) {
            Some(d) => *d,
            None => media::chunk_days(today, 1, &media::days_from_text(c.days.as_deref().unwrap_or("daily")))[0],
        };
        first = first.min(Some(day)).or(Some(day));
        w.push(Write::Set { uuid: c.uuid, props: vec![(uda::STAGE.to_string(), None), ("scheduled".to_string(), Some(day_epoch(day)))] });
    }
    info!(entry = %e.uuid, chunks = chunks.len(), children = e.children.len(), first = ?first, "resumed: held chunks rescheduled from today on their weekdays");
    let next = first.map(|d| format!(" – next on {}", d.format("%a %d"))).unwrap_or_default();
    Ok((w, format!("Resumed {}{next}", e.title())))
}

/// Unmark in progress: back to the list when nothing was logged on it (its unstarted chunks
/// deleted), else paused, since it was started. The action's state stays; `tend_acted` is set
/// when there's a state, so promoting again doesn't rerun it.
pub fn unmark_writes(e: &Entry) -> Result<(Vec<Write>, String), String> {
    if e.phase() != Some(Phase::InProgress) {
        return Err(format!("{} isn't in progress", e.title()));
    }
    let to = lifecycle::unmark_to(e.started());
    if to == Stage::Paused {
        info!(entry = %e.uuid, finished = e.finished, "unmark: progress was logged on it, so it's paused rather than listed");
        let (w, msg) = pause_writes(e)?;
        return Ok((w, format!("{msg} (it was started, so paused rather than listed)")));
    }
    let mut props = vec![(uda::STAGE.to_string(), Some(Stage::List.to_string()))];
    if e.state().is_some() && e.get(uda::ACTED).is_none() {
        props.push((uda::ACTED.to_string(), Some(Utc::now().timestamp().to_string())));
    }
    let mut w = vec![Write::Set { uuid: e.uuid, props }];
    w.extend(e.children.iter().map(|c| Write::Delete(c.uuid)));
    info!(entry = %e.uuid, deleted = e.children.len(), "unmark: nothing logged, so back to the list; unstarted chunks deleted");
    Ok((w, format!("{} is back on the list", e.title())))
}

/// Read or watch a finished entry again: a new entry in progress with the work's fields (not
/// the last time's progress or feelings), linked back by `tend_previous`. The old one stays
/// finished, so the Diary keeps it. Its action runs again (to request or fetch it anew).
pub fn again_writes(e: &Entry, trace: &str) -> Result<(Vec<Write>, String), String> {
    if !e.done {
        return Err(format!("{} isn't finished", e.title()));
    }
    let uuid = Uuid::new_v4();
    let mut props: Vec<(String, String)> = e
        .props
        .iter()
        .filter(|(k, v)| (!v.is_empty() || k.starts_with("tag_")) && (k.as_str() == "description" || k.as_str() == "project" || k.starts_with("tag_") || k.as_str() == uda::TYPE || k.as_str() == uda::REF || uda::MEDIA.iter().any(|(n, _, _)| n == k)))
        .filter(|(k, _)| lifecycle::carried(k))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    props.extend([
        (uda::STAGE.to_string(), Stage::Task.to_string()),
        (uda::PREVIOUS.to_string(), e.key()),
        (uda::TRACE.to_string(), trace.to_string()),
    ]);
    info!(entry = %e.uuid, new = %uuid, fields = props.len(), trace, "again: a new entry in progress copies the work's fields and links back; the finished one stays as it is");
    Ok((vec![Write::Create { uuid, props }], format!("{} again: a new entry, in progress", e.title())))
}

/// What logging progress on `e` does first: a listed entry is promoted and a paused one
/// resumed, since starting to read or watch it means it's in progress.
pub fn start_writes(e: &Entry, acts: Option<bool>, trace: &str, now: DateTime<Local>) -> Result<Vec<Write>, String> {
    Ok(match e.phase() {
        Some(Phase::Listed) => promote_writes(e, acts, trace)?.0,
        Some(Phase::Paused) => resume_writes(e, now)?.0,
        _ => vec![],
    })
}

/// forgelink's `!`: clear the action's state so the dispatcher runs it again.
pub fn retry_writes(e: &Entry, trace: &str) -> Result<(Vec<Write>, String), String> {
    let Some(was) = e.state() else { return Err(format!("{} has no action to retry", e.title())) };
    info!(entry = %e.uuid, %was, trace, "retry: state cleared so the dispatcher runs the action again");
    let props = vec![(uda::STATE.to_string(), None), (uda::STATUS.to_string(), None), (uda::TRACE.to_string(), Some(trace.to_string()))];
    Ok((vec![Write::Set { uuid: e.uuid, props }], format!("Retrying {} (was {was})", e.title())))
}

/// The types something new can be logged as: every registry type with an area, in name order.
pub fn loggable(types: &Types) -> Vec<(String, String, Option<Split>)> {
    types.reg.listable().map(|(n, t)| (n.clone(), t.area.clone().unwrap_or_default(), t.split)).collect()
}

/// What a new entry logged ad hoc got to: nothing (all of it, finished), or where a book,
/// series, audiobook or game stopped, with the time it took.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NewLog {
    pub ty: String,
    pub area: String,
    pub split: Option<Split>,
    pub title: String,
    pub day: chrono::NaiveDate,
    /// Where it stopped: `None` is all of it, so the entry is finished.
    pub reached: Option<u32>,
    pub minutes: Option<u32>,
    pub feelings: Vec<String>,
    pub note: Option<String>,
}

/// forgelink's `J` on something new: an entry at `tend_stage:logged`, so the dispatcher runs its
/// type's `lookup` and never its action. Finished, on `day`, with its feelings, time and note;
/// or, when it stopped part-way, open at that page, episode, position or time played, with the
/// part as a finished session under it. Tagged as forgelink's own, as forgelink's `J` tags it.
pub fn new_writes(n: &NewLog, now: DateTime<Local>) -> Result<(Vec<Write>, String), String> {
    let title = n.title.trim();
    if title.is_empty() {
        return Err("The title comes first".into());
    }
    let today = now.date_naive();
    let at = tend::adhoc::moment(n.day, today);
    let project = tend::project_for(&n.area, title);
    let part = n.split.zip(n.reached);
    let uuid = Uuid::new_v4();
    let mut props = vec![
        ("description".to_string(), title.to_string()),
        ("project".to_string(), project.clone()),
        (uda::TYPE.to_string(), n.ty.clone()),
        (uda::STAGE.to_string(), Stage::Logged.to_string()),
        ("entry".to_string(), at.timestamp().to_string()),
        ("tag_forgelink".to_string(), String::new()),
    ];
    let logged = Logged { reached: None, minutes: n.minutes, feelings: n.feelings.clone(), note: None, day: None };
    let note = n.note.clone().filter(|t| !t.trim().is_empty());
    let mut w = vec![];
    match part {
        None => {
            props.extend(logged_props(&logged));
            w.push(Write::Create { uuid, props });
            w.push(Write::DoneAt { uuid, at, note });
        }
        Some((split, r)) => {
            props.push((split.fields().0.to_string(), r.to_string()));
            w.push(Write::Create { uuid, props });
            let session = Uuid::new_v4();
            let mut s = vec![
                ("description".to_string(), format!("{title}: {}", split.span(1, r))),
                ("project".to_string(), project),
                (PARENT.to_string(), format!("{TASK_URL}{uuid}")),
                (uda::FROM.to_string(), "1".to_string()),
                (uda::TO.to_string(), r.to_string()),
                ("entry".to_string(), at.timestamp().to_string()),
                ("tag_forgelink".to_string(), String::new()),
            ];
            s.extend(logged_props(&logged));
            w.push(Write::Create { uuid: session, props: s });
            w.push(Write::DoneAt { uuid: session, at, note });
        }
    }
    info!(
        ty = %n.ty, area = %n.area, day = %n.day, part = ?part.map(|p| p.1), minutes = ?n.minutes, feelings = n.feelings.len(),
        "logging something new ad hoc: logged stage, so its type's lookup runs and never its action; finished unless it stopped part-way"
    );
    let when = if n.day == today { String::new() } else { format!(" on {}", n.day.format("%a %d %b")) };
    let msg = match part {
        Some((split, r)) => format!("Logged {title}: {}{when} – it's in Lists to carry on", split.span(1, r)),
        None => format!("Logged {title}{when}"),
    };
    Ok((w, msg))
}

/// forgelink's `Y`, for the title and the area's fields: only what changed is written, an
/// empty value removes the field, and counts must be whole numbers.
pub fn edit_writes(e: &Entry, title: &str, values: &[(media::Field, String)]) -> Result<(Vec<Write>, String), String> {
    let title = title.trim();
    if title.is_empty() {
        return Err("The title can't be empty".into());
    }
    let mut props = vec![];
    if title != e.title() {
        props.push(("description".to_string(), Some(title.to_string())));
    }
    for (f, v) in values {
        let v = v.trim();
        // A minutes field takes `11h42m` or `11:42` too, and is stored as whole minutes.
        let minutes = if f.minutes && !v.is_empty() {
            Some(media::parse_length(v).ok_or_else(|| format!("{}: {v:?} isn't a time: `702`, `11h42m` or `11:42`", f.label))?.to_string())
        } else {
            None
        };
        let v = minutes.as_deref().unwrap_or(v);
        if f.count && !v.is_empty() && v.parse::<u32>().is_err() {
            return Err(format!("{}: {v:?} isn't a whole number", f.label));
        }
        if e.get(f.name).unwrap_or("") != v {
            props.push((f.name.to_string(), Some(v.to_string()).filter(|v| !v.is_empty())));
        }
    }
    if props.is_empty() {
        return Ok((vec![], "Nothing changed".into()));
    }
    info!(entry = %e.uuid, writes = props.len(), "edit: writing only what changed");
    Ok((vec![Write::Set { uuid: e.uuid, props }], format!("Saved {title}")))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn entry(props: &[(&str, &str)]) -> Entry {
        Entry {
            uuid: Uuid::new_v4(),
            props: props.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            notes: vec![],
            children: vec![],
            done: false,
            finished: 0,
        }
    }

    pub fn types() -> Types {
        Types { reg: Registry::default(), error: Some("test".into()), feelings: vec!["moved".into(), "tense".into()] }
    }

    fn book() -> Entry {
        entry(&[
            ("description", "Dune"),
            ("project", "life.reading.dune"),
            (uda::TYPE, "book"),
            (uda::STAGE, "list"),
            (uda::PAGE, "142"),
            (uda::PAGES_TOTAL, "604"),
        ])
    }

    fn at(y: i32, m: u32, d: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(y, m, d, 12, 0, 0).unwrap()
    }

    #[test]
    fn without_a_registry_area_comes_from_the_project_and_units_are_inferred() {
        let t = types();
        let b = book();
        assert_eq!(t.area(&b), "reading");
        assert_eq!(t.split(&b), Some(Split::Pages));
        assert_eq!(t.acts_on_promote("book"), None);
        let rows = listing(std::slice::from_ref(&b), &t, false);
        let text: Vec<String> = rows.iter().map(|r| r.line.to_string()).collect();
        assert!(text[0].starts_with("No registry (test)"), "{text:?}");
        assert!(text.iter().any(|l| l == "book · reading · 1 listed"), "{text:?}");
        assert!(text.iter().any(|l| l == "○ Dune  p. 142/604"), "{text:?}");
        assert_eq!(rows.iter().filter(|r| r.pick == Some(b.uuid)).count(), 1);
    }

    #[test]
    fn a_new_session_is_a_finished_child_and_moves_the_page() {
        let b = book();
        let l = Logged { reached: Some(230), minutes: Some(45), feelings: vec!["moved".into()], note: Some("The Fremen".into()), day: None };
        let (w, msg) = progress_writes(&b, Split::Pages, &Target::New, &l, at(2026, 12, 27)).unwrap();
        assert_eq!(msg, "Dune: 230/604 pages");
        let Write::Create { uuid, props } = &w[0] else { panic!("{w:?}") };
        let get = |k: &str| props.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("description"), Some("Dune: pp. 143–230"));
        assert_eq!(get(uda::FROM), Some("143"));
        assert_eq!(get(uda::TO), Some("230"));
        assert_eq!(get(uda::MINUTES), Some("45"));
        assert_eq!(get(uda::FEELINGS), Some("moved"));
        assert_eq!(get(PARENT).map(str::to_string), Some(b.key()));
        assert_eq!(get("project"), Some("life.reading.dune"));
        assert_eq!(w[1], Write::Annotate { uuid: *uuid, text: "The Fremen".into() });
        assert_eq!(w[2], Write::Done(*uuid));
        assert_eq!(w[3], Write::Set { uuid: b.uuid, props: vec![("page".into(), Some("230".into()))] });
    }

    #[test]
    fn an_open_session_finishes_and_makes_the_next_on_its_weekday() {
        let mut b = book();
        let s = Child { uuid: Uuid::new_v4(), title: "Read Dune".into(), span: None, days: Some("sat,sun".into()), scheduled: None, tags: vec!["tag_forgelink".into()] };
        b.children.push(s.clone());
        assert_eq!(target(&b), Target::Session(s.clone()));
        // Sunday 27 Dec 2026: the next weekend day after today is Saturday 2 Jan.
        let (w, msg) = progress_writes(&b, Split::Pages, &Target::Session(s.clone()), &Logged { reached: Some(200), ..Default::default() }, at(2026, 12, 27)).unwrap();
        assert_eq!(msg, "Dune: 200/604 pages – next session Sat 02");
        assert!(matches!(&w[0], Write::Set { uuid, .. } if *uuid == s.uuid));
        assert_eq!(w[1], Write::Done(s.uuid));
        let Write::Create { props, .. } = &w[2] else { panic!("{w:?}") };
        assert!(props.contains(&("description".into(), "Read Dune".into())));
        assert!(props.contains(&(uda::DAYS.into(), "sat,sun".into())));
        assert!(props.contains(&("tag_forgelink".into(), String::new())));
        let day = chrono::NaiveDate::from_ymd_opt(2027, 1, 2).unwrap();
        assert!(props.contains(&("scheduled".into(), day_epoch(day))));
        // Reaching the end makes no next session.
        let (w, msg) = progress_writes(&b, Split::Pages, &Target::Session(s), &Logged { reached: Some(604), ..Default::default() }, at(2026, 12, 27)).unwrap();
        assert_eq!(msg, "Dune: the end – Finish it when you're done");
        assert!(!w.iter().any(|w| matches!(w, Write::Create { .. })));
    }

    #[test]
    fn a_chunk_moves_progress_only_forward() {
        let mut b = book();
        let c = Child { uuid: Uuid::new_v4(), title: "Dune: pp. 101–140".into(), span: Some((101, 140)), days: None, scheduled: None, tags: vec![] };
        b.children.push(c.clone());
        let (w, msg) = progress_writes(&b, Split::Pages, &Target::Chunk(c.clone()), &Logged::default(), at(2026, 12, 27)).unwrap();
        assert_eq!(w, vec![Write::Done(c.uuid)]);
        assert_eq!(msg, "Dune: 142/604 pages");
    }

    #[test]
    fn a_game_session_adds_minutes_played() {
        let g = entry(&[("description", "Hades"), ("project", "life.playing.hades"), (uda::TYPE, "game"), (uda::STAGE, "task"), (uda::PLAYED, "300")]);
        let (w, msg) = progress_writes(&g, Split::Time, &Target::New, &Logged { reached: Some(390), minutes: Some(90), ..Default::default() }, at(2026, 12, 27)).unwrap();
        assert_eq!(msg, "Hades: 6h30m played");
        let Write::Create { props, .. } = &w[0] else { panic!("{w:?}") };
        assert!(props.contains(&("description".into(), "Hades: 1h30m".into())));
        assert_eq!(w.last(), Some(&Write::Set { uuid: g.uuid, props: vec![("played".into(), Some("390".into()))] }));
    }

    #[test]
    fn finish_promote_retry_and_edit() {
        let mut b = book();
        let c = Child { uuid: Uuid::new_v4(), title: "Read Dune".into(), span: None, days: Some("daily".into()), scheduled: None, tags: vec![] };
        b.children.push(c.clone());
        let (w, msg) = finish_writes(&b, &["moved".into()], Some("Loved it".into()), false);
        assert_eq!(msg, "Finished Dune – moved");
        assert_eq!(w[1], Write::Annotate { uuid: b.uuid, text: "Loved it".into() });
        assert_eq!(&w[2..], &[Write::Done(b.uuid), Write::Delete(c.uuid)]);

        let (w, _) = promote_writes(&b, Some(true), "abcd1234").unwrap();
        assert_eq!(
            w,
            vec![Write::Set { uuid: b.uuid, props: vec![("tend_stage".into(), Some("task".into())), ("tend_trace".into(), Some("abcd1234".into())), ("tend_state".into(), None), ("tend_status".into(), None)] }],
            "never acted: the lookup's state is cleared so the action runs"
        );
        assert!(retry_writes(&b, "x").is_err());
        b.props.insert(uda::STAGE.into(), "task".into());
        assert!(promote_writes(&b, None, "x").is_err());
        b.props.insert(uda::STATE.into(), "failed".into());
        let (w, msg) = retry_writes(&b, "x").unwrap();
        assert_eq!(msg, "Retrying Dune (was failed)");
        assert!(matches!(&w[0], Write::Set { props, .. } if props[0] == ("tend_state".into(), None)));

        let f = media::fields_for("reading", Some(Split::Pages));
        let vals: Vec<_> = f.iter().map(|f| (*f, b.get(f.name).unwrap_or("").to_string())).collect();
        assert_eq!(edit_writes(&b, "Dune", &vals).unwrap().1, "Nothing changed");
        let mut vals2 = vals.clone();
        vals2[2].1 = "150".into(); // page
        vals2[0].1 = "Frank Herbert".into(); // author
        let (w, _) = edit_writes(&b, "Dune ", &vals2).unwrap();
        assert_eq!(w, vec![Write::Set { uuid: b.uuid, props: vec![("author".into(), Some("Frank Herbert".into())), ("page".into(), Some("150".into()))] }]);
        vals2[2].1 = "ten".into();
        assert_eq!(edit_writes(&b, "Dune", &vals2).unwrap_err(), "page: \"ten\" isn't a whole number");
        vals2[2].1 = String::new();
        let (w, _) = edit_writes(&b, "Dune", &vals2).unwrap();
        assert!(matches!(&w[0], Write::Set { props, .. } if props.contains(&("page".into(), None))));

        // An audiobook's length takes a time and is stored as minutes.
        let a = entry(&[("description", "Project Hail Mary"), ("tend_type", "audiobook")]);
        let f = media::fields_for("reading", Some(Split::Listen));
        let mut vals: Vec<_> = f.iter().map(|f| (*f, String::new())).collect();
        let at = f.iter().position(|f| f.name == "length").unwrap();
        vals[at].1 = "16h10m".into();
        let (w, _) = edit_writes(&a, "Project Hail Mary", &vals).unwrap();
        assert_eq!(w, vec![Write::Set { uuid: a.uuid, props: vec![("length".into(), Some("970".into()))] }]);
        vals[at].1 = "soon".into();
        assert!(edit_writes(&a, "Project Hail Mary", &vals).unwrap_err().contains("isn't a time"));
    }

    fn child(title: &str, span: Option<(u32, u32)>, days: Option<&str>) -> Child {
        Child { uuid: Uuid::new_v4(), title: title.into(), span, days: days.map(str::to_string), scheduled: None, tags: vec![] }
    }

    fn set_of(w: &Write) -> (Uuid, Vec<(String, Option<String>)>) {
        match w {
            Write::Set { uuid, props } => (*uuid, props.clone()),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn lists_group_by_phase_and_done_shows_on_request() {
        let t = types();
        let mut listed = book();
        listed.props.insert("description".into(), "Anathem".into());
        let mut reading = book();
        reading.props.insert(uda::STAGE.into(), "task".into());
        reading.props.insert(uda::STATE.into(), "done".into());
        let mut promoted = book();
        promoted.props.insert("description".into(), "Emma".into());
        promoted.props.insert(uda::STAGE.into(), "task".into());
        promoted.props.remove(uda::PAGE);
        let mut paused = book();
        paused.props.insert("description".into(), "Middlemarch".into());
        paused.props.insert(uda::STAGE.into(), "paused".into());
        let mut dropped = book();
        dropped.props.insert("description".into(), "Ulysses".into());
        dropped.props.insert(uda::STAGE.into(), "task".into());
        dropped.props.insert(uda::OUTCOME.into(), "dropped".into());
        dropped.done = true;
        let all = [listed, reading, promoted, paused, dropped];
        let text = |done| listing(&all, &t, done).iter().map(|r| r.line.to_string()).collect::<Vec<_>>();
        let open = text(false);
        assert_eq!(
            &open[2..],
            ["book · reading · 1 in progress · 1 not begun · 1 paused · 1 listed", "▸ Dune  p. 142/604  done", "▹ Emma  p. 0/604  waiting for the dispatcher", "‖ Middlemarch  p. 142/604", "○ Anathem  p. 142/604"]
        );
        let with_done = text(true);
        assert_eq!(with_done[2], "book · reading · 1 in progress · 1 not begun · 1 paused · 1 listed · 1 dropped");
        assert_eq!(with_done.last().unwrap(), "✗ Ulysses  p. 142/604");
        assert_eq!(summary(&all, &t, false), "Lists · 1 in progress · 1 not begun · 1 paused · 1 listed");
    }

    #[test]
    fn pause_holds_chunks_and_resume_puts_them_back_from_today() {
        let mut b = book();
        b.props.insert(uda::STAGE.into(), "task".into());
        let c1 = child("Dune: pp. 143–200", Some((143, 200)), Some("sat,sun"));
        let c2 = child("Dune: pp. 201–260", Some((201, 260)), Some("sat,sun"));
        b.children = vec![c2.clone(), c1.clone()];
        let (w, msg) = pause_writes(&b).unwrap();
        assert_eq!(msg, "Paused Dune – 2 open chunks and sessions held");
        assert_eq!(set_of(&w[0]).1, vec![(uda::STAGE.to_string(), Some("paused".to_string())), ("scheduled".to_string(), None)]);
        assert_eq!(set_of(&w[1]).1, vec![(uda::STAGE.to_string(), Some("paused".to_string())), ("scheduled".to_string(), None)]);
        assert!(resume_writes(&b, at(2026, 12, 27)).is_err(), "not paused");

        b.props.insert(uda::STAGE.into(), "paused".into());
        assert!(pause_writes(&b).is_err());
        // Sunday 27 Dec: the chunks go on Sun 27, then Sat 2 Jan, in span order.
        let (w, msg) = resume_writes(&b, at(2026, 12, 27)).unwrap();
        assert_eq!(msg, "Resumed Dune – next on Sun 27");
        assert_eq!(set_of(&w[0]).1, vec![(uda::STAGE.to_string(), Some("task".to_string()))]);
        let day = |y, m, d| Some(day_epoch(chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap()));
        let sched = |u: Uuid| w.iter().map(set_of).find(|(id, _)| *id == u).unwrap().1;
        assert_eq!(sched(c1.uuid), vec![(uda::STAGE.to_string(), None), ("scheduled".to_string(), day(2026, 12, 27))]);
        assert_eq!(sched(c2.uuid)[1], ("scheduled".to_string(), day(2027, 1, 2)));
    }

    #[test]
    fn unmark_lists_an_unstarted_entry_and_pauses_a_started_one() {
        let mut b = book();
        b.props.remove(uda::PAGE);
        b.props.insert(uda::STAGE.into(), "task".into());
        b.props.insert(uda::STATE.into(), "requested".into());
        let c = child("Read Dune", None, Some("daily"));
        b.children.push(c.clone());
        let (w, msg) = unmark_writes(&b).unwrap();
        assert_eq!(msg, "Dune is back on the list");
        let (_, props) = set_of(&w[0]);
        assert_eq!(props[0], (uda::STAGE.to_string(), Some("list".to_string())));
        assert_eq!(props[1].0, uda::ACTED, "the action's state stays, and promoting again keeps it");
        assert_eq!(w[1], Write::Delete(c.uuid));

        b.finished = 1;
        let (w, msg) = unmark_writes(&b).unwrap();
        assert!(msg.starts_with("Paused Dune") && msg.ends_with("(it was started, so paused rather than listed)"), "{msg}");
        assert_eq!(set_of(&w[0]).1[0], (uda::STAGE.to_string(), Some("paused".to_string())));

        // Back on the list with tend_acted set, promoting keeps the action's state.
        b.props.insert(uda::STAGE.into(), "list".into());
        b.props.insert(uda::ACTED.into(), "1798000000".into());
        let (w, msg) = promote_writes(&b, Some(true), "t").unwrap();
        assert_eq!(msg, "Dune is in progress again");
        assert_eq!(set_of(&w[0]).1.len(), 2, "stage and trace only");
    }

    #[test]
    fn finishing_short_of_the_end_drops_and_again_makes_a_new_entry() {
        let t = types();
        let mut b = book();
        b.props.insert(uda::STAGE.into(), "task".into());
        assert!(drops(&b, &t), "p. 142 of 604");
        let (w, msg) = finish_writes(&b, &[], None, true);
        assert_eq!(msg, "Dropped Dune");
        assert_eq!(set_of(&w[0]).1, vec![(uda::OUTCOME.to_string(), Some("dropped".to_string()))]);
        b.props.insert(uda::PAGE.into(), "604".into());
        assert!(!drops(&b, &t));

        assert!(again_writes(&b, "t").is_err(), "still open");
        b.done = true;
        b.props.insert(uda::FEELINGS.into(), "moved".into());
        b.props.insert("tag_forgelink".into(), String::new());
        b.props.insert("end".into(), "1798000000".into());
        let (w, msg) = again_writes(&b, "t").unwrap();
        assert_eq!(msg, "Dune again: a new entry, in progress");
        let Write::Create { uuid, props } = &w[0] else { panic!("{w:?}") };
        assert_ne!(*uuid, b.uuid);
        let get = |k: &str| props.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("description"), Some("Dune"));
        assert_eq!(get(uda::PAGES_TOTAL), Some("604"));
        assert_eq!(get(uda::STAGE), Some("task"));
        assert_eq!(get(uda::PREVIOUS).map(str::to_string), Some(b.key()));
        assert_eq!(get(uda::PAGE), None, "progress starts over");
        assert_eq!(get(uda::FEELINGS), None);
        assert_eq!(get("end"), None);
        assert_eq!(get("tag_forgelink"), Some(""), "tags carried");
    }
}
