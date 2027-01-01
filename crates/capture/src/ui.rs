//! The screen, top to bottom: a status line (this replica's unsynced changes and the last sync),
//! the current view, and a message line. The views:
//!
//! - Inbox: the note being typed, a row of buttons, and this replica's inbox, newest first.
//! - Lists: every list entry by type, as forgelink's Lists pane shows them: in progress (`▸`),
//!   paused (`‖`) and listed (`○`), and with Done on, finished (`✓`) and dropped (`✗`). A tap
//!   opens one.
//! - Detail: one entry's fields, open chunks and sessions, overview and notes, with the actions
//!   its phase allows: Log (progress; it promotes a listed entry and resumes a paused one),
//!   Promote, Pause, Resume, Unmark, Finish (Drop, when short of the end), Again, Retry, Edit.
//! - Log: where you stopped, then feelings, then a note, as forgelink's `d` asks them. Finishing
//!   asks feelings and a note, with a button to flip between finished and dropped.
//! - Edit: the title and the area's fields, one per row.
//! - Log new: forgelink's `J` on something new. The type, then the title with a day after `@` if
//!   it wasn't today, then where it stopped (empty when finished), then feelings and a note.
//!
//! The Flow view takes taps too: flowmap's [`flowmap::FlowView::handle_mouse`], with its footer's
//! Back closing it.
//!
//! Everything is a tap (Termux sends touches as mouse events), and text comes from the on-screen
//! keyboard. Taps hit-test against the rectangles drawn last frame. With a keyboard, n/e (or the
//! arrows) move, i or Enter opens, h or Esc goes back, as in the other Colemak TUIs.

use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

use color_eyre::eyre::Result;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use palette::tui::chrome;
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Paragraph, Wrap},
};
use tend::{Split, lifecycle::Phase, media};

use crate::{
    lists::{self, Entry, Logged, Target, Types, Write},
    store::{Config, Note, Store},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Button {
    Save,
    Sync,
    Flow,
    Quit,
    Delete,
    Lists,
    Inbox,
    Back,
    Log,
    Finish,
    Drop,
    Promote,
    Pause,
    Resume,
    Unmark,
    Again,
    Retry,
    Edit,
    Next,
    Cancel,
    ShowDone,
    HideDone,
    /// Lists: log something new, watched, read, heard or played ad hoc.
    LogNew,
    /// In the finish flow: record it as dropped instead, or as finished instead.
    AsDropped,
    AsFinished,
}

impl Button {
    fn label(self, confirming: bool) -> &'static str {
        match self {
            Button::Save => "Save",
            Button::Sync => "Sync",
            Button::Flow => "Flow",
            Button::Quit => "Quit",
            Button::Delete if confirming => "Delete?",
            Button::Delete => "Delete",
            Button::Lists => "Lists",
            Button::Inbox => "Inbox",
            Button::Back => "Back",
            Button::Log => "Log",
            Button::Finish => "Finish",
            Button::Drop => "Drop",
            Button::Promote if confirming => "Promote?",
            Button::Promote => "Promote",
            Button::Pause => "Pause",
            Button::Resume => "Resume",
            Button::Unmark if confirming => "Unmark?",
            Button::Unmark => "Unmark",
            Button::Again if confirming => "Again?",
            Button::Again => "Again",
            Button::ShowDone => "Show done",
            Button::LogNew => "Log new",
            Button::HideDone => "Hide done",
            Button::AsDropped => "As dropped",
            Button::AsFinished => "As finished",
            Button::Retry => "Retry",
            Button::Edit => "Edit",
            Button::Next => "Next",
            Button::Cancel => "Cancel",
        }
    }

    fn color(self) -> Color {
        match self {
            Button::Save | Button::Next | Button::Log | Button::LogNew | Button::Resume => palette::tui::ok(),
            Button::Delete | Button::Drop => palette::tui::error(),
            Button::Promote | Button::Finish | Button::Again => palette::tui::accent(),
            Button::Pause | Button::Unmark => palette::tui::warn(),
            Button::Lists | Button::Inbox => palette::tui::info(),
            _ => palette::tui::subtle(),
        }
    }

    /// Buttons that act on a second tap, so a stray touch does nothing.
    fn confirms(self) -> bool {
        matches!(self, Button::Delete | Button::Promote | Button::Unmark | Button::Again)
    }
}

/// What a tap at a point hits.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Tap {
    Button(Button),
    Note(usize),
    Entry(uuid::Uuid),
    Feeling(usize),
    Field(usize),
    /// Log new's type choices.
    Type(usize),
    /// A tap on the detail's upper or lower half pages it up or down.
    Page(i16),
}

enum SyncState {
    Never,
    Running,
    Ok { at: chrono::DateTime<chrono::Local>, sent: usize },
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Reached,
    Feelings,
    Note,
}

#[derive(Clone, Debug)]
enum LogKind {
    Progress { split: Split, target: Target },
    /// Finishing the entry; `dropped` records it as given up part-way.
    Finish { dropped: bool },
}

#[derive(Clone, Debug)]
struct LogFlow {
    entry: uuid::Uuid,
    kind: LogKind,
    step: Step,
    input: String,
    logged: Logged,
    picked: Vec<bool>,
    cursor: usize,
    offset: usize,
}

impl LogFlow {
    /// A timed session's line already held its note, so there's no note step.
    fn note_given(&self) -> bool {
        matches!(&self.kind, LogKind::Progress { split: Split::Time, target } if !matches!(target, Target::Chunk(_)))
    }
}

#[derive(Clone, Debug)]
struct EditForm {
    entry: uuid::Uuid,
    title: String,
    values: Vec<(media::Field, String)>,
    /// 0 is the title, then the fields.
    focus: usize,
    offset: usize,
}

/// Log new's steps, in order; where-it-stopped only for a type that counts something.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NewStep {
    Type,
    Title,
    Reached,
    Feelings,
    Note,
}

#[derive(Clone, Debug)]
struct NewFlow {
    step: NewStep,
    /// (type, area, unit) for each type that can be logged.
    choices: Vec<(String, String, Option<Split>)>,
    pick: usize,
    pick_offset: usize,
    log: lists::NewLog,
    input: String,
    picked: Vec<bool>,
    cursor: usize,
    offset: usize,
}

enum Mode {
    Inbox,
    Lists,
    Detail(uuid::Uuid),
    Log(LogFlow),
    Edit(EditForm),
    New(NewFlow),
}

struct Ui {
    mode: Mode,
    input: String,
    notes: Vec<Note>,
    cursor: Option<usize>,
    offset: usize,
    entries: Vec<Entry>,
    types: Types,
    /// The Lists cursor, as a row index (header rows are skipped), and its scroll offset.
    list_row: usize,
    list_offset: usize,
    /// Lists shows finished and dropped entries too.
    show_done: bool,
    detail_scroll: u16,
    unsynced: usize,
    sync: SyncState,
    /// A button that acts on its second tap, after its first.
    confirm: Option<Button>,
    flow_open: bool,
    taps: Vec<(Rect, Tap)>,
    message: String,
}

impl Ui {
    fn new(types: Types) -> Self {
        Ui {
            mode: Mode::Inbox,
            input: String::new(),
            notes: vec![],
            cursor: None,
            offset: 0,
            entries: vec![],
            types,
            list_row: 0,
            list_offset: 0,
            show_done: false,
            detail_scroll: 0,
            unsynced: 0,
            sync: SyncState::Never,
            confirm: None,
            flow_open: false,
            taps: vec![],
            message: String::new(),
        }
    }

    fn entry(&self, uuid: uuid::Uuid) -> Option<&Entry> {
        self.entries.iter().find(|e| e.uuid == uuid)
    }

    /// The text the keyboard types into in this view, if any.
    fn input_mut(&mut self) -> Option<&mut String> {
        match &mut self.mode {
            Mode::Inbox => Some(&mut self.input),
            Mode::Log(f) if f.step != Step::Feelings => Some(&mut f.input),
            Mode::Edit(f) => Some(if f.focus == 0 { &mut f.title } else { &mut f.values[f.focus - 1].1 }),
            Mode::New(f) if matches!(f.step, NewStep::Title | NewStep::Reached | NewStep::Note) => Some(&mut f.input),
            _ => None,
        }
    }

