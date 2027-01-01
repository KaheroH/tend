//! The directory of apps and the task types they own.
//!
//! The file is `~/.config/tend/registry.toml` (or `$TEND_REGISTRY`). On the personal hosts the
//! NixOS module writes it from each app's declaration, so an app joins tend by declaring itself
//! in its own module. The format:
//!
//! ```toml
//! [apps.arrtui]
//! description = "Sonarr, Radarr, Lidarr and the rest of nixflix"
//! host = "htpc"                       # where it runs; forgelink launches over ssh from elsewhere
//! launch = ["arrtui"]
//! units = ["radarr.service", "sonarr.service", "lidarr.service"]
//!
//! [types.film]
//! app = "arrtui"
//! description = "A film to watch"
//! area = "watching"                   # list items live under life.watching.<slug>
//! on = "promote"                      # run the action when the item becomes a task
//! action = ["arrtui", "act", "request", "film"]
//! follow = ["arrtui", "act", "status", "film"]
//! follow_every = "15m"
//!
//! [types.book]
//! app = "tend"
//! area = "reading"
//! action = ["tend", "act", "book"]
//! split = "pages"                     # forgelink's b splits what's left into page chunks
//!
//! [types.game]
//! app = "tend"
//! area = "playing"
//! action = ["tend", "act", "game"]
//! split = "time"                      # timed sessions: progress is minutes played
//!
//! [types."unlisted.scan"]
//! app = "unlisted"
//! on = "schedule"                     # run when the task's scheduled time comes
//! action = ["unlisted", "scan"]
//! protocol = "exit"                   # exit status, not JSON
//! timer = "tend-schedule-unlisted.scan.timer"
//! ```
//!
//! List types made in forgelink go in a second file, `types.toml` beside the registry (or
//! `$TEND_TYPES`). They have a name, an area and a progress kind, and no commands, so the
//! dispatcher never acts on them:
//!
//! ```toml
//! [types.boardgame]
//! description = "a board game to play"
//! area = "playing"
//! split = "time"                      # optional: pages, episodes, time or listen
//! ```
//!
//! They join the registry as `on = "none"` types of app `tend`. A name the registry already
//! defines is refused rather than overridden.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};

use serde::{Deserialize, Serialize};

/// Environment variable that points at a registry file other than the default.
pub const PATH_ENV: &str = "TEND_REGISTRY";
/// Environment variable that points at the list types file other than `types.toml` beside the
/// registry.
pub const TYPES_ENV: &str = "TEND_TYPES";
/// The app local list types belong to.
pub const LOCAL_APP: &str = "tend";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("reading {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("parsing {path}: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error("{path}: type {ty:?} names app {app:?}, which isn't in [apps]")]
    UnknownApp { path: PathBuf, ty: String, app: String },
    #[error("{path}: type {ty:?}: {what}")]
    Invalid { path: PathBuf, ty: String, what: String },
    #[error("writing {path}: {source}")]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Registry {
    #[serde(default)]
    pub apps: BTreeMap<String, App>,
    #[serde(default)]
    pub types: BTreeMap<String, TaskType>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct App {
    #[serde(default)]
    pub description: String,
    /// Host the app runs on. `None` means it runs wherever forgelink does.
    #[serde(default)]
    pub host: Option<String>,
    /// Command that opens the app's own interface. Empty for headless apps.
    #[serde(default)]
    pub launch: Vec<String>,
    /// systemd units (system or user) whose state the directory shows.
    #[serde(default)]
    pub units: Vec<String>,
    #[serde(default)]
    pub repo: Option<String>,
}

/// When the dispatcher runs a type's action.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Trigger {
    /// When a list item is promoted to a task (`tend_stage:task`, no state yet).
    #[default]
    Promote,
    /// When a task's `scheduled` time has come. Timers create these with `tend schedule`.
    Schedule,
    /// Never: the type only names tasks (things an app needs you to do) for the directory.
    None,
}

