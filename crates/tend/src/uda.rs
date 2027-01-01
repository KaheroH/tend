//! The Taskwarrior UDAs a tend task carries, and the stage and state values they hold.
//!
//! | UDA | Holds |
//! |---|---|
//! | `tend_type` | registry type name (`film`, `unlisted.scan`) |
//! | `tend_stage` | `inbox` (jotted, untriaged), `list` (wanted some day: looked up), `task` (in progress: acted on), `paused` (started, set aside), `logged` (watched or read ad hoc: only looked up) |
//! | `tend_state` | the action's last [`State`]; empty until the dispatcher first runs it |
//! | `tend_status` | the action's last one-line summary (`grabbed 43%`) |
//! | `tend_ref` | the external id the action resolved (`radarr:42`, `doi:10.1145/…`) |
//! | `tend_key` | dedupe key for follow-ups and scheduled runs |
//! | `tend_trace` | trace ID of the user action that last changed the task |
//! | `tend_file` | a file the action produced (a paper's PDF) |
//! | `tend_from`, `tend_to` | on a chunk of a media entry: the pages or episodes it covers |
//! | `tend_acted` | when the dispatcher first ran the type's action, so promoting again doesn't rerun it |
//! | `tend_outcome` | on a finished entry: `dropped` when it was given up part-way, else empty |
//! | `tend_previous` | on an entry read or watched again: `task:<uuid>` of the earlier one |
//!
//! Media entries also carry metadata the actions store, and what you log on them: see
//! [`MEDIA`]. Their names are plain (`year`, `runtime`), like the reading fields
//! (`author`, `pages_total`, `page`) forgelink already had.

use std::fmt;

pub const TYPE: &str = "tend_type";
pub const STAGE: &str = "tend_stage";
pub const STATE: &str = "tend_state";
pub const STATUS: &str = "tend_status";
pub const REF: &str = "tend_ref";
pub const KEY: &str = "tend_key";
pub const TRACE: &str = "tend_trace";
pub const FILE: &str = "tend_file";
pub const FROM: &str = "tend_from";
pub const TO: &str = "tend_to";
/// On an open reading or watching session: the weekdays it rolls on (`sat,sun`), or `daily`.
pub const DAYS: &str = "tend_days";
/// On a finished session or chunk: minutes it took, when given, for measured reading speed.
pub const MINUTES: &str = "tend_minutes";
/// When the dispatcher first ran the type's action (a date). Promoting clears an entry's state
/// so the action runs only while this is empty: the state is otherwise the lookup's.
pub const ACTED: &str = "tend_acted";
/// On a finished entry: `dropped` when it was finished before the end, else empty.
pub const OUTCOME: &str = "tend_outcome";
/// The `tend_outcome` of an entry given up part-way.
pub const DROPPED: &str = "dropped";
/// On an entry read or watched again: `task:<uuid>` of the finished entry it repeats.
pub const PREVIOUS: &str = "tend_previous";

pub const AUTHOR: &str = "author";
pub const PAGES_TOTAL: &str = "pages_total";
pub const PAGE: &str = "page";
/// Words in the whole text: counted from a paper's PDF, or set by hand on a book.
pub const WORDS_TOTAL: &str = "words_total";
/// The year it came out. Not `year`: Taskwarrior reads `year:1995` as description text rather
/// than an attribute, so `task modify` would rename the task.
pub const RELEASED: &str = "released";
/// Minutes: a film's length, or a series' episode length.
pub const RUNTIME: &str = "runtime";
pub const DIRECTOR: &str = "director";
/// Comma-separated, as the source lists them.
pub const GENRES: &str = "genres";
pub const OVERVIEW: &str = "overview";
pub const EPISODES_TOTAL: &str = "episodes_total";
pub const EPISODE: &str = "episode";
pub const ARTIST: &str = "artist";
pub const TRACKS: &str = "tracks";
pub const VENUE: &str = "venue";
pub const DOI: &str = "doi";
/// A game's developer or developers, comma-separated.
pub const DEVELOPER: &str = "developer";
/// Comma-separated platforms a game came out on, as the source names them.
pub const PLATFORMS: &str = "platforms";
/// Minutes so far: a game's time played (the sum of its finished sessions), or an audiobook's
/// position.
pub const PLAYED: &str = "played";
/// Minutes in all: a game's time to beat (IGDB's, or set by hand), or an audiobook's running
/// time (Audnexus's, or set by hand). The progress total for `split = "time"` and `"listen"`.
pub const LENGTH: &str = "length";
/// An audiobook's narrator or narrators, comma-separated.
pub const NARRATOR: &str = "narrator";
/// An audiobook's Audible ASIN (`B0C1234567`): what its lookup queries Audnexus with.
pub const ASIN: &str = "asin";
/// Comma-separated feelings logged on finishing a chunk or an entry, from forgelink's list.
pub const FEELINGS: &str = "feelings";

/// Every tend UDA as (name, Taskwarrior type, label).
pub const ALL: &[(&str, &str, &str)] = &[
    (TYPE, "string", "Type"),
    (STAGE, "string", "Stage"),
    (STATE, "string", "State"),
    (STATUS, "string", "Status"),
    (REF, "string", "Ref"),
    (KEY, "string", "Key"),
    (TRACE, "string", "Trace"),
    (FILE, "string", "File"),
    (FROM, "numeric", "From"),
    (TO, "numeric", "To"),
    (DAYS, "string", "Days"),
    (MINUTES, "numeric", "Minutes"),
    (ACTED, "date", "Acted"),
    (OUTCOME, "string", "Outcome"),
    (PREVIOUS, "string", "Previous"),
];