    fn buttons(&self) -> Vec<Button> {
        match &self.mode {
            Mode::Inbox => {
                let mut b = vec![Button::Save, Button::Lists, Button::Sync, Button::Flow, Button::Quit];
                if self.cursor.is_some() {
                    b.push(Button::Delete);
                }
                b
            }
            Mode::Lists => vec![Button::Inbox, Button::LogNew, if self.show_done { Button::HideDone } else { Button::ShowDone }, Button::Sync, Button::Flow, Button::Quit],
            Mode::Detail(u) => {
                let mut b = vec![Button::Back];
                if let Some(e) = self.entry(*u) {
                    let phase = e.phase();
                    let finish = if lists::drops(e, &self.types) { Button::Drop } else { Button::Finish };
                    let log = self.types.split(e).is_some().then_some(Button::Log);
                    match phase {
                        Some(Phase::Listed) => b.extend(log.into_iter().chain([Button::Promote, Button::Finish])),
                        Some(Phase::InProgress) => b.extend(log.into_iter().chain([finish, Button::Pause, Button::Unmark])),
                        Some(Phase::Paused) => b.extend([Button::Resume].into_iter().chain(log).chain([finish])),
                        Some(Phase::Finished | Phase::Dropped) => b.push(Button::Again),
                        None => {}
                    }
                    if !e.done && e.state().is_some() {
                        b.push(Button::Retry);
                    }
                    b.push(Button::Edit);
                }
                b
            }
            Mode::Log(f) => {
                let last = f.step == Step::Note || (f.step == Step::Feelings && f.note_given());
                let mut b = vec![if last { Button::Save } else { Button::Next }, Button::Cancel];
                if let LogKind::Finish { dropped } = f.kind {
                    b.push(if dropped { Button::AsFinished } else { Button::AsDropped });
                }
                b
            }
            Mode::Edit(_) => vec![Button::Save, Button::Cancel],
            Mode::New(f) => vec![if f.step == NewStep::Note { Button::Save } else { Button::Next }, Button::Cancel],
        }
    }
}

fn new_trace() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..8].to_string()
}

pub fn run(cfg: Config, flow: flowmap::Flow) -> Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let dir = cfg.data_dir();
    let mut store = rt.block_on(Store::open(&dir))?;
    let (tx, rx) = mpsc::channel::<Result<usize, String>>();
    let mut ui = Ui::new(Types::load(cfg.feelings.clone()));
    reload(&rt, &mut store, &mut ui);
    let mut view = flowmap::FlowView::new(flow);
    let mut terminal = ratatui::init();
    crossterm::execute!(std::io::stdout(), crossterm::event::EnableMouseCapture)?;
    // Sync at start, two seconds after each change, and every five minutes while open.
    let mut sync_at = Some(Instant::now());
    let res: Result<()> = (|| {
        loop {
            terminal.draw(|f| if ui.flow_open { view.render(f, f.area()) } else { draw(f, &mut ui, view.flow()) })?;
            if let Ok(r) = rx.try_recv() {
                ui.sync = match r {
                    Ok(sent) => SyncState::Ok { at: chrono::Local::now(), sent },
                    Err(e) => SyncState::Failed(e),
                };
                reload(&rt, &mut store, &mut ui);
                sync_at = Some(Instant::now() + Duration::from_secs(300));
            }
            if sync_at.is_some_and(|at| at <= Instant::now()) && !matches!(ui.sync, SyncState::Running) {
                sync_at = None;
                start_sync(&cfg, &mut ui, tx.clone());
            }
            if !event::poll(Duration::from_millis(250))? {
                continue;
            }
            let ev = event::read()?;
            if ui.flow_open {
                match ev {
                    Event::Key(k) if k.kind == KeyEventKind::Press && !view.handle_key(k) => ui.flow_open = false,
                    // Taps drive the view; its footer's Back, with nothing left to back out of, closes it.
                    Event::Mouse(m) if !view.handle_mouse(m) => ui.flow_open = false,
                    _ => {}
                }
                continue;
            }
            let button = match ev {
                Event::Key(k) if k.kind == KeyEventKind::Press => key(&mut ui, k),
                Event::Paste(s) => {
                    if let Some(i) = ui.input_mut() {
                        i.push_str(&s);
                    }
                    None
                }
                Event::Mouse(m) => match m.kind {
                    MouseEventKind::Down(MouseButton::Left) => tap(&mut ui, m.column, m.row),
                    MouseEventKind::ScrollDown => move_by(&mut ui, 1),
                    MouseEventKind::ScrollUp => move_by(&mut ui, -1),
                    _ => None,
                },
                _ => None,
            };
            let Some(button) = button else { continue };
            // A confirming button acts on its second tap in a row; any other button cancels it.
            if button.confirms() && ui.confirm != Some(button) {
                ui.confirm = Some(button);
                continue;
            }
            ui.confirm = None;
            match press(&rt, &mut store, &cfg, &mut ui, button, &tx) {
                Pressed::Quit => return Ok(()),
                Pressed::Wrote => sync_at = Some(Instant::now() + Duration::from_secs(2)),
                Pressed::Nothing => {}
            }
        }
    })();
    let _ = crossterm::execute!(std::io::stdout(), crossterm::event::DisableMouseCapture);
    ratatui::restore();
    res
}

#[derive(Debug, PartialEq)]
enum Pressed {
    Quit,
    Wrote,
    Nothing,
}

fn press(rt: &tokio::runtime::Runtime, store: &mut Store, cfg: &Config, ui: &mut Ui, button: Button, tx: &mpsc::Sender<Result<usize, String>>) -> Pressed {
    match (&ui.mode, button) {
        (_, Button::Quit) => return Pressed::Quit,
        (_, Button::Sync) => start_sync(cfg, ui, tx.clone()),
        (_, Button::Flow) => ui.flow_open = true,
        (_, Button::Lists) => {
            tracing::debug!("lists opened");
            ui.mode = Mode::Lists;
        }
        (_, Button::Inbox) => ui.mode = Mode::Inbox,
        (Mode::Inbox, Button::Save) => {
            let text = ui.input.trim().to_string();
            if text.is_empty() {
                ui.message = "Nothing to save".into();
                return Pressed::Nothing;
            }
            let r = rt.block_on(store.jot(&text));
            reload(rt, store, ui);
            match r {
                Ok(_) => {
                    ui.input.clear();
                    ui.message = format!("Saved: {text}");
                    return Pressed::Wrote;
                }
                Err(e) => ui.message = format!("Not saved: {e}"),
            }
        }
        (Mode::Inbox, Button::Delete) => {
            let Some(note) = ui.cursor.and_then(|i| ui.notes.get(i)).cloned() else { return Pressed::Nothing };
            let r = rt.block_on(store.delete(note.uuid));
            ui.cursor = None;
            reload(rt, store, ui);
            match r {
                Ok(()) => {
                    ui.message = format!("Deleted: {}", note.text);
                    return Pressed::Wrote;
                }
                Err(e) => ui.message = format!("Not deleted: {e}"),
            }
        }
        (Mode::Lists, Button::LogNew) => {
            let choices = lists::loggable(&ui.types);
            if choices.is_empty() {
                tracing::info!(registry = ui.types.error.is_none(), "log new: no registry type has an area, so there's nothing to log as");
                ui.message = match &ui.types.error {
                    Some(_) => "Log new needs the registry: copy registry.toml to ~/.config/tend".into(),
                    None => "No type in the registry has an area to log into".into(),
                };
                return Pressed::Nothing;
            }
            tracing::debug!(choices = choices.len(), "log new opened");
            let log = lists::NewLog { day: chrono::Local::now().date_naive(), ..Default::default() };
            let picked = vec![false; ui.types.feelings.len()];
            ui.mode = Mode::New(NewFlow { step: NewStep::Type, choices, pick: 0, pick_offset: 0, log, input: String::new(), picked, cursor: 0, offset: 0 });
        }
        (Mode::New(_), Button::Cancel) => ui.mode = Mode::Lists,
        (Mode::New(_), Button::Next | Button::Save) => return new_step(rt, store, ui),
        (Mode::Lists, b @ (Button::ShowDone | Button::HideDone)) => {
            ui.show_done = b == Button::ShowDone;
            tracing::debug!(show_done = ui.show_done, "lists: finished and dropped entries toggled");
        }
        (Mode::Log(f), b @ (Button::AsDropped | Button::AsFinished)) => {
            let mut f = f.clone();
            f.kind = LogKind::Finish { dropped: b == Button::AsDropped };
            tracing::debug!(?b, "finish flow: recorded as dropped or finished, flipped by hand");
            ui.mode = Mode::Log(f);
        }
        (Mode::Detail(_), Button::Back) => ui.mode = Mode::Lists,
        (Mode::Detail(u), b @ (Button::Log | Button::Finish | Button::Drop | Button::Promote | Button::Pause | Button::Resume | Button::Unmark | Button::Again | Button::Retry | Button::Edit)) => {
            let Some(e) = ui.entry(*u).cloned() else { return Pressed::Nothing };
            let flow = |kind, step| LogFlow { entry: e.uuid, kind, step, input: String::new(), logged: Logged::default(), picked: vec![false; ui.types.feelings.len()], cursor: 0, offset: 0 };
            match b {
                Button::Log => {
                    let Some(split) = ui.types.split(&e) else { return Pressed::Nothing };
                    let target = lists::target(&e);
                    // A chunk's span is already set, so it starts at feelings.
                    let step = if matches!(target, Target::Chunk(_)) { Step::Feelings } else { Step::Reached };
                    tracing::info!(entry = %e.uuid, split = split.as_str(), ?target, "logging progress");
                    ui.mode = Mode::Log(flow(LogKind::Progress { split, target }, step));
                }
                Button::Finish | Button::Drop => ui.mode = Mode::Log(flow(LogKind::Finish { dropped: b == Button::Drop }, Step::Feelings)),
                Button::Edit => {
                    let area = ui.types.area(&e);
                    let values = media::fields_for(&area, ui.types.split(&e)).iter().map(|f| (*f, e.get(f.name).unwrap_or("").to_string())).collect();
                    ui.mode = Mode::Edit(EditForm { entry: e.uuid, title: e.title().to_string(), values, focus: 0, offset: 0 });
                }
                Button::Promote | Button::Pause | Button::Resume | Button::Unmark | Button::Again | Button::Retry => {
                    let trace = new_trace();
                    let span = tracing::info_span!("action", %trace, action = ?b, entry = %e.uuid);
                    let _g = span.enter();
                    let plan = match b {
                        Button::Promote => lists::promote_writes(&e, ui.types.acts_on_promote(e.ty()), &trace),
                        Button::Pause => lists::pause_writes(&e),
                        Button::Resume => lists::resume_writes(&e, chrono::Local::now()),
                        Button::Unmark => lists::unmark_writes(&e),
                        Button::Again => lists::again_writes(&e, &trace),
                        _ => lists::retry_writes(&e, &trace),
                    };
                    // Again opens the new entry.
                    let after = match (&plan, b) {
                        (Ok((w, _)), Button::Again) => match w.first() {
                            Some(Write::Create { uuid, .. }) => Mode::Detail(*uuid),
                            _ => Mode::Detail(e.uuid),
                        },
                        _ => Mode::Detail(e.uuid),
                    };
                    return commit(rt, store, ui, plan, after);
                }
                _ => {}
            }
        }
        (Mode::Log(_) | Mode::Edit(_), Button::Cancel) => {
            let entry = match &ui.mode {
                Mode::Log(f) => f.entry,
                Mode::Edit(f) => f.entry,
                _ => return Pressed::Nothing,
            };
            ui.mode = Mode::Detail(entry);
        }
        (Mode::Log(_), Button::Next | Button::Save) => return log_step(rt, store, ui),
        (Mode::Edit(f), Button::Save) => {
            let f = f.clone();
            let Some(e) = ui.entry(f.entry).cloned() else { return Pressed::Nothing };
            let trace = new_trace();
            let span = tracing::info_span!("action", %trace, action = "edit", entry = %e.uuid);
            let _g = span.enter();
            let plan = lists::edit_writes(&e, &f.title, &f.values);
            return commit(rt, store, ui, plan, Mode::Detail(e.uuid));
        }
        _ => {}
    }
    Pressed::Nothing
}