/// How an action reports back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    /// One [`crate::Outcome`] JSON object on stdout.
    #[default]
    Json,
    /// Exit status only: 0 is `done` with the last stdout line as the summary, anything else is
    /// `failed` with the last stderr line. For commands that predate tend.
    Exit,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskType {
    pub app: String,
    #[serde(default)]
    pub description: String,
    /// forgelink area a list item of this type lives in (`life.<area>.<slug>`).
    #[serde(default)]
    pub area: Option<String>,
    #[serde(default)]
    pub on: Trigger,
    #[serde(default)]
    pub action: Vec<String>,
    /// Fills in an entry logged ad hoc (`tend_stage:logged`): metadata only, never a request or a
    /// download. Same protocol as `action`. Empty: logged entries of this type keep what you typed.
    #[serde(default)]
    pub lookup: Vec<String>,
    /// Run after a non-terminal outcome, every `follow_every`, until a terminal state.
    #[serde(default)]
    pub follow: Vec<String>,
    #[serde(default)]
    pub follow_every: Option<String>,
    #[serde(default)]
    pub protocol: Protocol,
    /// Longest an action may run before the dispatcher kills it. Default 10m.
    #[serde(default)]
    pub timeout: Option<String>,
    /// The systemd timer that schedules this type, for the directory.
    #[serde(default)]
    pub timer: Option<String>,
    /// What an entry of this type is split into chunks by, if anything.
    #[serde(default)]
    pub split: Option<Split>,
    /// Defined in `types.toml` (made in forgelink) rather than the registry.
    #[serde(skip)]
    pub local: bool,
}

/// A list type from `types.toml`: what forgelink's window can define. No commands.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalType {
    #[serde(default)]
    pub description: String,
    pub area: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<Split>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalTypes {
    #[serde(default)]
    pub types: BTreeMap<String, LocalType>,
}

impl LocalType {
    fn task_type(&self) -> TaskType {
        TaskType {
            app: LOCAL_APP.into(),
            description: self.description.clone(),
            area: Some(self.area.clone()),
            on: Trigger::None,
            split: self.split,
            local: true,
            ..TaskType::default()
        }
    }
}

/// Lowercase letters, digits, `-` and `_`, starting with a letter: `boardgame`, `tabletop-rpg`.
/// No dots, which namespace an app's own types (`unlisted.scan`).
pub fn valid_name(name: &str) -> bool {
    name.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// The unit a media entry is read or watched in, and the UDAs that count it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Split {
    Pages,
    Episodes,
    /// Minutes played: a span `from..=to` covers `to - from + 1` minutes, so sessions, chunks
    /// and the Diary count time the way they count pages.
    Time,
    /// An audiobook's position in minutes: like pages, a session gives where you stopped
    /// (`5h10m`) and the entry ends at its length, but it's counted and shown as time.
    Listen,
}

impl Split {
    /// (progress so far, total): `page` and `pages_total`, or `episode` and `episodes_total`.
    pub fn fields(self) -> (&'static str, &'static str) {
        match self {
            Split::Pages => (crate::uda::PAGE, crate::uda::PAGES_TOTAL),
            Split::Episodes => (crate::uda::EPISODE, crate::uda::EPISODES_TOTAL),
            Split::Time | Split::Listen => (crate::uda::PLAYED, crate::uda::LENGTH),
        }
    }

    /// `pp. 101–200` or `ep. 4–6` (a single one is `p. 7`, `ep. 4`); for time, the minutes the
    /// span covers (`1h30m`); for listening, the positions it runs between (`1h–2h30m`).
    pub fn span(self, from: u32, to: u32) -> String {
        let (one, many) = match self {
            Split::Pages => ("p.", "pp."),
            Split::Episodes => ("ep.", "ep."),
            Split::Time => return minutes(to.saturating_sub(from) + 1),
            Split::Listen => return format!("{}–{}", position(from.saturating_sub(1)), position(to)),
        };
        if from == to { format!("{one} {from}") } else { format!("{many} {from}–{to}") }
    }

