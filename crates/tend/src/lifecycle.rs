//! Where a media entry stands, and the moves between, as forgelink and jot both make them.
//!
//! ```text
//!  inbox ─triage─▶ list ─promote─▶ task ─pause─▶ paused   (task: not begun until something is logged)
//!                  ▲ (looked up)   (in progress)  │
//!                  └──── unmark, no progress ─────┤ unmark with progress: paused
//!                                  ▲ resume ──────┘
//!  task, paused ─finish─▶ finished   (at or past the end, or no end known)
//!               ─finish─▶ dropped    (before the end: `tend_outcome:dropped`)
//!  finished, dropped ─again─▶ a new entry in progress, `tend_previous` naming the old one
//! ```
//!
//! The writes themselves stay in each app (forgelink runs `task modify`, jot writes its
//! replica); what's here is what they agree on.

use crate::registry::Split;
use crate::uda::{self, Stage};

/// A media entry's place in Lists, in the order Lists shows them within a type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Phase {
    InProgress,
    Paused,
    Listed,
    Finished,
    Dropped,
}

impl Phase {
    /// From the entry's stage, whether it's finished, and its `tend_outcome`. Inbox notes and
    /// stageless tasks aren't media entries: `None`. An entry logged ad hoc and still open (read
    /// to p. 120 so far) is in progress.
    pub fn of(stage: Option<Stage>, done: bool, outcome: Option<&str>) -> Option<Phase> {
        let stage = stage?;
        if done {
            return match stage {
                Stage::Inbox => None,
                _ if outcome == Some(uda::DROPPED) => Some(Phase::Dropped),
                _ => Some(Phase::Finished),
            };
        }
        Some(match stage {
            Stage::Inbox => return None,
            Stage::List => Phase::Listed,
            Stage::Task | Stage::Logged => Phase::InProgress,
            Stage::Paused => Phase::Paused,
        })
    }

    /// One character for a row: `▸` in progress, `‖` paused, `○` listed, `✓` finished, `✗` dropped.
    pub fn mark(self) -> &'static str {
        match self {
            Phase::InProgress => "▸",
            Phase::Paused => "‖",
            Phase::Listed => "○",
            Phase::Finished => "✓",
            Phase::Dropped => "✗",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Phase::InProgress => "in progress",
            Phase::Paused => "paused",
            Phase::Listed => "listed",
            Phase::Finished => "finished",
            Phase::Dropped => "dropped",
        }
    }

    pub fn is_open(self) -> bool {
        matches!(self, Phase::InProgress | Phase::Paused | Phase::Listed)
    }

    pub const ALL: [Phase; 5] = [Phase::InProgress, Phase::Paused, Phase::Listed, Phase::Finished, Phase::Dropped];
}

/// How Lists groups an entry, in the order it shows them within a type: its phase, with in
/// progress split by whether anything was logged on it yet (progress, or a finished chunk or
/// session; the rule `unmark_to` uses).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Group {
    Begun,
    NotBegun,
    Paused,
    Listed,
    Finished,
    Dropped,
}

impl Group {
    pub fn of(phase: Phase, started: bool) -> Group {
        match phase {
            Phase::InProgress if started => Group::Begun,
            Phase::InProgress => Group::NotBegun,
            Phase::Paused => Group::Paused,
            Phase::Listed => Group::Listed,
            Phase::Finished => Group::Finished,
            Phase::Dropped => Group::Dropped,
        }
    }

    /// `▸` begun, `▹` in progress with nothing logged, then the phase's own mark.
    pub fn mark(self) -> &'static str {
        match self {
            Group::Begun => "▸",
            Group::NotBegun => "▹",
            Group::Paused => Phase::Paused.mark(),
            Group::Listed => Phase::Listed.mark(),
            Group::Finished => Phase::Finished.mark(),
            Group::Dropped => Phase::Dropped.mark(),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Group::Begun => "in progress",
            Group::NotBegun => "not begun",
            Group::Paused => Phase::Paused.label(),
            Group::Listed => Phase::Listed.label(),
            Group::Finished => Phase::Finished.label(),
            Group::Dropped => Phase::Dropped.label(),
        }
    }
}