/// Next on the log flow: read where you stopped, then feelings, then the note, then write.
fn log_step(rt: &tokio::runtime::Runtime, store: &mut Store, ui: &mut Ui) -> Pressed {
    let Mode::Log(f) = &mut ui.mode else { return Pressed::Nothing };
    let Some(e) = ui.entries.iter().find(|e| e.uuid == f.entry).cloned() else { return Pressed::Nothing };
    match f.step {
        Step::Reached => {
            let LogKind::Progress { split, .. } = f.kind else { return Pressed::Nothing };
            let (done, total) = lists::done_total(&e, split);
            let today = chrono::Local::now().date_naive();
            let parsed = tend::adhoc::split_day(&f.input, today).and_then(|(rest, day)| {
                let p = if split == Split::Time {
                    media::parse_played(&rest, done).map(|(r, m, n)| (r, Some(m), n))
                } else {
                    media::parse_reached(&rest, done, total, split).map(|(r, m)| (r, m, None))
                };
                p.map(|p| (p, day))
            });
            match parsed {
                Ok(((reached, minutes, note), day)) => {
                    if day != today {
                        tracing::info!(%day, "logged for an earlier day: the session ends then");
                    }
                    f.logged.day = Some(day);
                    f.logged.reached = Some(reached);
                    f.logged.minutes = minutes;
                    f.logged.note = note;
                    f.input.clear();
                    f.step = Step::Feelings;
                    ui.message.clear();
                }
                Err(err) => ui.message = err,
            }
            Pressed::Nothing
        }
        Step::Feelings => {
            f.logged.feelings = ui.types.feelings.iter().zip(&f.picked).filter(|(_, p)| **p).map(|(n, _)| n.clone()).collect();
            if f.note_given() {
                return finish_log(rt, store, ui, e);
            }
            f.step = Step::Note;
            Pressed::Nothing
        }
        Step::Note => {
            let text = std::mem::take(&mut f.input);
            match &f.kind {
                // A chunk's note may start with its time: `45m The Fremen at last`.
                LogKind::Progress { target: Target::Chunk(_), .. } => {
                    let (minutes, note) = media::split_note(&text);
                    f.logged.minutes = minutes;
                    f.logged.note = note;
                }
                _ => f.logged.note = Some(text.trim().to_string()).filter(|t| !t.is_empty()),
            }
            finish_log(rt, store, ui, e)
        }
    }
}

/// Next on Log new: the type, the title and day, where it stopped, feelings, then the note and
/// the write.
fn new_step(rt: &tokio::runtime::Runtime, store: &mut Store, ui: &mut Ui) -> Pressed {
    let Mode::New(f) = &mut ui.mode else { return Pressed::Nothing };
    ui.message.clear();
    match f.step {
        NewStep::Type => {
            let Some((ty, area, split)) = f.choices.get(f.pick).cloned() else { return Pressed::Nothing };
            tracing::debug!(%ty, %area, split = split.map(|s| s.as_str()), "log new: type chosen");
            f.log.ty = ty;
            f.log.area = area;
            f.log.split = split;
            f.step = NewStep::Title;
        }
        NewStep::Title => match tend::adhoc::split_day(&f.input, chrono::Local::now().date_naive()) {
            Ok((title, _)) if title.is_empty() => ui.message = "The title comes first".into(),
            Ok((title, day)) => {
                f.log.title = title;
                f.log.day = day;
                f.input.clear();
                // A film or album is all of it; only a type that counts something asks how far.
                f.step = if f.log.split.is_some() { NewStep::Reached } else { NewStep::Feelings };
            }
            Err(e) => ui.message = e,
        },
        NewStep::Reached => {
            let parsed = match f.log.split {
                Some(Split::Time) => tend::adhoc::parse_new_played(&f.input),
                Some(Split::Listen) => tend::adhoc::parse_new_listened(&f.input),
                _ => tend::adhoc::parse_new_reached(&f.input),
            };
            match parsed {
                Ok((reached, minutes)) => {
                    f.log.reached = reached;
                    f.log.minutes = minutes;
                    f.input.clear();
                    f.step = NewStep::Feelings;
                }
                Err(e) => ui.message = e,
            }
        }
        NewStep::Feelings => {
            f.log.feelings = ui.types.feelings.iter().zip(&f.picked).filter(|(_, p)| **p).map(|(n, _)| n.clone()).collect();
            f.step = NewStep::Note;
        }
        NewStep::Note => {
            let mut log = f.log.clone();
            log.note = Some(std::mem::take(&mut f.input)).filter(|t| !t.trim().is_empty());
            let trace = new_trace();
            let span = tracing::info_span!("action", %trace, action = "log_new", ty = %log.ty);
            let _g = span.enter();
            let plan = lists::new_writes(&log, chrono::Local::now());
            return commit(rt, store, ui, plan, Mode::Lists);
        }
    }
    Pressed::Nothing
}

fn finish_log(rt: &tokio::runtime::Runtime, store: &mut Store, ui: &mut Ui, e: Entry) -> Pressed {
    let Mode::Log(f) = &ui.mode else { return Pressed::Nothing };
    let f = f.clone();
    let trace = new_trace();
    let action = match f.kind {
        LogKind::Finish { dropped: true } => "drop",
        LogKind::Finish { dropped: false } => "finish",
        LogKind::Progress { .. } => "log",
    };
    let span = tracing::info_span!("action", %trace, action, entry = %e.uuid);
    let _g = span.enter();
    let (plan, after) = match &f.kind {
        LogKind::Progress { split, target } => {
            // Logging means it's being read or watched: a listed entry is promoted first, a
            // paused one resumed, in the same commit.
            let now = chrono::Local::now();
            let plan = lists::start_writes(&e, ui.types.acts_on_promote(e.ty()), &trace, now).and_then(|mut first| {
                if !first.is_empty() {
                    tracing::info!(entry = %e.uuid, phase = ?e.phase(), writes = first.len(), "logging on an entry not in progress: it goes in progress first");
                }
                let (w, msg) = lists::progress_writes(&e, *split, target, &f.logged, now)?;
                first.extend(w);
                Ok((first, msg))
            });
            (plan, Mode::Detail(e.uuid))
        }
        LogKind::Finish { dropped } => (Ok(lists::finish_writes(&e, &f.logged.feelings, f.logged.note.clone(), *dropped)), Mode::Lists),
    };
    commit(rt, store, ui, plan, after)
}