    pub fn noun(self) -> &'static str {
        match self {
            Split::Pages => "pages",
            Split::Episodes => "episodes",
            Split::Time | Split::Listen => "minutes",
        }
    }

    /// What an open session says: `Read Dune`, `Watch Severance`.
    pub fn verb(self) -> &'static str {
        match self {
            Split::Pages => "Read",
            Split::Episodes => "Watch",
            Split::Time => "Play",
            Split::Listen => "Listen to",
        }
    }

    /// Where you stopped, as a session's prompt names it.
    pub fn place(self) -> &'static str {
        match self {
            Split::Pages => "page",
            Split::Episodes => "episode",
            Split::Time => "minute",
            Split::Listen => "position",
        }
    }

    /// The name `split` takes in the registry: `pages`, `episodes`, `time`, `listen`.
    pub fn as_str(self) -> &'static str {
        match self {
            Split::Pages => "pages",
            Split::Episodes => "episodes",
            Split::Time => "time",
            Split::Listen => "listen",
        }
    }

    /// Whether progress is minutes, typed and shown as `1h30m` rather than a bare number.
    pub fn timed(self) -> bool {
        matches!(self, Split::Time | Split::Listen)
    }

    /// A progress value as shown: `143`, or `5h10m` when it's minutes.
    pub fn amount(self, n: u32) -> String {
        if self.timed() { position(n) } else { n.to_string() }
    }

    /// Progress as a message gives it: `310/702 pages`, `310 pages`, or for minutes `5h10m/11h42m`.
    pub fn of(self, n: u32, total: Option<u32>) -> String {
        match (self.timed(), total) {
            (true, Some(t)) => format!("{}/{}", self.amount(n), self.amount(t)),
            (true, None) => self.amount(n),
            (false, Some(t)) => format!("{n}/{t} {}", self.noun()),
            (false, None) => format!("{n} {}", self.noun()),
        }
    }

    /// The whole of it, when a chunk reaches the end: `all 604 pages`, `all 11h42m`.
    pub fn all(self, total: u32) -> String {
        if self.timed() { format!("all {}", self.amount(total)) } else { format!("all {total} {}", self.noun()) }
    }
}

/// A place in minutes, `0` included: `0m`, `45m`, `5h10m`.
pub fn position(m: u32) -> String {
    if m == 0 { "0m".into() } else { minutes(m) }
}

/// `45m`, `1h`, `1h30m`.
pub fn minutes(m: u32) -> String {
    match (m / 60, m % 60) {
        (0, m) => format!("{m}m"),
        (h, 0) => format!("{h}h"),
        (h, m) => format!("{h}h{m}m"),
    }
}

impl TaskType {
    pub fn follow_interval(&self) -> Duration {
        self.follow_every.as_deref().and_then(parse_duration).unwrap_or(Duration::from_secs(15 * 60))
    }

    pub fn timeout(&self) -> Duration {
        self.timeout.as_deref().and_then(parse_duration).unwrap_or(Duration::from_secs(10 * 60))
    }

    /// Something to list (has an area) rather than a job.
    pub fn is_listable(&self) -> bool {
        self.area.is_some()
    }
}

impl Registry {
    /// `$TEND_REGISTRY`, else `$XDG_CONFIG_HOME/tend/registry.toml`.
    pub fn path() -> PathBuf {
        if let Some(p) = std::env::var_os(PATH_ENV) {
            return PathBuf::from(p);
        }
        dirs::config_dir().unwrap_or_else(|| PathBuf::from("~/.config")).join("tend").join("registry.toml")
    }

    /// `$TEND_TYPES`, else `types.toml` beside the registry.
    pub fn types_path() -> PathBuf {
        if let Some(p) = std::env::var_os(TYPES_ENV) {
            return PathBuf::from(p);
        }
        Self::path().with_file_name("types.toml")
    }

    pub fn load() -> Result<Self, Error> {
        Self::load_from(&Self::path())
    }

    /// The registry at `path`, with the list types from [`Self::types_path`] merged in.
    #[tracing::instrument(level = "info", fields(apps = tracing::field::Empty, types = tracing::field::Empty, local = tracing::field::Empty, peer = "registry_file"), err(Display))]
    pub fn load_from(path: &Path) -> Result<Self, Error> {
        let text = std::fs::read_to_string(path).map_err(|source| Error::Read { path: path.into(), source })?;
        let mut reg = Self::parse(&text, path)?;
        let types_path = Self::types_path();
        let local = read_local(&types_path)?;
        let n = local.types.len();
        reg.merge_local(&local, &types_path)?;
        let span = tracing::Span::current();
        span.record("apps", reg.apps.len());
        span.record("types", reg.types.len());
        span.record("local", n);
        Ok(reg)
    }

