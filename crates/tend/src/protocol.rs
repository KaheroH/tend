//! How the dispatcher and an action talk.
//!
//! The dispatcher starts the action's command with:
//!
//! - the task as `task export` prints it, one JSON object, on stdin;
//! - [`crate::TRACE_ENV`] set to the trace ID that started this run, and [`crate::TYPE_ENV`] to
//!   the type name.
//!
//! A `protocol = "json"` action prints one [`Outcome`] on stdout and exits 0. Anything it logs
//! goes to its own log file, never stdout. A non-zero exit, or stdout that isn't an `Outcome`,
//! counts as `failed`, with the last stderr line as the reason.
//!
//! ```json
//! {"state":"requested","summary":"Radarr: added Heat (1995), searching",
//!  "fields":{"tend_ref":"radarr:42"},
//!  "followups":[{"key":"unlisted:spokeo:manual","description":"Check spokeo by hand"}]}
//! ```

use std::{collections::BTreeMap, io::Read as _};

use serde::{Deserialize, Serialize};

use crate::State;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub state: State,
    /// One line for `tend_status`. It's also annotated on the task when the state changes.
    #[serde(default)]
    pub summary: String,
    /// UDAs (or `project`, `description`) to set on the task, e.g. `tend_ref`, `author`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, String>,
    /// Tasks the run found for you to do. Created once per `key` while one is pending.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub followups: Vec<Followup>,
    /// Follow-up types this run reports in full: a pending task of one of these types whose
    /// `tend_key` isn't among `followups` was dealt with in the app, so it's completed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settles: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Followup {
    /// Stable across runs (`unlisted:spokeo:manual-check`), so a repeat finding doesn't make a
    /// second task. Stored in `tend_key`.
    pub key: String,
    pub description: String,
    /// Registry type to give the task (usually an `on = "none"` type of the same app).
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub ty: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotation: Option<String>,
    /// Taskwarrior date expression (`today+30d`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<String>,
}

impl Outcome {
    pub fn new(state: State, summary: impl Into<String>) -> Self {
        Self { state, summary: summary.into(), fields: BTreeMap::new(), followups: Vec::new(), settles: Vec::new() }
    }

    pub fn field(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.fields.insert(key.into(), value.into());
        self
    }

    /// The outcome as the one line an action prints.
    pub fn to_line(&self) -> String {
        serde_json::to_string(self).expect("Outcome holds only strings and enums")
    }

    /// Print the outcome to stdout: the last thing an action does.
    pub fn emit(&self) {
        println!("{}", self.to_line());
    }

    /// Read an action's stdout. The last non-empty line is the outcome, so a stray line before
    /// it doesn't lose the run.
    pub fn parse(stdout: &str) -> Result<Self, serde_json::Error> {
        let line = stdout.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("");
        serde_json::from_str(line)
    }
}

/// The task the dispatcher handed this action, read from stdin.
pub fn read_task() -> std::io::Result<serde_json::Value> {
    let mut buf = String::new();
    std::io::stdin().read_to_string(&mut buf)?;
    serde_json::from_str(&buf).map_err(std::io::Error::other)
}

/// The trace ID the dispatcher passed in, if any.
pub fn trace_from_env() -> Option<String> {
    std::env::var(crate::TRACE_ENV).ok().filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_skips_noise() {
        let o = Outcome::new(State::Requested, "added").field("tend_ref", "radarr:42");
        let out = format!("warming up\n{}\n\n", o.to_line());
        assert_eq!(Outcome::parse(&out).unwrap(), o);
    }

    #[test]
    fn followups_parse_with_type_key() {
        let o: Outcome =
            serde_json::from_str(r#"{"state":"done","followups":[{"key":"k","description":"d","type":"unlisted.manual"}]}"#).unwrap();
        assert_eq!(o.followups[0].ty.as_deref(), Some("unlisted.manual"));
        assert!(o.summary.is_empty());
    }
}
