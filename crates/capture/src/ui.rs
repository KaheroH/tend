//! The screen, top to bottom: the note being typed, a row of buttons (Save, Sync, Flow, Quit,
//! and Delete once a note is picked), and the notes in this replica's inbox, newest first.
//! Taps hit-test against the rectangles drawn last frame.

use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

use color_eyre::eyre::Result;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Position, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Paragraph, Wrap},
};

use crate::store::{Config, Note, Store};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Button {
    Save,
    Sync,
    Flow,
    Quit,
    Delete,
}

enum SyncState {
    Never,
    Running,
    Ok { at: chrono::DateTime<chrono::Local>, sent: usize },
    Failed(String),
}

struct Ui {
    input: String,
    notes: Vec<Note>,
    cursor: Option<usize>,
    offset: usize,
    unsynced: usize,
    sync: SyncState,
    /// A delete waits for a second tap.
    confirm_delete: bool,
    flow_open: bool,
    buttons: Vec<(Rect, Button)>,
    list_area: Rect,
    message: String,
}

fn style_fg() -> Style {
    Style::new().fg(palette::tui::fg()).bg(palette::tui::bg())
}

pub fn run(cfg: Config, flow: flowmap::Flow) -> Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let dir = cfg.data_dir();
    let mut store = rt.block_on(Store::open(&dir))?;
    let (tx, rx) = mpsc::channel::<Result<usize, String>>();
    let mut ui = Ui {
        input: String::new(),
        notes: vec![],
        cursor: None,
        offset: 0,
        unsynced: 0,
        sync: SyncState::Never,
        confirm_delete: false,
        flow_open: false,
        buttons: vec![],
        list_area: Rect::default(),
        message: String::new(),
    };
    reload(&rt, &mut store, &mut ui);
    let mut view = flowmap::FlowView::new(flow);
    let mut terminal = ratatui::init();
    crossterm::execute!(std::io::stdout(), crossterm::event::EnableMouseCapture)?;
    // Sync at start, two seconds after each save, and every five minutes while open.
    let mut sync_at = Some(Instant::now());
    let res: Result<()> = (|| {
        loop {
            terminal.draw(|f| if ui.flow_open { view.render(f, f.area()) } else { draw(f, &mut ui) })?;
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
                    // Any tap closes the flow view: there's no Esc on a phone keyboard.
                    Event::Mouse(m) if matches!(m.kind, MouseEventKind::Down(_)) => ui.flow_open = false,
                    _ => {}
                }
                continue;
            }
            let button = match ev {
                Event::Key(k) if k.kind == KeyEventKind::Press => {
                    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
                    match k.code {
                        KeyCode::Enter => Some(Button::Save),
                        KeyCode::Char('c' | 'q') if ctrl => Some(Button::Quit),
                        KeyCode::Char('s') if ctrl => Some(Button::Sync),
                        KeyCode::Char('f') if ctrl => Some(Button::Flow),
                        KeyCode::Char('d') if ctrl => Some(Button::Delete),
                        KeyCode::Char(c) => {
                            ui.input.push(c);
                            None
                        }
                        KeyCode::Backspace => {
                            ui.input.pop();
                            None
                        }
                        KeyCode::Esc => {
                            ui.input.clear();
                            ui.cursor = None;
                            None
                        }
                        KeyCode::Down => move_cursor(&mut ui, 1),
                        KeyCode::Up => move_cursor(&mut ui, -1),
                        _ => None,
                    }
                }
                Event::Paste(s) => {
                    ui.input.push_str(&s);
                    None
                }
                Event::Mouse(m) => match m.kind {
                    MouseEventKind::Down(MouseButton::Left) => tap(&mut ui, m.column, m.row),
                    MouseEventKind::ScrollDown => move_cursor(&mut ui, 1),
                    MouseEventKind::ScrollUp => move_cursor(&mut ui, -1),
                    _ => None,
                },
                _ => None,
            };
            if button != Some(Button::Delete) {
                // A second tap anywhere else cancels a pending delete.
                if button.is_some() {
                    ui.confirm_delete = false;
                }
            }
            match button {
                Some(Button::Quit) => return Ok(()),
                Some(Button::Save) => {
                    let text = ui.input.trim().to_string();
                    if text.is_empty() {
                        ui.message = "Nothing to save".into();
                        continue;
                    }
                    match rt.block_on(store.jot(&text)) {
                        Ok(_) => {
                            ui.input.clear();
                            ui.message = format!("Saved: {text}");
                            sync_at = Some(Instant::now() + Duration::from_secs(2));
                        }
                        Err(e) => ui.message = format!("Not saved: {e}"),
                    }
                    reload(&rt, &mut store, &mut ui);
                }
                Some(Button::Sync) => start_sync(&cfg, &mut ui, tx.clone()),
                Some(Button::Flow) => ui.flow_open = true,
                Some(Button::Delete) => {
                    let Some(note) = ui.cursor.and_then(|i| ui.notes.get(i)).cloned() else { continue };
                    if !ui.confirm_delete {
                        ui.confirm_delete = true;
                        continue;
                    }
                    ui.confirm_delete = false;
                    match rt.block_on(store.delete(note.uuid)) {
                        Ok(()) => ui.message = format!("Deleted: {}", note.text),
                        Err(e) => ui.message = format!("Not deleted: {e}"),
                    }
                    ui.cursor = None;
                    reload(&rt, &mut store, &mut ui);
                    sync_at = Some(Instant::now() + Duration::from_secs(2));
                }
                None => {}
            }
        }
    })();
    let _ = crossterm::execute!(std::io::stdout(), crossterm::event::DisableMouseCapture);
    ratatui::restore();
    res
}