/// Apply a plan's writes and move to `after`; a refused plan stays put with its reason.
fn commit(rt: &tokio::runtime::Runtime, store: &mut Store, ui: &mut Ui, plan: Result<(Vec<Write>, String), String>, after: Mode) -> Pressed {
    let (writes, msg) = match plan {
        Ok(p) => p,
        Err(e) => {
            tracing::info!(reason = %e, "action refused: nothing written");
            ui.message = e;
            return Pressed::Nothing;
        }
    };
    if writes.is_empty() {
        ui.message = msg;
        ui.mode = after;
        return Pressed::Nothing;
    }
    let r = rt.block_on(store.apply(writes));
    ui.mode = after;
    ui.detail_scroll = 0;
    reload(rt, store, ui);
    match r {
        Ok(()) => {
            ui.message = msg;
            Pressed::Wrote
        }
        Err(e) => {
            ui.message = format!("Not saved: {e}");
            Pressed::Nothing
        }
    }
}

fn key(ui: &mut Ui, k: KeyEvent) -> Option<Button> {
    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
    match k.code {
        KeyCode::Char('c' | 'q') if ctrl => return Some(Button::Quit),
        KeyCode::Char('s') if ctrl => return Some(Button::Sync),
        KeyCode::Char('f') if ctrl => return Some(Button::Flow),
        KeyCode::Char('d') if ctrl && matches!(ui.mode, Mode::Inbox) => return Some(Button::Delete),
        KeyCode::Char('l') if ctrl => return Some(if matches!(ui.mode, Mode::Inbox) { Button::Lists } else { Button::Inbox }),
        _ => {}
    }
    let primary = ui.buttons().first().copied();
    if ui.input_mut().is_some() {
        match k.code {
            KeyCode::Enter => return primary,
            KeyCode::Esc if matches!(ui.mode, Mode::Inbox) => {
                ui.input.clear();
                ui.cursor = None;
            }
            KeyCode::Esc => return Some(Button::Cancel),
            KeyCode::Down | KeyCode::Tab => return move_by(ui, 1),
            KeyCode::Up | KeyCode::BackTab => return move_by(ui, -1),
            KeyCode::Backspace => {
                if let Some(i) = ui.input_mut() {
                    i.pop();
                }
            }
            // Alt and Ctrl chords aren't text (an Esc and a key sent together read as Alt).
            KeyCode::Char(c) if !k.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::CONTROL) => {
                if let Some(i) = ui.input_mut() {
                    i.push(c);
                }
            }
            _ => {}
        }
        return None;
    }
    match (&mut ui.mode, k.code) {
        (_, KeyCode::Down | KeyCode::Char('n')) => move_by(ui, 1),
        (_, KeyCode::Up | KeyCode::Char('e')) => move_by(ui, -1),
        (Mode::Lists, KeyCode::Enter | KeyCode::Char('i')) => {
            if let Some(u) = list_picks(ui).get(ui.list_row).copied().flatten() {
                open(ui, u);
            }
            None
        }
        (Mode::Lists, KeyCode::Char('q')) => Some(Button::Quit),
        (Mode::New(f), KeyCode::Char(' ')) if f.step == NewStep::Feelings => {
            if let Some(p) = f.picked.get_mut(f.cursor) {
                *p = !*p;
            }
            None
        }
        (Mode::New(_), KeyCode::Enter | KeyCode::Char('i')) => primary,
        (Mode::New(_), KeyCode::Esc | KeyCode::Char('h')) => Some(Button::Cancel),
        (Mode::Log(f), KeyCode::Char(' ')) => {
            if let Some(p) = f.picked.get_mut(f.cursor) {
                *p = !*p;
            }
            None
        }
        (Mode::Log(_), KeyCode::Enter | KeyCode::Char('i')) => primary,
        (Mode::Log(_), KeyCode::Esc | KeyCode::Char('h')) => Some(Button::Cancel),
        (Mode::Detail(_), KeyCode::Esc | KeyCode::Char('h')) => Some(Button::Back),
        // forgelink's keys for the same actions, and l for Log; only the ones shown apply.
        (Mode::Detail(_), KeyCode::Char(c @ ('l' | 'd' | '+' | 'z' | '-' | '!' | 'Y'))) => {
            let shown = ui.buttons();
            let candidates: &[Button] = match c {
                'l' => &[Button::Log],
                'd' => &[Button::Finish, Button::Drop],
                '+' => &[Button::Promote, Button::Again],
                'z' => &[Button::Pause, Button::Resume],
                '-' => &[Button::Unmark],
                '!' => &[Button::Retry],
                _ => &[Button::Edit],
            };
            candidates.iter().copied().find(|b| shown.contains(b))
        }
        (Mode::Lists, KeyCode::Char('v')) => Some(if ui.show_done { Button::HideDone } else { Button::ShowDone }),
        (Mode::Log(_), KeyCode::Tab) => ui.buttons().into_iter().find(|b| matches!(b, Button::AsDropped | Button::AsFinished)),
        (Mode::Lists, KeyCode::Esc | KeyCode::Char('h')) => Some(Button::Inbox),
        _ => None,
    }
}

fn list_picks(ui: &Ui) -> Vec<Option<uuid::Uuid>> {
    lists::listing(&ui.entries, &ui.types, ui.show_done).into_iter().map(|r| r.pick).collect()
}

fn open(ui: &mut Ui, uuid: uuid::Uuid) {
    tracing::debug!(%uuid, "entry opened");
    ui.detail_scroll = 0;
    ui.mode = Mode::Detail(uuid);
}

/// Move the current view's cursor (or scroll the detail) by `delta`.
fn move_by(ui: &mut Ui, delta: isize) -> Option<Button> {
    let step = |c: usize, len: usize| if len == 0 { 0 } else { c.saturating_add_signed(delta).min(len - 1) };
    match &mut ui.mode {
        Mode::Inbox => {
            if ui.notes.is_empty() {
                return None;
            }
            ui.cursor = Some(match ui.cursor {
                None => 0,
                Some(c) => step(c, ui.notes.len()),
            });
            ui.confirm = None;
        }
        Mode::Lists => {
            let picks = list_picks(ui);
            // Skip header and blank rows, so the cursor always sits on an entry.
            let mut i = ui.list_row as isize;
            loop {
                i += delta.signum();
                if i < 0 || i as usize >= picks.len() {
                    break;
                }
                if picks[i as usize].is_some() {
                    ui.list_row = i as usize;
                    break;
                }
            }
        }
        Mode::Detail(_) => ui.detail_scroll = ui.detail_scroll.saturating_add_signed(delta as i16),
        Mode::Log(f) => f.cursor = step(f.cursor, f.picked.len()),
        Mode::Edit(f) => f.focus = step(f.focus, f.values.len() + 1),
        Mode::New(f) => match f.step {
            NewStep::Type => f.pick = step(f.pick, f.choices.len()),
            NewStep::Feelings => f.cursor = step(f.cursor, f.picked.len()),
            _ => {}
        },
    }
    None
}

fn reload(rt: &tokio::runtime::Runtime, store: &mut Store, ui: &mut Ui) {
    match rt.block_on(store.inbox()) {
        Ok(n) => ui.notes = n,
        Err(e) => ui.message = format!("Couldn't read the inbox: {e}"),
    }
    match rt.block_on(store.lists()) {
        Ok(e) => ui.entries = e,
        Err(e) => ui.message = format!("Couldn't read the lists: {e}"),
    }
    ui.unsynced = rt.block_on(store.unsynced()).unwrap_or(0);
    if ui.cursor.is_some_and(|c| c >= ui.notes.len()) {
        ui.cursor = None;
    }
    // An entry finished or removed elsewhere (seen after a sync) closes its views.
    let gone = match &ui.mode {
        Mode::Detail(u) => Some(*u),
        Mode::Log(f) => Some(f.entry),
        Mode::Edit(f) => Some(f.entry),
        _ => None,
    }
    .filter(|u| ui.entry(*u).is_none());
    if let Some(u) = gone {
        tracing::info!(%u, "the open entry is no longer open in the replica: back to the lists");
        if !matches!(ui.mode, Mode::Detail(_)) || ui.message.is_empty() {
            ui.message = "That entry isn't open any more".into();
        }
        ui.mode = Mode::Lists;
    }
}

/// Sync on a thread of its own, with its own replica handle, so a slow mobile link never
/// freezes typing.
fn start_sync(cfg: &Config, ui: &mut Ui, tx: mpsc::Sender<Result<usize, String>>) {
    let server = match cfg.server() {
        Ok(s) => s,
        Err(e) => {
            tracing::info!(error = %e, "sync not configured: changes stay local");
            ui.sync = SyncState::Failed(format!("{e}"));
            return;
        }
    };
    ui.sync = SyncState::Running;
    let dir = cfg.data_dir();
    let span = tracing::info_span!("sync_worker");
    std::thread::spawn(move || {
        let _g = span.enter();
        let r = (|| -> Result<usize> {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
            rt.block_on(async {
                let mut s = Store::open(&dir).await?;
                tokio::time::timeout(Duration::from_secs(30), s.sync(server))
                    .await
                    .map_err(|_| color_eyre::eyre::eyre!("timed out after 30 s (is Tailscale up?)"))?
            })
        })();
        match &r {
            Ok(sent) => tracing::info!(sent, "synced"),
            Err(e) => tracing::warn!(error = %format!("{e:#}"), "sync failed: changes stay local until the next try"),
        }
        let _ = tx.send(r.map_err(|e| format!("{e:#}")));
    });
}