/// Whether finishing an entry now drops it: it was started, its end is known, and progress
/// hasn't reached it. A film or a game with no length has no end to fall short of. Both apps
/// let you flip this when finishing.
pub fn drops(split: Option<Split>, done: u32, total: Option<u32>) -> bool {
    match (split, total) {
        (Some(_), Some(t)) => done < t,
        _ => false,
    }
}

/// Where unmarking an in-progress entry sends it: back to the list when nothing was logged on
/// it, else paused, since it was started.
pub fn unmark_to(started: bool) -> Stage {
    if started { Stage::Paused } else { Stage::List }
}

/// Whether promoting clears the entry's state and status. While the action has never run,
/// the state is the lookup's (or empty), and clearing it is what makes the dispatcher run the
/// action. Once it has run (`tend_acted`), promoting again keeps the action's state.
pub fn promote_clears(acted: bool) -> bool {
    !acted
}

/// Whether a field is copied onto the new entry when something is read or watched again:
/// everything about the work, nothing about the last time through it (progress, feelings,
/// the action's state, the link back).
pub fn carried(name: &str) -> bool {
    !matches!(
        name,
        uda::PAGE
            | uda::EPISODE
            | uda::PLAYED
            | uda::FEELINGS
            | uda::STAGE
            | uda::STATE
            | uda::STATUS
            | uda::TRACE
            | uda::ACTED
            | uda::OUTCOME
            | uda::PREVIOUS
            | uda::KEY
            | uda::FILE
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phases_come_from_stage_done_and_outcome() {
        assert_eq!(Phase::of(Some(Stage::List), false, None), Some(Phase::Listed));
        assert_eq!(Phase::of(Some(Stage::Task), false, None), Some(Phase::InProgress));
        assert_eq!(Phase::of(Some(Stage::Logged), false, None), Some(Phase::InProgress));
        assert_eq!(Phase::of(Some(Stage::Paused), false, None), Some(Phase::Paused));
        assert_eq!(Phase::of(Some(Stage::Task), true, None), Some(Phase::Finished));
        assert_eq!(Phase::of(Some(Stage::Logged), true, None), Some(Phase::Finished));
        assert_eq!(Phase::of(Some(Stage::Paused), true, Some("dropped")), Some(Phase::Dropped));
        assert_eq!(Phase::of(Some(Stage::Inbox), false, None), None);
        assert_eq!(Phase::of(None, false, None), None);
        assert!(Phase::InProgress < Phase::Paused && Phase::Paused < Phase::Listed && Phase::Listed < Phase::Finished);
    }

    #[test]
    fn in_progress_splits_by_whether_anything_was_logged() {
        assert_eq!(Group::of(Phase::InProgress, true), Group::Begun);
        assert_eq!(Group::of(Phase::InProgress, false), Group::NotBegun);
        assert_eq!(Group::of(Phase::Paused, true), Group::Paused);
        assert!(Group::Begun < Group::NotBegun && Group::NotBegun < Group::Paused);
        assert_eq!((Group::NotBegun.mark(), Group::NotBegun.label()), ("▹", "not begun"));
    }

    #[test]
    fn finishing_short_of_a_known_end_drops() {
        assert!(drops(Some(Split::Pages), 143, Some(428)));
        assert!(!drops(Some(Split::Pages), 428, Some(428)));
        assert!(!drops(Some(Split::Time), 600, None), "a game with no length");
        assert!(!drops(None, 0, None), "a film");
    }

    #[test]
    fn unmark_and_promote_rules() {
        assert_eq!(unmark_to(false), Stage::List);
        assert_eq!(unmark_to(true), Stage::Paused);
        assert!(promote_clears(false));
        assert!(!promote_clears(true));
    }

    #[test]
    fn again_carries_the_work_not_the_last_time_through() {
        for kept in ["author", "pages_total", "runtime", "overview", "genres", "tend_ref", "tend_type", "length"] {
            assert!(carried(kept), "{kept}");
        }
        for left in ["page", "episode", "played", "feelings", "tend_state", "tend_stage", "tend_acted", "tend_outcome", "tend_previous"] {
            assert!(!carried(left), "{left}");
        }
    }
}