/// Media metadata and logging UDAs as (name, Taskwarrior type, label).
pub const MEDIA: &[(&str, &str, &str)] = &[
    (AUTHOR, "string", "Author"),
    (PAGES_TOTAL, "numeric", "Pages"),
    (PAGE, "numeric", "Page"),
    (WORDS_TOTAL, "numeric", "Words"),
    (RELEASED, "numeric", "Released"),
    (RUNTIME, "numeric", "Runtime"),
    (DIRECTOR, "string", "Director"),
    (GENRES, "string", "Genres"),
    (OVERVIEW, "string", "Overview"),
    (EPISODES_TOTAL, "numeric", "Episodes"),
    (EPISODE, "numeric", "Episode"),
    (ARTIST, "string", "Artist"),
    (TRACKS, "numeric", "Tracks"),
    (VENUE, "string", "Venue"),
    (DOI, "string", "DOI"),
    (DEVELOPER, "string", "Developer"),
    (PLATFORMS, "string", "Platforms"),
    (PLAYED, "numeric", "Played"),
    (LENGTH, "numeric", "Length"),
    (NARRATOR, "string", "Narrator"),
    (ASIN, "string", "ASIN"),
    (FEELINGS, "string", "Feelings"),
];

/// `rc.uda.<name>.type=…` and `.label=…` for every tend UDA, to pass before a `task` command
/// so it works on a host whose taskrc doesn't define them yet.
pub fn rc_overrides() -> Vec<String> {
    ALL.iter()
        .chain(MEDIA)
        .flat_map(|(name, ty, label)| [format!("rc.uda.{name}.type={ty}"), format!("rc.uda.{name}.label={label}")])
        .collect()
}

/// Where a task stands in the inbox → list → task flow.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stage {
    /// Jotted down (on the phone, usually) and not yet triaged.
    Inbox,
    /// Triaged into a typed list item: something to watch, hear or read some day. The type's
    /// `lookup` fills its fields; nothing is requested or fetched.
    List,
    /// Promoted, in progress: the type's action runs, and the task is planned like any other.
    Task,
    /// Started and set aside: off the plan, its open chunks unscheduled, its action not rerun.
    /// On a chunk or session it marks one held back with its paused entry.
    Paused,
    /// Logged ad hoc in forgelink: watched or read without being listed first. The type's
    /// `lookup` fills its fields, and its action never runs (nothing is requested or fetched).
    Logged,
}

impl Stage {
    pub fn as_str(self) -> &'static str {
        match self {
            Stage::Inbox => "inbox",
            Stage::List => "list",
            Stage::Task => "task",
            Stage::Paused => "paused",
            Stage::Logged => "logged",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "inbox" => Some(Stage::Inbox),
            "list" => Some(Stage::List),
            "task" => Some(Stage::Task),
            "paused" => Some(Stage::Paused),
            "logged" => Some(Stage::Logged),
            _ => None,
        }
    }
}

impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An action's state. Actions report all but `Running`, which only the dispatcher writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// The dispatcher has started the action and not heard back.
    Running,
    /// Handed to the owning service (added to Radarr, say), nothing found yet.
    Requested,
    /// The service is looking but has no release.
    Wanted,
    /// Downloading.
    Grabbed,
    /// Preparation is finished: playable in Jellyfin, the PDF on disk, a book's fields filled in.
    /// The task stays open, since it's still yours to watch, hear or read.
    Ready,
    /// The action is the whole task (a scheduled run). The dispatcher completes the task.
    Done,
    /// The action failed. The task stays open with the reason in `tend_status`.
    Failed,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Running => "running",
            State::Requested => "requested",
            State::Wanted => "wanted",
            State::Grabbed => "grabbed",
            State::Ready => "ready",
            State::Done => "done",
            State::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "running" => State::Running,
            "requested" => State::Requested,
            "wanted" => State::Wanted,
            "grabbed" => State::Grabbed,
            "ready" => State::Ready,
            "done" => State::Done,
            "failed" => State::Failed,
            _ => return None,
        })
    }

    /// No more follow checks after this state.
    pub fn is_terminal(self) -> bool {
        matches!(self, State::Ready | State::Done | State::Failed)
    }
}

impl fmt::Display for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overrides_cover_every_uda() {
        let rc = rc_overrides();
        assert_eq!(rc.len(), (ALL.len() + MEDIA.len()) * 2);
        assert!(rc.contains(&"rc.uda.episodes_total.type=numeric".to_string()));
        assert!(rc.contains(&"rc.uda.tend_stage.type=string".to_string()));
    }

    #[test]
    fn states_round_trip() {
        for s in [State::Running, State::Requested, State::Wanted, State::Grabbed, State::Ready, State::Done, State::Failed] {
            assert_eq!(State::parse(s.as_str()), Some(s));
        }
        assert!(State::Ready.is_terminal() && !State::Grabbed.is_terminal());
    }
}