fn tap(ui: &mut Ui, x: u16, y: u16) -> Option<Button> {
    let p = Position { x, y };
    let hit = ui.taps.iter().find(|(r, _)| r.contains(p)).map(|(_, t)| *t)?;
    match hit {
        Tap::Button(b) => return Some(b),
        Tap::Note(i) => {
            ui.cursor = if ui.cursor == Some(i) { None } else { Some(i) };
            ui.confirm = None;
        }
        Tap::Entry(u) => open(ui, u),
        Tap::Feeling(i) => {
            let (cursor, picked) = match &mut ui.mode {
                Mode::Log(f) => (&mut f.cursor, &mut f.picked),
                Mode::New(f) => (&mut f.cursor, &mut f.picked),
                _ => return None,
            };
            *cursor = i;
            if let Some(p) = picked.get_mut(i) {
                *p = !*p;
            }
        }
        // One tap picks the type and moves on.
        Tap::Type(i) => {
            if let Mode::New(f) = &mut ui.mode {
                f.pick = i;
                return Some(Button::Next);
            }
        }
        Tap::Field(i) => {
            if let Mode::Edit(f) = &mut ui.mode {
                f.focus = i;
            }
        }
        Tap::Page(rows) => ui.detail_scroll = ui.detail_scroll.saturating_add_signed(rows),
    }
    None
}

/// Lay buttons out in as few rows as fit `width`, each row's buttons sharing it evenly.
fn button_rows(width: u16, buttons: &[Button], confirm: Option<Button>) -> Vec<Vec<Button>> {
    let mut rows: Vec<Vec<Button>> = vec![];
    let mut used = 0u16;
    for &b in buttons {
        let w = b.label(confirm == Some(b)).chars().count() as u16 + 4;
        if rows.is_empty() || used + w > width {
            rows.push(vec![]);
            used = 0;
        }
        rows.last_mut().expect("pushed").push(b);
        used += w;
    }
    rows
}

fn draw_buttons(f: &mut Frame, ui: &mut Ui, area: Rect, rows: &[Vec<Button>]) {
    let bands = Layout::vertical(rows.iter().map(|_| Constraint::Length(3))).split(area);
    for (row, band) in rows.iter().zip(bands.iter()) {
        // Each button as wide as its label needs, the row's spare width shared out in proportion,
        // so a long label isn't clipped when its neighbours are short.
        let cols = Layout::horizontal(row.iter().map(|b| Constraint::Fill(b.label(ui.confirm == Some(*b)).chars().count() as u16 + 4))).split(*band);
        for (b, rect) in row.iter().zip(cols.iter()) {
            let color = b.color();
            f.render_widget(
                Paragraph::new(Line::styled(b.label(ui.confirm == Some(*b)), Style::new().fg(color).add_modifier(Modifier::BOLD)).centered())
                    .block(Block::bordered().border_style(Style::new().fg(color))),
                *rect,
            );
            ui.taps.push((*rect, Tap::Button(*b)));
        }
    }
}

fn dim() -> Style {
    Style::new().fg(palette::tui::muted())
}

fn draw(f: &mut Frame, ui: &mut Ui, flow: &flowmap::Flow) {
    let area = f.area();
    ui.taps.clear();
    let rows = button_rows(area.width, &ui.buttons(), ui.confirm);
    let buttons_h = rows.len() as u16 * 3;
    let [status_a, body_a, msg_a] = chrome::frame(f, area);

    let view = match &ui.mode {
        Mode::Inbox => "Inbox",
        Mode::Lists => "Lists",
        Mode::Detail(_) => "Entry",
        Mode::Log(l) if matches!(l.kind, LogKind::Finish { dropped: true }) => "Drop",
        Mode::Log(l) if matches!(l.kind, LogKind::Finish { .. }) => "Finish",
        Mode::Log(_) => "Log",
        Mode::Edit(_) => "Edit",
        Mode::New(_) => "Log new",
    };
    let status = match &ui.sync {
        SyncState::Never => "not synced yet".to_string(),
        SyncState::Running => "syncing…".into(),
        SyncState::Ok { at, sent } => format!("synced {} ({sent} sent)", at.format("%H:%M")),
        SyncState::Failed(e) => format!("offline: {e}"),
    };
    let status_style = match ui.sync {
        SyncState::Failed(_) => Style::new().fg(palette::tui::warn()),
        SyncState::Ok { .. } => Style::new().fg(palette::tui::ok()),
        _ => dim(),
    };
    let segs = [
        Line::styled(view, Style::new().fg(palette::tui::accent())),
        Line::from(format!("{} unsynced", ui.unsynced)),
        Line::styled(status, status_style),
    ];
    f.render_widget(chrome::bar(chrome::header("jot", segs)), status_a);

    match &ui.mode {
        Mode::Inbox => draw_inbox(f, ui, body_a, &rows, buttons_h),
        Mode::Lists => {
            let [buttons_a, list_a] = Layout::vertical([Constraint::Length(buttons_h), Constraint::Min(3)]).areas(body_a);
            draw_buttons(f, ui, buttons_a, &rows);
            draw_lists(f, ui, list_a);
        }
        Mode::Detail(u) => {
            let u = *u;
            let [buttons_a, detail_a] = Layout::vertical([Constraint::Length(buttons_h), Constraint::Min(3)]).areas(body_a);
            draw_buttons(f, ui, buttons_a, &rows);
            let lines = ui.entry(u).map(|e| lists::detail(e, &ui.types)).unwrap_or_default();
            ui.detail_scroll = ui.detail_scroll.min(lines.len().saturating_sub(1) as u16);
            let page = (detail_a.height / 2).max(1) as i16;
            let [upper, lower] = Layout::vertical([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(detail_a);
            ui.taps.push((upper, Tap::Page(-page)));
            ui.taps.push((lower, Tap::Page(page)));
            f.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: false })
                    .scroll((ui.detail_scroll, 0))
                    .block(chrome::block(" tap the lower half to page down, the upper to page up ", false)),
                detail_a,
            );
        }
        Mode::Log(_) => draw_log(f, ui, body_a, &rows, buttons_h),
        Mode::Edit(_) => {
            let [buttons_a, form_a] = Layout::vertical([Constraint::Length(buttons_h), Constraint::Min(3)]).areas(body_a);
            draw_buttons(f, ui, buttons_a, &rows);
            draw_edit(f, ui, form_a);
        }
        Mode::New(_) => draw_new(f, ui, body_a, &rows, buttons_h),
    }
    // The last action's message, else a recent warning or error, else nothing to say.
    let foot = match flow.latest_problem(std::time::Duration::from_secs(chrome::PROBLEM_SECS)) {
        Some(p) if ui.message.is_empty() => chrome::problem(&p.at.format("%H:%M:%S").to_string(), p.level, p.text),
        _ => chrome::hints(&ui.message),
    };
    f.render_widget(chrome::bar(foot), msg_a);
}

fn draw_inbox(f: &mut Frame, ui: &mut Ui, area: Rect, rows: &[Vec<Button>], buttons_h: u16) {
    let input_h = (ui.input.chars().count() as u16 / area.width.saturating_sub(2).max(1) + 3).min(area.height / 3).max(3);
    let [input_a, buttons_a, list_a] = Layout::vertical([Constraint::Length(input_h), Constraint::Length(buttons_h), Constraint::Min(3)]).areas(area);
    f.render_widget(
        Paragraph::new(format!("{}▏", ui.input))
            .wrap(Wrap { trim: false })
            .block(chrome::block(" Note ", true)),
        input_a,
    );
    draw_buttons(f, ui, buttons_a, rows);

    let inner = list_a.inner(ratatui::layout::Margin { horizontal: 1, vertical: 1 });
    let height = usize::from(inner.height);
    ui.offset = flowmap::scroll::offset(ui.offset, ui.cursor.unwrap_or(0), ui.notes.len(), height);
    let now = chrono::Utc::now();
    let mut lines = vec![];
    for (row, (i, n)) in ui.notes.iter().enumerate().skip(ui.offset).take(height).enumerate() {
        let age = n.entry.map(|e| {
            let m = (now - e).num_minutes();
            if m < 60 { format!("{m}m") } else if m < 48 * 60 { format!("{}h", m / 60) } else { format!("{}d", m / 1440) }
        });
        let mut l = Line::from(vec![
            Span::styled("• ", Style::new().fg(palette::tui::accent())),
            Span::raw(n.text.clone()),
            Span::styled(format!("  {}", age.unwrap_or_default()), dim()),
        ]);
        if ui.cursor == Some(i) {
            l = l.patch_style(chrome::selected(true));
        }
        lines.push(l);
        ui.taps.push((Rect { y: inner.y + row as u16, height: 1, ..inner }, Tap::Note(i)));
    }
    f.render_widget(
        Paragraph::new(lines).block(chrome::block(format!(" Inbox ({}) – tap a note to pick it ", ui.notes.len()), false)),
        list_a,
    );
}