    /// Add `local`'s types as `on = "none"` types of [`LOCAL_APP`]. A name the registry already
    /// has, or one that isn't [`valid_name`], is an error: nothing is overridden silently.
    pub fn merge_local(&mut self, local: &LocalTypes, path: &Path) -> Result<(), Error> {
        for (name, lt) in &local.types {
            let bad = |what: &str| Error::Invalid { path: path.into(), ty: name.clone(), what: what.into() };
            if !valid_name(name) {
                return Err(bad("a list type's name is lowercase letters, digits, - and _, starting with a letter"));
            }
            if !valid_name(&lt.area) {
                return Err(bad("an area is lowercase letters, digits, - and _, starting with a letter"));
            }
            if self.types.contains_key(name) {
                return Err(bad("the registry defines it already: rename one of them"));
            }
            self.types.insert(name.clone(), lt.task_type());
        }
        if !local.types.is_empty() && !self.apps.contains_key(LOCAL_APP) {
            tracing::info!("no tend app in the registry: adding one, so the local list types have an owner in the directory");
            self.apps.insert(LOCAL_APP.into(), App { description: "list types made in forgelink".into(), ..App::default() });
        }
        if !local.types.is_empty() {
            tracing::info!(path = %path.display(), types = local.types.len(), "merged list types from types.toml: on = none under app tend, so they're listed and never acted on");
        }
        Ok(())
    }

    pub fn parse(text: &str, path: &Path) -> Result<Self, Error> {
        let reg: Registry = toml::from_str(text).map_err(|source| Error::Parse { path: path.into(), source })?;
        for (name, ty) in &reg.types {
            let bad = |what: &str| Error::Invalid { path: path.into(), ty: name.clone(), what: what.into() };
            if !reg.apps.contains_key(&ty.app) {
                return Err(Error::UnknownApp { path: path.into(), ty: name.clone(), app: ty.app.clone() });
            }
            if ty.on != Trigger::None && ty.action.is_empty() {
                return Err(bad("has a trigger but no action"));
            }
            for (key, val) in [("follow_every", &ty.follow_every), ("timeout", &ty.timeout)] {
                if let Some(v) = val
                    && parse_duration(v).is_none()
                {
                    return Err(bad(&format!("{key} {v:?} isn't a duration like 30s, 15m, 2h or 1d")));
                }
            }
            if !ty.follow.is_empty() && ty.protocol == Protocol::Exit {
                return Err(bad("follow needs protocol = \"json\": an exit status can't say \"not yet\""));
            }
        }
        Ok(reg)
    }

    /// The registry, or an empty one when the file is missing or broken. The reason is logged
    /// and returned, so a caller can show it rather than fail.
    pub fn load_or_empty() -> (Self, Option<String>) {
        let path = Self::path();
        match Self::load_from(&path) {
            Ok(r) => (r, None),
            Err(e) => {
                tracing::warn!(path = %path.display(), error = %e, "registry unusable: carrying on with no apps or types, so nothing is dispatched or listed");
                (Self::default(), Some(e.to_string()))
            }
        }
    }

    /// Types an app owns, in name order.
    pub fn types_of<'a>(&'a self, app: &'a str) -> impl Iterator<Item = (&'a String, &'a TaskType)> + 'a {
        self.types.iter().filter(move |(_, t)| t.app == app)
    }

    /// Types a list item can be triaged into (those with an area), in name order.
    pub fn listable(&self) -> impl Iterator<Item = (&String, &TaskType)> {
        self.types.iter().filter(|(_, t)| t.is_listable())
    }
}

/// The list types in `path`; none when the file doesn't exist.
#[tracing::instrument(level = "debug", fields(peer = "types_file"), err(Display))]
pub fn read_local(path: &Path) -> Result<LocalTypes, Error> {
    match std::fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text).map_err(|source| Error::Parse { path: path.into(), source }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            tracing::debug!(path = %path.display(), "no types.toml: only the registry's types");
            Ok(LocalTypes::default())
        }
        Err(source) => Err(Error::Read { path: path.into(), source }),
    }
}

const LOCAL_HEADER: &str = "# List types made in forgelink (tend's types.toml). Each is listed and never acted on.\n\
# forgelink rewrites this file whole, so comments below this header aren't kept.\n\n";

