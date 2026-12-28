//! The Lists view's data, and what each action on an entry writes.
//!
//! An entry is an open task with a `tend_type` at stage `list`, `task` or `logged`, as forgelink's
//! Lists pane reads them. Its chunks and open sessions are open tasks whose `forgeparent` is the
//! entry's forgelink key (`task:<uuid>`) and which carry a span (`tend_from`, `tend_to`) or
//! weekdays (`tend_days`).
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
use tend::{Registry, Split, Stage, State, TaskType, media, uda};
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
            (None, _) if self.stage() == Some(Stage::Task) => "waiting for the dispatcher".into(),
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
/// (empty ones too), list items before the rest, alphabetical within each.
pub fn by_type<'a>(entries: &'a [Entry], types: &Types) -> BTreeMap<String, Vec<&'a Entry>> {
    let mut map: BTreeMap<String, Vec<&Entry>> = BTreeMap::new();
    for (name, _) in types.reg.listable() {
        map.entry(name.clone()).or_default();
    }
    for e in entries.iter().filter(|e| types.listable(e.ty())) {
        map.entry(e.ty().to_string()).or_default().push(e);
    }
    for v in map.values_mut() {
        v.sort_by(|a, b| {
            let rank = |e: &Entry| e.stage() != Some(Stage::List);
            rank(a).cmp(&rank(b)).then_with(|| a.title().to_lowercase().cmp(&b.title().to_lowercase()))
        });
    }
    map
}

/// `Lists · 12 listed · 3 in progress · 1 failed`.
pub fn summary(entries: &[Entry], types: &Types) -> String {
    let all: Vec<&Entry> = by_type(entries, types).into_values().flatten().collect();
    let listed = all.iter().filter(|e| e.stage() == Some(Stage::List)).count();
    let failed = all.iter().filter(|e| e.state() == Some(State::Failed)).count();
    let failed = if failed > 0 { format!(" · {failed} failed") } else { String::new() };
    format!("Lists · {listed} listed · {} in progress{failed}", all.len() - listed)
}

pub fn progress(e: &Entry, types: &Types) -> String {
    match media::progress(&types.area(e), |k| e.get(k).map(str::to_string)) {
        Some(p) => format!("  {p}"),
        None => String::new(),
    }
}