fn draw_lists(f: &mut Frame, ui: &mut Ui, area: Rect) {
    let rows = lists::listing(&ui.entries, &ui.types, ui.show_done);
    if rows.get(ui.list_row).is_none_or(|r| r.pick.is_none()) {
        ui.list_row = rows.iter().position(|r| r.pick.is_some()).unwrap_or(0);
    }
    let inner = area.inner(ratatui::layout::Margin { horizontal: 1, vertical: 1 });
    let height = usize::from(inner.height);
    ui.list_offset = flowmap::scroll::offset(ui.list_offset, ui.list_row, rows.len(), height);
    let mut lines = vec![];
    for (y, (i, r)) in rows.into_iter().enumerate().skip(ui.list_offset).take(height).enumerate() {
        let mut line = r.line;
        if let Some(u) = r.pick {
            if i == ui.list_row {
                line = line.patch_style(chrome::selected(true));
            }
            ui.taps.push((Rect { y: inner.y + y as u16, height: 1, ..inner }, Tap::Entry(u)));
        }
        lines.push(line);
    }
    f.render_widget(
        Paragraph::new(lines).block(chrome::block(format!(" {} – tap one to open it ", lists::summary(&ui.entries, &ui.types, ui.show_done)), false)),
        area,
    );
}

fn draw_log(f: &mut Frame, ui: &mut Ui, area: Rect, rows: &[Vec<Button>], buttons_h: u16) {
    let Mode::Log(flow) = &ui.mode else { return };
    let flow = flow.clone();
    let Some(e) = ui.entry(flow.entry).cloned() else { return };
    match flow.step {
        Step::Reached | Step::Note => {
            let prompt = match (&flow.kind, flow.step) {
                (LogKind::Progress { split, .. }, Step::Reached) => lists::reached_prompt(&e, *split),
                (LogKind::Progress { target: Target::Chunk(c), .. }, _) => format!("{}: a note, with the time first if you like: `45m The Fremen at last`", c.title),
                (LogKind::Progress { .. }, _) => format!("{}: a note on this session, if you like", e.title()),
                (LogKind::Finish { .. }, _) => format!("{}: a closing note or review, if you like", e.title()),
            };
            draw_prompt(f, ui, area, rows, &prompt, &flow.input, " Log ");
        }
        Step::Feelings => {
            let [buttons_a, list_a] = Layout::vertical([Constraint::Length(buttons_h), Constraint::Min(3)]).areas(area);
            draw_buttons(f, ui, buttons_a, rows);
            let what = match &flow.kind {
                LogKind::Finish { dropped: true } => format!("{} (dropped{})", e.title(), lists::progress(&e, &ui.types).replace("  ", " at ")),
                LogKind::Finish { dropped: false } => e.title().to_string(),
                LogKind::Progress { split, .. } => match flow.logged.reached {
                    Some(r) => format!("{} to {} {}", e.title(), split.place(), split.amount(r)),
                    None => e.title().to_string(),
                },
            };
            let offset = draw_feelings(f, ui, list_a, &flow.picked, flow.cursor, flow.offset, &what);
            if let Mode::Log(f) = &mut ui.mode {
                f.offset = offset;
            }
        }
    }
}

/// The feelings as a checklist in as many columns as fit, read down each column, so all of
/// Cowen and Keltner's 27 fit a phone screen without scrolling. Returns the row offset kept.
fn draw_feelings(f: &mut Frame, ui: &mut Ui, area: Rect, picked: &[bool], cursor: usize, offset: usize, what: &str) -> usize {
    let inner = area.inner(ratatui::layout::Margin { horizontal: 1, vertical: 1 });
    let names = ui.types.feelings.clone();
    let width = names.iter().map(|n| n.chars().count()).max().unwrap_or(1) as u16 + 6;
    let cols = (inner.width / width.max(1)).max(1) as usize;
    let rows = names.len().div_ceil(cols).max(1);
    let height = usize::from(inner.height);
    let offset = flowmap::scroll::offset(offset, cursor % rows, rows, height);
    let col_w = inner.width / cols as u16;
    let mut lines: Vec<Vec<Span>> = vec![vec![]; rows.saturating_sub(offset).min(height)];
    for (i, name) in names.iter().enumerate() {
        let (col, row) = (i / rows, i % rows);
        if row < offset || row >= offset + height {
            continue;
        }
        let on = picked.get(i).copied().unwrap_or(false);
        let mut text = vec![
            Span::styled(if on { "[x] " } else { "[ ] " }, Style::new().fg(if on { palette::tui::ok() } else { palette::tui::muted() })),
            Span::raw(format!("{name:<w$}", w = usize::from(col_w).saturating_sub(4))),
        ];
        if i == cursor {
            text = text.into_iter().map(|s| s.patch_style(chrome::selected(true))).collect();
        }
        let y = row - offset;
        lines[y].extend(text);
        ui.taps.push((Rect { x: inner.x + col as u16 * col_w, y: inner.y + y as u16, width: col_w, height: 1 }, Tap::Feeling(i)));
    }
    let lines: Vec<Line> = lines.into_iter().map(Line::from).collect();
    f.render_widget(Paragraph::new(lines).block(chrome::block(format!(" {what}: how did it feel? "), false)), area);
    offset
}

/// Log new: the type list, a text step, or the feelings.
fn draw_new(f: &mut Frame, ui: &mut Ui, area: Rect, rows: &[Vec<Button>], buttons_h: u16) {
    let Mode::New(flow) = &ui.mode else { return };
    let flow = flow.clone();
    match flow.step {
        NewStep::Type => {
            let [buttons_a, list_a] = Layout::vertical([Constraint::Length(buttons_h), Constraint::Min(3)]).areas(area);
            draw_buttons(f, ui, buttons_a, rows);
            let inner = list_a.inner(ratatui::layout::Margin { horizontal: 1, vertical: 1 });
            let height = usize::from(inner.height);
            let offset = flowmap::scroll::offset(flow.pick_offset, flow.pick, flow.choices.len(), height);
            let mut lines = vec![];
            for (y, (i, (ty, area, _))) in flow.choices.iter().enumerate().skip(offset).take(height).enumerate() {
                let mut l = Line::from(vec![Span::raw(format!("{ty:<12} ")), Span::styled(area.clone(), dim())]);
                if i == flow.pick {
                    l = l.patch_style(chrome::selected(true));
                }
                lines.push(l);
                ui.taps.push((Rect { y: inner.y + y as u16, height: 1, ..inner }, Tap::Type(i)));
            }
            if let Mode::New(f) = &mut ui.mode {
                f.pick_offset = offset;
            }
            f.render_widget(Paragraph::new(lines).block(chrome::block(" What was it? Tap its type ", false)), list_a);
        }
        NewStep::Feelings => {
            let [buttons_a, list_a] = Layout::vertical([Constraint::Length(buttons_h), Constraint::Min(3)]).areas(area);
            draw_buttons(f, ui, buttons_a, rows);
            let what = match flow.log.split.zip(flow.log.reached) {
                Some((split, r)) => format!("{} to {} {}", flow.log.title, split.place(), split.amount(r)),
                None => flow.log.title.clone(),
            };
            let offset = draw_feelings(f, ui, list_a, &flow.picked, flow.cursor, flow.offset, &what);
            if let Mode::New(f) = &mut ui.mode {
                f.offset = offset;
            }
        }
        NewStep::Title | NewStep::Reached | NewStep::Note => {
            let l = &flow.log;
            let prompt = match flow.step {
                NewStep::Title => format!("The {}'s title, and `@` a day if it wasn't today: `Heat (1995) @ dec 20`", l.ty),
                NewStep::Reached => match l.split {
                    Some(Split::Time) => format!("{}: the time played so far (`1h30m`), `20h done` if you finished, or empty", l.title),
                    Some(Split::Listen) => format!("{}: the position you stopped at (`5h10m`, with the time `5h10m 40m`), or empty if you finished it", l.title),
                    Some(s) => format!("{}: the {} you stopped at and the time (`120 40m`), or empty if you finished it", l.title, s.place()),
                    None => String::new(),
                },
                _ if l.reached.is_some() => format!("{}: a note on this part, if you like", l.title),
                _ => format!("{}: a closing note or review, if you like", l.title),
            };
            draw_prompt(f, ui, area, rows, &prompt, &flow.input, " Log new ");
        }
    }
}