/// Write `types` to `path`, following a symlink to the file it points at (home-manager links
/// this one out of the Nix store, into the nixos repo), through a temporary file and a rename.
/// A target in the Nix store is refused: it's read-only, and a rebuild would put it back.
#[tracing::instrument(level = "info", skip(types), fields(types = types.types.len(), peer = "types_file"), err(Display))]
pub fn write_local(path: &Path, types: &LocalTypes) -> Result<PathBuf, Error> {
    let target = resolve(path);
    let werr = |source| Error::Write { path: target.clone(), source };
    if target.starts_with("/nix/store") {
        return Err(werr(std::io::Error::new(
            std::io::ErrorKind::ReadOnlyFilesystem,
            "it's in the Nix store: link it out of the store (mkOutOfStoreSymlink) to edit it here",
        )));
    }
    let body = toml::to_string_pretty(types).map_err(|e| werr(std::io::Error::other(e)))?;
    let tmp = target.with_extension("toml.tmp");
    std::fs::write(&tmp, format!("{LOCAL_HEADER}{body}")).map_err(werr)?;
    std::fs::rename(&tmp, &target).map_err(werr)?;
    tracing::info!(path = %path.display(), target = %target.display(), "types.toml written through its link, via a temporary file and a rename");
    Ok(target)
}

/// The file `path` names: through its links, including a link whose target doesn't exist yet
/// (a new types.toml), which `canonicalize` refuses.
fn resolve(path: &Path) -> PathBuf {
    let mut p = path.to_path_buf();
    for _ in 0..16 {
        match std::fs::read_link(&p) {
            Ok(next) => p = if next.is_absolute() { next } else { p.parent().unwrap_or(Path::new("/")).join(next) },
            Err(_) => break,
        }
    }
    p
}