fn reload(rt: &tokio::runtime::Runtime, store: &mut Store, ui: &mut Ui) {
    match rt.block_on(store.inbox()) {
        Ok(n) => ui.notes = n,
        Err(e) => ui.message = format!("Couldn't read the inbox: {e}"),
    }
    ui.unsynced = rt.block_on(store.unsynced()).unwrap_or(0);
    if ui.cursor.is_some_and(|c| c >= ui.notes.len()) {
        ui.cursor = None;
    }
}

/// Sync on a thread of its own, with its own replica handle, so a slow mobile link never
/// freezes typing.
fn start_sync(cfg: &Config, ui: &mut Ui, tx: mpsc::Sender<Result<usize, String>>) {
    let server = match cfg.server() {
        Ok(s) => s,
        Err(e) => {
            tracing::info!(error = %e, "sync not configured: notes stay local");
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
            Err(e) => tracing::warn!(error = %format!("{e:#}"), "sync failed: notes stay local until the next try"),
        }
        let _ = tx.send(r.map_err(|e| format!("{e:#}")));
    });
}

fn move_cursor(ui: &mut Ui, delta: isize) -> Option<Button> {
    if ui.notes.is_empty() {
        return None;
    }
    let last = ui.notes.len() - 1;
    ui.cursor = Some(match ui.cursor {
        None => 0,
        Some(c) => c.saturating_add_signed(delta).min(last),
    });
    ui.confirm_delete = false;
    None
}

fn tap(ui: &mut Ui, x: u16, y: u16) -> Option<Button> {
    let p = Position { x, y };
    if let Some((_, b)) = ui.buttons.iter().find(|(r, _)| r.contains(p)) {
        return Some(*b);
    }
    // A tap on the list picks that note (inside the border).
    let inner = ui.list_area.inner(ratatui::layout::Margin { horizontal: 1, vertical: 1 });
    if inner.contains(p) {
        let i = ui.offset + usize::from(y - inner.y);
        if i < ui.notes.len() {
            ui.cursor = if ui.cursor == Some(i) { None } else { Some(i) };
            ui.confirm_delete = false;
        }
    }
    None
}

