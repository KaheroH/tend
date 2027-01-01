//! Built-in actions for the types no other app owns: papers, books, audiobooks and games. Each reads the task from
//! stdin and prints one outcome, like any other action.

pub mod audiobook;
pub mod book;
pub mod game;
pub mod http;
pub mod paper;

use serde_json::Value;

/// What the user wrote: the description, minus a leading `paper:`/`book:` they may have typed.
pub fn subject(task: &Value) -> String {
    let d = crate::taskw::s(task, "description").trim();
    d.strip_prefix("paper:").or_else(|| d.strip_prefix("book:")).unwrap_or(d).trim().to_string()
}