pub fn listing(entries: &[Entry], types: &Types) -> Vec<Row> {
    let mut rows = vec![];
    if let Some(err) = &types.error {
        rows.push(Row { line: Line::styled(format!("No registry ({err}): areas from projects, units inferred"), dim()), pick: None });
    }
    let groups = by_type(entries, types);
    if groups.is_empty() {
        rows.push(Row { line: Line::styled("Nothing listed in this replica yet.", dim()), pick: None });
    }
    for (ty, list) in groups {
        if !rows.is_empty() {
            rows.push(Row { line: Line::default(), pick: None });
        }
        let listed = list.iter().filter(|e| e.stage() == Some(Stage::List)).count();
        let area = match types.def(&ty) {
            Some(d) => d.area.clone().unwrap_or_default(),
            None => list.first().map(|e| types.area(e)).unwrap_or_default(),
        };
        rows.push(Row {
            line: Line::from(vec![
                Span::styled(ty.clone(), Style::new().fg(palette::tui::accent())),
                Span::styled(format!(" · {area} · {listed} listed · {} in progress", list.len() - listed), dim()),
            ]),
            pick: None,
        });
        for e in list {
            let mut spans = if e.stage() == Some(Stage::List) {
                vec![Span::styled("○ ", dim()), Span::raw(e.title().to_string()), Span::styled(progress(e, types), dim())]
            } else {
                vec![Span::styled("▸ ", state_style(e.state())), Span::raw(e.title().to_string()), Span::styled(progress(e, types), dim())]
            };
            let badge = e.badge();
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
    let stage = e.stage().map(|s| s.to_string()).unwrap_or_default();
    out.push(Line::styled(format!("{} · {area} · {stage} · progress in {split}", e.ty()), dim()));
    if types.def(e.ty()).is_none() {
        out.push(Line::styled("type not in this phone's registry", dim()));
    }
    let badge = e.badge();
    if !badge.is_empty() {
        out.push(Line::styled(badge, state_style(e.state())));
    }
    out.push(Line::default());
    let area_fields = media::fields(&area);
    let minutes = |k: &str, v: &str| match (k, whole(Some(v))) {
        (uda::PLAYED | uda::LENGTH, Some(m)) => format!("{v} ({})", tend::registry::minutes(m)),
        _ => v.to_string(),
    };
    for f in area_fields {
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
    for (name, l) in [(uda::REF, "ref"), (uda::FILE, "file"), (uda::DAYS, "days"), (uda::TRACE, "trace")] {
        if let Some(v) = e.get(name) {
            out.push(Line::from(vec![label(l), Span::raw(v.to_string())]));
        }
    }
    if let Some(p) = e.get("project") {
        out.push(Line::from(vec![label("project"), Span::raw(p.to_string())]));
    }
    if let Some(t) = e.get("entry").and_then(epoch) {
        out.push(Line::from(vec![label("added"), Span::raw(local(t))]));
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
        return format!("{}: {} played{of}. How long this time, and a note? `1h30m Beat the second boss`", e.title(), tend::registry::minutes(done));
    }
    let of = total.map(|t| format!(" of {t}")).unwrap_or_default();
    format!("{}: you were on {} {done}{of}. Where did you stop? `230`, or with the time `230 45m`", e.title(), split.place())
}

/// What a session or chunk logged: where it stopped (not for a chunk, whose span says), time,
/// feelings and note.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Logged {
    pub reached: Option<u32>,
    pub minutes: Option<u32>,
    pub feelings: Vec<String>,
    pub note: Option<String>,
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
    let note = |uuid: Uuid, w: &mut Vec<Write>| {
        if let Some(n) = l.note.clone().filter(|n| !n.trim().is_empty()) {
            w.push(Write::Annotate { uuid, text: n });
        }
    };
    if let Target::Chunk(c) = target {
        let (_, to) = c.span.ok_or("This chunk has no span")?;
        let props = logged_props(l);
        if !props.is_empty() {
            w.push(Write::Set { uuid: c.uuid, props: some(props) });
        }
        note(c.uuid, &mut w);
        w.push(Write::Done(c.uuid));
        if to > done {
            w.push(Write::Set { uuid: e.uuid, props: vec![(field.to_string(), Some(to.to_string()))] });
        }
        info!(entry = %e.uuid, chunk = %c.uuid, to, done, moved = to > done, "finishing the earliest open chunk; progress only moves forward");
        let msg = match total {
            Some(t) if to >= t => format!("{}: all {t} {} – Finish it when you're done", e.title(), split.noun()),
            Some(t) => format!("{}: {}/{t} {}", e.title(), to.max(done), split.noun()),
            None => format!("{}: {} {}", e.title(), to.max(done), split.noun()),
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
            note(s.uuid, &mut w);
            w.push(Write::Done(s.uuid));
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
            note(uuid, &mut w);
            w.push(Write::Done(uuid));
        }
        Target::Chunk(_) => unreachable!("handled above"),
    }
    w.push(Write::Set { uuid: e.uuid, props: vec![(field.to_string(), Some(reached.to_string()))] });
    info!(entry = %e.uuid, from, reached, minutes = ?l.minutes, ended, next = ?next_day, session = matches!(target, Target::Session(_)), "logging a session: it covers from the one after the entry's last up to where it stopped");
    let next = next_day.map(|d| format!(" – next session {}", d.format("%a %d"))).unwrap_or_default();
    let msg = match (split, total) {
        (Split::Time, t) => format!("{}: {} played{}{next}", e.title(), tend::registry::minutes(reached), t.map(|t| format!(" of ~{}", tend::registry::minutes(t))).unwrap_or_default()),
        _ if ended => format!("{}: the end – Finish it when you're done", e.title()),
        (_, Some(t)) => format!("{}: {reached}/{t} {}{next}", e.title(), split.noun()),
        (_, None) => format!("{}: {} {reached}{next}", e.title(), split.place()),
    };
    Ok((w, msg))
}

/// forgelink's `d` on an entry: feelings and the note on it, done, and its open chunks and
/// sessions deleted, since they plan time that's over.
pub fn finish_writes(e: &Entry, feelings: &[String], note: Option<String>) -> (Vec<Write>, String) {
    let mut w = vec![];
    if !feelings.is_empty() {
        w.push(Write::Set { uuid: e.uuid, props: vec![(uda::FEELINGS.to_string(), Some(feelings.join(",")))] });
    }
    if let Some(n) = note.filter(|n| !n.trim().is_empty()) {
        w.push(Write::Annotate { uuid: e.uuid, text: n });
    }
    w.push(Write::Done(e.uuid));
    w.extend(e.children.iter().map(|c| Write::Delete(c.uuid)));
    info!(entry = %e.uuid, feelings = feelings.len(), leftover = e.children.len(), "finishing an entry, deleting its open chunks and sessions");
    let msg = match feelings.is_empty() {
        true => format!("Finished {}", e.title()),
        false => format!("Finished {} – {}", e.title(), feelings.join(", ")),
    };
    (w, msg)
}

/// forgelink's `+`: a list or logged entry becomes a task, with the trace this tap runs under,
/// so the dispatcher's run continues it. A logged entry's lookup state is cleared so the
/// action runs.
pub fn promote_writes(e: &Entry, acts: Option<bool>, trace: &str) -> Result<(Vec<Write>, String), String> {
    let logged = e.stage() == Some(Stage::Logged);
    if e.stage() != Some(Stage::List) && !logged {
        return Err(format!("{} isn't a list item: only those promote", e.title()));
    }
    let mut props = vec![(uda::STAGE.to_string(), Some("task".to_string())), (uda::TRACE.to_string(), Some(trace.to_string()))];
    if logged {
        props.extend([(uda::STATE.to_string(), None), (uda::STATUS.to_string(), None)]);
    }
    info!(entry = %e.uuid, ty = e.ty(), ?acts, logged, trace, "promoted: the dispatcher on htpc acts on it after the next sync if its type runs on promote");
    let msg = match acts {
        Some(true) => format!("Promoted {} – the dispatcher acts on it after htpc syncs", e.title()),
        Some(false) => format!("Promoted {}", e.title()),
        None => format!("Promoted {} (no registry here to say whether anything runs)", e.title()),
    };
    Ok((vec![Write::Set { uuid: e.uuid, props }], msg))
}

/// forgelink's `!`: clear the action's state so the dispatcher runs it again.
pub fn retry_writes(e: &Entry, trace: &str) -> Result<(Vec<Write>, String), String> {
    let Some(was) = e.state() else { return Err(format!("{} has no action to retry", e.title())) };
    info!(entry = %e.uuid, %was, trace, "retry: state cleared so the dispatcher runs the action again");
    let props = vec![(uda::STATE.to_string(), None), (uda::STATUS.to_string(), None), (uda::TRACE.to_string(), Some(trace.to_string()))];
    Ok((vec![Write::Set { uuid: e.uuid, props }], format!("Retrying {} (was {was})", e.title())))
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
        let rows = listing(std::slice::from_ref(&b), &t);
        let text: Vec<String> = rows.iter().map(|r| r.line.to_string()).collect();
        assert!(text[0].starts_with("No registry (test)"), "{text:?}");
        assert!(text.iter().any(|l| l == "book · reading · 1 listed · 0 in progress"), "{text:?}");
        assert!(text.iter().any(|l| l == "○ Dune  p. 142/604"), "{text:?}");
        assert_eq!(rows.iter().filter(|r| r.pick == Some(b.uuid)).count(), 1);
    }

    #[test]
    fn a_new_session_is_a_finished_child_and_moves_the_page() {
        let b = book();
        let l = Logged { reached: Some(230), minutes: Some(45), feelings: vec!["moved".into()], note: Some("The Fremen".into()) };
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
        let (w, msg) = finish_writes(&b, &["moved".into()], Some("Loved it".into()));
        assert_eq!(msg, "Finished Dune – moved");
        assert_eq!(w[1], Write::Annotate { uuid: b.uuid, text: "Loved it".into() });
        assert_eq!(&w[2..], &[Write::Done(b.uuid), Write::Delete(c.uuid)]);

        let (w, _) = promote_writes(&b, Some(true), "abcd1234").unwrap();
        assert_eq!(w, vec![Write::Set { uuid: b.uuid, props: vec![("tend_stage".into(), Some("task".into())), ("tend_trace".into(), Some("abcd1234".into()))] }]);
        assert!(retry_writes(&b, "x").is_err());
        b.props.insert(uda::STAGE.into(), "task".into());
        assert!(promote_writes(&b, None, "x").is_err());
        b.props.insert(uda::STATE.into(), "failed".into());
        let (w, msg) = retry_writes(&b, "x").unwrap();
        assert_eq!(msg, "Retrying Dune (was failed)");
        assert!(matches!(&w[0], Write::Set { props, .. } if props[0] == ("tend_state".into(), None)));

        let f = media::fields("reading");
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
    }
}