/// `30s`, `15m`, `2h`, `1d`; a bare number is seconds.
pub fn parse_duration(s: &str) -> Option<Duration> {
    let s = s.trim();
    let (num, unit) = s.find(|c: char| !c.is_ascii_digit()).map_or((s, ""), |i| s.split_at(i));
    let n: u64 = num.parse().ok()?;
    let mult = match unit {
        "" | "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        _ => return None,
    };
    Some(Duration::from_secs(n.checked_mul(mult)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = r#"
[apps.arrtui]
description = "media"
host = "htpc"
launch = ["arrtui"]
units = ["radarr.service"]

[apps.unlisted]
launch = ["unlisted"]

[types.film]
app = "arrtui"
area = "watching"
action = ["arrtui", "act", "request", "film"]
follow = ["arrtui", "act", "status", "film"]
follow_every = "10m"

[types.series]
app = "arrtui"
area = "watching"
action = ["arrtui", "act", "request", "series"]
split = "episodes"

[types."unlisted.scan"]
app = "unlisted"
on = "schedule"
action = ["unlisted", "scan"]
protocol = "exit"

[types."unlisted.manual"]
app = "unlisted"
on = "none"
"#;

    #[test]
    fn parses_the_documented_shape() {
        let r = Registry::parse(EXAMPLE, Path::new("t.toml")).unwrap();
        assert_eq!(r.apps.len(), 2);
        let film = &r.types["film"];
        assert_eq!(film.on, Trigger::Promote);
        assert_eq!(film.protocol, Protocol::Json);
        assert_eq!(film.follow_interval(), Duration::from_secs(600));
        assert_eq!(film.timeout(), Duration::from_secs(600));
        assert_eq!(r.types["unlisted.scan"].on, Trigger::Schedule);
        assert_eq!(r.types_of("unlisted").count(), 2);
        assert_eq!(r.listable().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["film", "series"]);
        assert_eq!(film.split, None);
        assert_eq!(r.types["series"].split, Some(Split::Episodes));
        assert_eq!(Split::Episodes.fields(), ("episode", "episodes_total"));
        assert_eq!(Split::Pages.span(101, 200), "pp. 101–200");
        assert_eq!(Split::Pages.span(7, 7), "p. 7");
    }

    #[test]
    fn rejects_inconsistent_types() {
        let unknown = "[types.x]\napp = \"nope\"\naction = [\"x\"]\n";
        assert!(matches!(Registry::parse(unknown, Path::new("t")), Err(Error::UnknownApp { .. })));
        let no_action = "[apps.a]\n[types.x]\napp = \"a\"\n";
        assert!(matches!(Registry::parse(no_action, Path::new("t")), Err(Error::Invalid { .. })));
        let exit_follow = "[apps.a]\n[types.x]\napp = \"a\"\naction = [\"x\"]\nfollow = [\"y\"]\nprotocol = \"exit\"\n";
        assert!(matches!(Registry::parse(exit_follow, Path::new("t")), Err(Error::Invalid { .. })));
        let bad_dur = "[apps.a]\n[types.x]\napp = \"a\"\naction = [\"x\"]\ntimeout = \"soon\"\n";
        assert!(matches!(Registry::parse(bad_dur, Path::new("t")), Err(Error::Invalid { .. })));
        let typo = "[apps.a]\nlanuch = [\"a\"]\n";
        assert!(matches!(Registry::parse(typo, Path::new("t")), Err(Error::Parse { .. })));
    }

    #[test]
    fn local_types_join_as_listed_types_and_never_override() {
        let mut r = Registry::parse(EXAMPLE, Path::new("t.toml")).unwrap();
        let local: LocalTypes = toml::from_str("[types.boardgame]\ndescription = \"a board game\"\narea = \"playing\"\nsplit = \"time\"\n").unwrap();
        r.merge_local(&local, Path::new("types.toml")).unwrap();
        let b = &r.types["boardgame"];
        assert!(b.local && b.is_listable());
        assert_eq!((b.on, b.app.as_str(), b.split), (Trigger::None, LOCAL_APP, Some(Split::Time)));
        assert!(r.apps.contains_key(LOCAL_APP), "an owner is added for the directory");
        let clash: LocalTypes = toml::from_str("[types.film]\narea = \"watching\"\n").unwrap();
        assert!(matches!(r.merge_local(&clash, Path::new("t")), Err(Error::Invalid { .. })));
        let dotted: LocalTypes = toml::from_str("[types.\"a.b\"]\narea = \"x\"\n").unwrap();
        assert!(matches!(r.merge_local(&dotted, Path::new("t")), Err(Error::Invalid { .. })));
        assert!(toml::from_str::<LocalTypes>("[types.x]\narea = \"x\"\naction = [\"rm\"]\n").is_err(), "no commands");
    }

    #[test]
    fn local_types_round_trip_through_a_link() {
        let dir = std::env::temp_dir().join(format!("tend-types-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let real = dir.join("real.toml");
        let link = dir.join("types.toml");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let mut t = LocalTypes::default();
        t.types.insert("boardgame".into(), LocalType { description: "a board game".into(), area: "playing".into(), split: Some(Split::Time) });
        assert_eq!(write_local(&link, &t).unwrap(), real, "a link to a file not made yet still writes the target");
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "the link is kept");
        assert_eq!(read_local(&link).unwrap(), t);
        assert_eq!(read_local(&dir.join("missing.toml")).unwrap(), LocalTypes::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn time_spans_count_minutes() {
        assert_eq!(Split::Time.span(1, 90), "1h30m");
        assert_eq!(Split::Time.span(91, 135), "45m");
        assert_eq!(Split::Time.span(1, 120), "2h");
        assert_eq!(Split::Time.fields(), ("played", "length"));
        assert_eq!(Split::Listen.fields(), ("played", "length"));
        assert_eq!(Split::Listen.span(61, 150), "1h–2h30m");
        assert_eq!(Split::Listen.span(1, 45), "0m–45m");
        assert_eq!((Split::Listen.amount(310), Split::Pages.amount(310)), ("5h10m".to_string(), "310".to_string()));
        assert_eq!((Split::Listen.of(310, Some(702)), Split::Pages.of(310, Some(702))), ("5h10m/11h42m".to_string(), "310/702 pages".to_string()));
        assert_eq!((Split::Listen.all(702), Split::Pages.all(604)), ("all 11h42m".to_string(), "all 604 pages".to_string()));
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("90"), Some(Duration::from_secs(90)));
        assert_eq!(parse_duration("2h"), Some(Duration::from_secs(7200)));
        assert_eq!(parse_duration("1d"), Some(Duration::from_secs(86_400)));
        assert_eq!(parse_duration("5w"), None);
        assert_eq!(parse_duration("m"), None);
    }
}