/// A prompt over the text being typed, with the buttons right under them.
fn draw_prompt(f: &mut Frame, ui: &mut Ui, area: Rect, rows: &[Vec<Button>], prompt: &str, input: &str, title: &str) {
    let buttons_h = rows.len() as u16 * 3;
    let width = usize::from(area.width.saturating_sub(2).max(1));
    let lines_of = |s: &str| (s.chars().count() / width + 1) as u16;
    let prompt_h = (lines_of(prompt) + 1 + lines_of(input) + 2).min(area.height.saturating_sub(buttons_h));
    let [prompt_a, buttons_a, _] = Layout::vertical([Constraint::Length(prompt_h), Constraint::Length(buttons_h), Constraint::Min(0)]).areas(area);
    f.render_widget(
        Paragraph::new(vec![Line::styled(prompt.to_string(), dim()), Line::default(), Line::raw(format!("{input}▏"))])
            .wrap(Wrap { trim: false })
            .block(chrome::block(title.to_string(), true)),
        prompt_a,
    );
    draw_buttons(f, ui, buttons_a, rows);
}

fn draw_edit(f: &mut Frame, ui: &mut Ui, area: Rect) {
    let Mode::Edit(form) = &ui.mode else { return };
    let form = form.clone();
    let inner = area.inner(ratatui::layout::Margin { horizontal: 1, vertical: 1 });
    let height = usize::from(inner.height);
    let total = form.values.len() + 1;
    let offset = flowmap::scroll::offset(form.offset, form.focus, total, height);
    if let Mode::Edit(f) = &mut ui.mode {
        f.offset = offset;
    }
    let rows: Vec<(&str, &str)> = std::iter::once(("title", form.title.as_str())).chain(form.values.iter().map(|(fl, v)| (fl.label, v.as_str()))).collect();
    let mut lines = vec![];
    for (y, (i, (label, value))) in rows.iter().enumerate().skip(offset).take(height).enumerate() {
        let caret = if i == form.focus { "▏" } else { "" };
        let mut l = Line::from(vec![Span::styled(format!("{label:<10} "), dim()), Span::raw(format!("{value}{caret}"))]);
        if i == form.focus {
            l = l.patch_style(chrome::selected(true));
        }
        lines.push(l);
        ui.taps.push((Rect { y: inner.y + y as u16, height: 1, ..inner }, Tap::Field(i)));
    }
    f.render_widget(Paragraph::new(lines).block(chrome::block(" tap a field, then type ", false)), area);
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone as _;
    use ratatui::{Terminal, backend::TestBackend};

    use super::*;

    fn screen(ui: &mut Ui, w: u16, h: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        let flow = flowmap::Flow::new(&flowmap::Topology::new("jot"), 16);
        t.draw(|f| draw(f, ui, &flow)).unwrap();
        let buf = t.backend().buffer().clone();
        (0..h).map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>()).collect::<Vec<_>>().join("\n")
    }

    fn press_key(ui: &mut Ui, code: KeyCode) -> Option<Button> {
        key(ui, KeyEvent::new(code, KeyModifiers::NONE))
    }

    /// The whole phone path on a temp replica: Lists shows the entry with its progress, Enter
    /// opens it, Log asks where you stopped, a feeling and a note follow, and Save writes the
    /// session and moves the page.
    #[test]
    fn lists_open_an_entry_and_log_a_session() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let dir = std::env::temp_dir().join(format!("jot-ui-{}", uuid::Uuid::new_v4()));
        let mut store = rt.block_on(Store::open(&dir)).unwrap();
        let entry = uuid::Uuid::new_v4();
        let props = [("description", "Dune"), ("project", "life.reading.dune"), ("tend_type", "book"), ("tend_stage", "list"), ("page", "142"), ("pages_total", "604"), ("author", "Frank Herbert")];
        rt.block_on(store.apply(vec![Write::Create { uuid: entry, props: props.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() }])).unwrap();
        let cfg = Config { server_url: None, client_id: None, encryption_secret_file: None, data_dir: Some(dir.clone()), feelings: None };
        let (tx, _rx) = mpsc::channel();
        let mut ui = Ui::new(lists::tests::types());
        reload(&rt, &mut store, &mut ui);

        assert_eq!(press(&rt, &mut store, &cfg, &mut ui, Button::Lists, &tx), Pressed::Nothing);
        let s = screen(&mut ui, 50, 24);
        assert!(s.contains("○ Dune  p. 142/604"), "{s}");
        assert!(s.contains("book · reading · 1 listed"), "{s}");

        assert_eq!(press_key(&mut ui, KeyCode::Enter), None);
        assert!(matches!(ui.mode, Mode::Detail(u) if u == entry));
        let s = screen(&mut ui, 50, 24);
        assert!(s.contains("author     Frank Herbert"), "{s}");
        assert!(s.contains("Promote"), "{s}");
        assert_eq!(ui.buttons(), [Button::Back, Button::Log, Button::Promote, Button::Finish, Button::Edit]);

        press(&rt, &mut store, &cfg, &mut ui, Button::Log, &tx);
        assert!(screen(&mut ui, 50, 24).contains("you were on page 142 of 604"));
        for c in "230 45m".chars() {
            press_key(&mut ui, KeyCode::Char(c));
        }
        let next = press_key(&mut ui, KeyCode::Enter).unwrap();
        press(&rt, &mut store, &cfg, &mut ui, next, &tx);
        let s = screen(&mut ui, 50, 24);
        assert!(s.contains("Dune to page 230: how did it feel?"), "{s}");
        press_key(&mut ui, KeyCode::Char(' '));
        let next = press_key(&mut ui, KeyCode::Enter).unwrap();
        press(&rt, &mut store, &cfg, &mut ui, next, &tx);
        for c in "Arrakis".chars() {
            press_key(&mut ui, KeyCode::Char(c));
        }
        let save = press_key(&mut ui, KeyCode::Enter).unwrap();
        assert_eq!(save, Button::Save);
        assert_eq!(press(&rt, &mut store, &cfg, &mut ui, save, &tx), Pressed::Wrote);
        assert_eq!(ui.message, "Dune: 230/604 pages");
        assert!(matches!(ui.mode, Mode::Detail(u) if u == entry));
        assert_eq!(ui.entry(entry).and_then(|e| e.num("page")), Some(230));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Pause, resume, drop and again from the phone, on a temp replica.
    #[test]
    fn an_entry_pauses_resumes_drops_and_goes_again() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let dir = std::env::temp_dir().join(format!("jot-ui-{}", uuid::Uuid::new_v4()));
        let mut store = rt.block_on(Store::open(&dir)).unwrap();
        let entry = uuid::Uuid::new_v4();
        let chunk = uuid::Uuid::new_v4();
        let p = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<Vec<_>>();
        rt.block_on(store.apply(vec![
            Write::Create { uuid: entry, props: p(&[("description", "Dune"), ("project", "life.reading.dune"), ("tend_type", "book"), ("tend_stage", "task"), ("page", "142"), ("pages_total", "604")]) },
            Write::Create { uuid: chunk, props: p(&[("description", "Dune: pp. 143–200"), (lists::PARENT, &format!("task:{entry}")), ("tend_from", "143"), ("tend_to", "200"), ("scheduled", "1798351200")]) },
        ]))
        .unwrap();
        let cfg = Config { server_url: None, client_id: None, encryption_secret_file: None, data_dir: Some(dir.clone()), feelings: None };
        let (tx, _rx) = mpsc::channel();
        let mut ui = Ui::new(lists::tests::types());
        reload(&rt, &mut store, &mut ui);
        open(&mut ui, entry);
        assert_eq!(ui.buttons(), [Button::Back, Button::Log, Button::Drop, Button::Pause, Button::Unmark, Button::Edit]);

        assert_eq!(press(&rt, &mut store, &cfg, &mut ui, Button::Pause, &tx), Pressed::Wrote);
        assert_eq!(ui.message, "Paused Dune – 1 open chunks and sessions held");
        let e = ui.entry(entry).unwrap();
        assert_eq!((e.phase(), e.children[0].scheduled), (Some(Phase::Paused), None));
        assert_eq!(ui.buttons(), [Button::Back, Button::Resume, Button::Log, Button::Drop, Button::Edit]);
        ui.mode = Mode::Lists;
        assert!(screen(&mut ui, 50, 24).contains("‖ Dune  p. 142/604"));
        open(&mut ui, entry);

        assert_eq!(press_key(&mut ui, KeyCode::Char('z')), Some(Button::Resume));
        press(&rt, &mut store, &cfg, &mut ui, Button::Resume, &tx);
        let e = ui.entry(entry).unwrap();
        assert_eq!(e.phase(), Some(Phase::InProgress));
        assert!(e.children[0].scheduled.is_some(), "back on the plan");

        // Drop: short of the end, so the finish flow starts as dropped and can flip.
        assert_eq!(press_key(&mut ui, KeyCode::Char('d')), Some(Button::Drop));
        press(&rt, &mut store, &cfg, &mut ui, Button::Drop, &tx);
        assert!(screen(&mut ui, 50, 24).contains("Dune (dropped at p. 142/604): how did it feel?"));
        assert_eq!(ui.buttons(), [Button::Next, Button::Cancel, Button::AsFinished]);
        press(&rt, &mut store, &cfg, &mut ui, Button::AsFinished, &tx);
        assert_eq!(press_key(&mut ui, KeyCode::Tab), Some(Button::AsDropped));
        press(&rt, &mut store, &cfg, &mut ui, Button::AsDropped, &tx);
        press(&rt, &mut store, &cfg, &mut ui, Button::Next, &tx);
        assert_eq!(press(&rt, &mut store, &cfg, &mut ui, Button::Save, &tx), Pressed::Wrote);
        assert_eq!(ui.message, "Dropped Dune");
        assert!(!screen(&mut ui, 50, 24).contains("✗ Dune"), "finished entries are hidden until Done is on");
        press(&rt, &mut store, &cfg, &mut ui, Button::ShowDone, &tx);
        assert!(screen(&mut ui, 50, 24).contains("✗ Dune"));

        open(&mut ui, entry);
        assert_eq!(ui.buttons(), [Button::Back, Button::Again, Button::Edit]);
        press(&rt, &mut store, &cfg, &mut ui, Button::Again, &tx);
        let Mode::Detail(new) = ui.mode else { panic!("Again opens the new entry") };
        assert_ne!(new, entry);
        let n = ui.entry(new).unwrap();
        assert_eq!((n.phase(), n.num("page"), n.get("tend_previous").map(str::to_string)), (Some(Phase::InProgress), None, Some(format!("task:{entry}"))));
        let _ = std::fs::remove_dir_all(dir);
    }

    fn registry_types() -> Types {
        let toml = r#"
[apps.arrtui]
description = "media"
[apps.tend]
description = "books"
[types.film]
app = "arrtui"
area = "watching"
description = "a film"
action = ["arrtui", "act", "request", "film"]
[types.book]
app = "tend"
area = "reading"
description = "a book"
action = ["tend", "act", "book"]
split = "pages"
"#;
        let reg = tend::Registry::parse(toml, std::path::Path::new("test.toml")).unwrap();
        Types { reg, error: None, feelings: media::DEFAULT_FEELINGS.iter().map(|f| f.to_string()).collect() }
    }

    fn typed(ui: &mut Ui, text: &str) {
        for c in text.chars() {
            press_key(ui, KeyCode::Char(c));
        }
    }

    /// Tap the first cell showing `text`, as Termux sends a touch.
    fn tap_on(ui: &mut Ui, text: &str) -> Option<Button> {
        let s = screen(ui, 50, 40);
        let (x, y) = s
            .lines()
            .enumerate()
            .find_map(|(y, l)| l.find(text).map(|i| (l[..i].chars().count() as u16, y as u16)))
            .unwrap_or_else(|| panic!("{text} not on screen:\n{s}"));
        tap(ui, x, y)
    }

    /// forgelink's `J` from the phone, by taps: a film watched yesterday is logged finished on
    /// that day with its feelings and review, at the logged stage so only its lookup runs; a
    /// book read part-way is left open at its page with the part as a finished session.
    #[test]
    fn log_new_by_taps_finished_and_part_way() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let dir = std::env::temp_dir().join(format!("jot-ui-{}", uuid::Uuid::new_v4()));
        let mut store = rt.block_on(Store::open(&dir)).unwrap();
        let cfg = Config { server_url: None, client_id: None, encryption_secret_file: None, data_dir: Some(dir.clone()), feelings: None };
        let (tx, _rx) = mpsc::channel();
        let mut ui = Ui::new(registry_types());
        reload(&rt, &mut store, &mut ui);
        ui.mode = Mode::Lists;

        let b = tap_on(&mut ui, "Log new").unwrap();
        press(&rt, &mut store, &cfg, &mut ui, b, &tx);
        // Types in name order: book, film. One tap on film picks it and moves on.
        let next = tap_on(&mut ui, "film").unwrap();
        press(&rt, &mut store, &cfg, &mut ui, next, &tx);
        assert!(screen(&mut ui, 50, 40).contains("The film's title"));
        typed(&mut ui, "Heat (1995) @ yesterday");
        let next = tap_on(&mut ui, "Next").unwrap();
        press(&rt, &mut store, &cfg, &mut ui, next, &tx);
        // A film counts nothing, so feelings come straight after the title. All 27 fit.
        let s = screen(&mut ui, 50, 40);
        for f in media::DEFAULT_FEELINGS {
            assert!(s.contains(f), "{f} missing:\n{s}");
        }
        assert_eq!(tap_on(&mut ui, "awe"), None);
        assert_eq!(tap_on(&mut ui, "excitement"), None);
        let next = tap_on(&mut ui, "Next").unwrap();
        press(&rt, &mut store, &cfg, &mut ui, next, &tx);
        typed(&mut ui, "The diner scene");
        let save = tap_on(&mut ui, "Save").unwrap();
        assert_eq!(press(&rt, &mut store, &cfg, &mut ui, save, &tx), Pressed::Wrote);
        let yesterday = chrono::Local::now().date_naive() - chrono::Duration::days(1);
        assert_eq!(ui.message, format!("Logged Heat (1995) on {}", yesterday.format("%a %d %b")));
        assert!(matches!(ui.mode, Mode::Lists));
        let heat = ui.entries.iter().find(|e| e.title() == "Heat (1995)").expect("logged");
        assert!(heat.done);
        assert_eq!(heat.get("tend_stage"), Some("logged"));
        assert_eq!(heat.get("tend_type"), Some("film"));
        assert_eq!(heat.get("project"), Some("life.watching.heat-1995"));
        assert_eq!(heat.get("feelings"), Some("awe,excitement"));
        assert!(heat.props.contains_key("tag_forgelink"), "forgelink's own tag, so its Lists and Diary read it");
        let end = heat.get("end").and_then(|e| e.parse::<i64>().ok()).unwrap();
        assert_eq!(chrono::Local.timestamp_opt(end, 0).unwrap().date_naive(), yesterday, "ended on the day it was watched");
        assert_eq!(heat.notes.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>(), ["The diner scene"]);

        // A book read to p. 120 so far: open, at 120, with pp. 1–120 as a finished session.
        press(&rt, &mut store, &cfg, &mut ui, Button::LogNew, &tx);
        let next = tap_on(&mut ui, "book").unwrap();
        press(&rt, &mut store, &cfg, &mut ui, next, &tx);
        typed(&mut ui, "Dune");
        press(&rt, &mut store, &cfg, &mut ui, Button::Next, &tx);
        assert!(screen(&mut ui, 50, 40).contains("the page you stopped at"));
        typed(&mut ui, "120 40m");
        press(&rt, &mut store, &cfg, &mut ui, Button::Next, &tx);
        press(&rt, &mut store, &cfg, &mut ui, Button::Next, &tx);
        assert_eq!(press(&rt, &mut store, &cfg, &mut ui, Button::Save, &tx), Pressed::Wrote);
        assert_eq!(ui.message, "Logged Dune: pp. 1–120 – it's in Lists to carry on");
        let dune = ui.entries.iter().find(|e| e.title() == "Dune").expect("logged");
        assert!(!dune.done);
        assert_eq!((dune.num("page"), dune.finished, dune.get("tend_stage")), (Some(120), 1, Some("logged")));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// `@ yesterday` after where you stopped ends the session on that day.
    #[test]
    fn a_session_logged_for_yesterday_ends_yesterday() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let dir = std::env::temp_dir().join(format!("jot-ui-{}", uuid::Uuid::new_v4()));
        let mut store = rt.block_on(Store::open(&dir)).unwrap();
        let entry = uuid::Uuid::new_v4();
        let p = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<Vec<_>>();
        rt.block_on(store.apply(vec![Write::Create { uuid: entry, props: p(&[("description", "Dune"), ("project", "life.reading.dune"), ("tend_type", "book"), ("tend_stage", "task"), ("page", "142"), ("pages_total", "604")]) }])).unwrap();
        let cfg = Config { server_url: None, client_id: None, encryption_secret_file: None, data_dir: Some(dir.clone()), feelings: None };
        let (tx, _rx) = mpsc::channel();
        let mut ui = Ui::new(registry_types());
        reload(&rt, &mut store, &mut ui);
        open(&mut ui, entry);
        press(&rt, &mut store, &cfg, &mut ui, Button::Log, &tx);
        typed(&mut ui, "230 45m @ yesterday");
        for _ in 0..3 {
            let b = ui.buttons()[0];
            press(&rt, &mut store, &cfg, &mut ui, b, &tx);
        }
        let yesterday = chrono::Local::now().date_naive() - chrono::Duration::days(1);
        assert_eq!(ui.message, format!("Dune: 230/604 pages on {}", yesterday.format("%a %d %b")));
        let session = rt.block_on(store.replica_task_ended(entry)).unwrap();
        assert_eq!(chrono::Local.timestamp_opt(session, 0).unwrap().date_naive(), yesterday);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn buttons_wrap_onto_rows_that_fit() {
        let b = [Button::Back, Button::Log, Button::Finish, Button::Promote, Button::Retry, Button::Edit];
        assert_eq!(button_rows(80, &b, None).len(), 1);
        let rows = button_rows(40, &b, None);
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|r| r.iter().map(|b| b.label(false).len() as u16 + 4).sum::<u16>() <= 40));
    }
}