fn draw(f: &mut Frame, ui: &mut Ui) {
    let area = f.area();
    f.render_widget(Block::new().style(style_fg()), area);
    let input_h = (ui.input.chars().count() as u16 / area.width.saturating_sub(2).max(1) + 3).min(area.height / 3).max(3);
    let [input_a, buttons_a, list_a, msg_a] =
        Layout::vertical([Constraint::Length(input_h), Constraint::Length(3), Constraint::Min(3), Constraint::Length(1)]).areas(area);

    let status = match &ui.sync {
        SyncState::Never => "not synced yet".to_string(),
        SyncState::Running => "syncing…".into(),
        SyncState::Ok { at, sent } => format!("synced {} ({sent} sent)", at.format("%H:%M")),
        SyncState::Failed(e) => format!("offline: {e}"),
    };
    let status_style = match ui.sync {
        SyncState::Failed(_) => Style::new().fg(palette::tui::warn()),
        SyncState::Ok { .. } => Style::new().fg(palette::tui::ok()),
        _ => Style::new().fg(palette::tui::muted()),
    };
    let title = Line::from(vec![
        Span::styled(" jot ", Style::new().fg(palette::tui::accent())),
        Span::styled(format!("· {} unsynced · ", ui.unsynced), Style::new().fg(palette::tui::muted())),
        Span::styled(status, status_style),
        Span::raw(" "),
    ]);
    f.render_widget(
        Paragraph::new(format!("{}▏", ui.input))
            .wrap(Wrap { trim: false })
            .block(Block::bordered().title(title).border_style(Style::new().fg(palette::tui::info()))),
        input_a,
    );

    let mut labels: Vec<(Button, String)> = vec![
        (Button::Save, "Save".into()),
        (Button::Sync, "Sync".into()),
        (Button::Flow, "Flow".into()),
        (Button::Quit, "Quit".into()),
    ];
    if ui.cursor.is_some() {
        labels.push((Button::Delete, if ui.confirm_delete { "Delete?".into() } else { "Delete".into() }));
    }
    ui.buttons.clear();
    let cols = Layout::horizontal(labels.iter().map(|_| Constraint::Ratio(1, labels.len() as u32))).split(buttons_a);
    for ((b, label), rect) in labels.iter().zip(cols.iter()) {
        let color = match b {
            Button::Save => palette::tui::ok(),
            Button::Delete => palette::tui::error(),
            _ => palette::tui::subtle(),
        };
        f.render_widget(
            Paragraph::new(Line::styled(label.clone(), Style::new().fg(color).add_modifier(Modifier::BOLD)).centered())
                .block(Block::bordered().border_style(Style::new().fg(color))),
            *rect,
        );
        ui.buttons.push((*rect, *b));
    }

    ui.list_area = list_a;
    let rows = usize::from(list_a.height.saturating_sub(2));
    let cursor = ui.cursor.unwrap_or(0);
    ui.offset = flowmap::scroll::offset(ui.offset, cursor, ui.notes.len(), rows);
    let now = chrono::Utc::now();
    let lines: Vec<Line> = ui
        .notes
        .iter()
        .enumerate()
        .skip(ui.offset)
        .take(rows)
        .map(|(i, n)| {
            let age = n.entry.map(|e| {
                let m = (now - e).num_minutes();
                if m < 60 { format!("{m}m") } else if m < 48 * 60 { format!("{}h", m / 60) } else { format!("{}d", m / 1440) }
            });
            let mut l = Line::from(vec![
                Span::styled("• ", Style::new().fg(palette::tui::accent())),
                Span::raw(n.text.clone()),
                Span::styled(format!("  {}", age.unwrap_or_default()), Style::new().fg(palette::tui::muted())),
            ]);
            if ui.cursor == Some(i) {
                l = l.patch_style(Style::new().bg(palette::tui::selection()));
            }
            l
        })
        .collect();
    f.render_widget(
        Paragraph::new(lines).block(
            Block::bordered()
                .title(format!(" Inbox ({}) – tap a note to pick it ", ui.notes.len()))
                .border_style(Style::new().fg(palette::tui::muted())),
        ),
        list_a,
    );
    f.render_widget(Line::styled(ui.message.clone(), Style::new().fg(palette::tui::subtle())), msg_a);
}
