//! The Taskwarrior UDAs a tend task carries, and the stage and state values they hold.
//!
//! | UDA | Holds |
//! |---|---|
//! | `tend_type` | registry type name (`film`, `unlisted.scan`) |
//! | `tend_stage` | `inbox` (jotted, untriaged), `list` (wanted some day), `task` (acted on) |
//! | `tend_state` | the action's last [`State`]; empty until the dispatcher first runs it |
//! | `tend_status` | the action's last one-line summary (`grabbed 43%`) |
//! | `tend_ref` | the external id the action resolved (`radarr:42`, `doi:10.1145/…`) |
//! | `tend_key` | dedupe key for follow-ups and scheduled runs |
//! | `tend_trace` | trace ID of the user action that last changed the task |
//! | `tend_file` | a file the action produced (a paper's PDF) |

use std::fmt;

pub const TYPE: &str = "tend_type";
pub const STAGE: &str = "tend_stage";
pub const STATE: &str = "tend_state";
pub const STATUS: &str = "tend_status";
pub const REF: &str = "tend_ref";
pub const KEY: &str = "tend_key";
pub const TRACE: &str = "tend_trace";
pub const FILE: &str = "tend_file";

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
];

/// `rc.uda.<name>.type=…` and `.label=…` for every tend UDA, to pass before a `task` command
/// so it works on a host whose taskrc doesn't define them yet.
pub fn rc_overrides() -> Vec<String> {
    ALL.iter()
        .flat_map(|(name, ty, label)| [format!("rc.uda.{name}.type={ty}"), format!("rc.uda.{name}.label={label}")])
        .collect()
}

/// Where a task stands in the inbox → list → task flow.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stage {
    /// Jotted down (on the phone, usually) and not yet triaged.
    Inbox,
    /// Triaged into a typed list item: something to watch, hear or read some day.
    List,
    /// Promoted: the type's action runs, and the task is planned like any other.
    Task,
}

impl Stage {
    pub fn as_str(self) -> &'static str {
        match self {
            Stage::Inbox => "inbox",
            Stage::List => "list",
            Stage::Task => "task",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "inbox" => Some(Stage::Inbox),
            "list" => Some(Stage::List),
            "task" => Some(Stage::Task),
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
        assert_eq!(rc.len(), ALL.len() * 2);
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
