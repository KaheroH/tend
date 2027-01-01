//! The phone's own taskchampion replica: jotted notes are pending tasks with
//! `tend_stage:inbox`, synced to htpc's server whenever it's reachable. Nothing here needs the
//! network; `sync` is the only call that does.

use std::path::{Path, PathBuf};

use color_eyre::eyre::{Result, WrapErr as _, eyre};
use serde::Deserialize;
use std::collections::HashMap;

use taskchampion::{Annotation, Operations, Replica, ServerConfig, Status, Task, storage::AccessMode};

use crate::lists::{Child, Entry, PARENT, TASK_URL, Write};

/// `~/.config/tend/jot.toml` (or `$JOT_CONFIG`).
///
/// ```toml
/// server_url = "http://<sync-host>:10222"          # the taskchampion-sync-server
/// client_id = "…"                          # the same client ID as the other replicas
/// encryption_secret_file = "~/.config/tend/jot-secret"   # mode 600, the sync secret
/// # data_dir = "~/.local/share/jot"
/// # feelings = ["awe", "nostalgia"]             # offered on finishing; default Cowen and Keltner's 27
/// ```
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub server_url: Option<String>,
    pub client_id: Option<uuid::Uuid>,
    pub encryption_secret_file: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    #[serde(default)]
    pub feelings: Option<Vec<String>>,
}

impl Config {
    pub fn path() -> PathBuf {
        std::env::var_os("JOT_CONFIG")
            .map(PathBuf::from)
            .unwrap_or_else(|| dirs::config_dir().unwrap_or_default().join("tend").join("jot.toml"))
    }

    #[tracing::instrument(level = "info", fields(path = %Self::path().display(), peer = "config_file"), err(Display))]
    pub fn load() -> Result<Self> {
        let path = Self::path();
        match std::fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).wrap_err_with(|| format!("parsing {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                tracing::info!("no config: notes are kept locally and Sync says what's missing");
                Ok(Config { server_url: None, client_id: None, encryption_secret_file: None, data_dir: None, feelings: None })
            }
            Err(e) => Err(e).wrap_err_with(|| format!("reading {}", path.display())),
        }
    }

    pub fn data_dir(&self) -> PathBuf {
        self.data_dir.as_deref().map(expand).unwrap_or_else(|| dirs::data_dir().unwrap_or_default().join("jot"))
    }

    /// The server settings, or what's missing from them.
    pub fn server(&self) -> Result<ServerConfig> {
        let url = self.server_url.clone().ok_or_else(|| eyre!("server_url isn't set in {}", Self::path().display()))?;
        let client_id = self.client_id.ok_or_else(|| eyre!("client_id isn't set in {}", Self::path().display()))?;
        let file = self.encryption_secret_file.as_deref().map(expand).ok_or_else(|| eyre!("encryption_secret_file isn't set"))?;
        let secret = std::fs::read_to_string(&file).wrap_err_with(|| format!("reading {}", file.display()))?;
        Ok(ServerConfig::Remote { url, client_id, encryption_secret: secret.trim().as_bytes().to_vec() })
    }
}

/// The task `uuid`, loaded once per commit so every write to it goes through one handle.
async fn task<'a>(replica: &mut Replica<taskchampion::SqliteStorage>, tasks: &'a mut HashMap<uuid::Uuid, Task>, uuid: uuid::Uuid) -> Result<&'a mut Task> {
    match tasks.entry(uuid) {
        std::collections::hash_map::Entry::Occupied(o) => Ok(o.into_mut()),
        std::collections::hash_map::Entry::Vacant(v) => {
            let t = replica.get_task(uuid).await?.ok_or_else(|| eyre!("task {uuid} isn't in this replica"))?;
            Ok(v.insert(t))
        }
    }
}

fn expand(p: &Path) -> PathBuf {
    match p.strip_prefix("~") {
        Ok(rest) => dirs::home_dir().unwrap_or_default().join(rest),
        Err(_) => p.to_path_buf(),
    }
}

/// A note as the list shows it.
#[derive(Clone, Debug)]
pub struct Note {
    pub uuid: uuid::Uuid,
    pub text: String,
    pub entry: Option<chrono::DateTime<chrono::Utc>>,
}

pub struct Store {
    replica: Replica<taskchampion::SqliteStorage>,
}

impl Store {
    #[tracing::instrument(fields(peer = "replica"), err(Display))]
    pub async fn open(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir).wrap_err_with(|| format!("creating {}", dir.display()))?;
        let storage = taskchampion::SqliteStorage::new(dir, AccessMode::ReadWrite, true).await.wrap_err("opening the replica")?;
        Ok(Self { replica: Replica::new(storage) })
    }

    /// Add a pending task with `tend_stage:inbox`. forgelink's Inbox shows it once it syncs.
    #[tracing::instrument(skip(self, text), fields(chars = text.len(), peer = "replica"), err(Display))]
    pub async fn jot(&mut self, text: &str) -> Result<uuid::Uuid> {
        let uuid = uuid::Uuid::new_v4();
        let mut ops = Operations::new();
        let mut t = self.replica.create_task(uuid, &mut ops).await?;
        t.set_description(text.to_string(), &mut ops)?;
        t.set_status(Status::Pending, &mut ops)?;
        t.set_entry(Some(chrono::Utc::now()), &mut ops)?;
        t.set_value("tend_stage", Some("inbox".into()), &mut ops)?;
        self.replica.commit_operations(ops).await?;
        tracing::info!(%uuid, "jotted into the local replica");
        Ok(uuid)
    }

    /// Mark a note deleted (a mistaken jot).
    #[tracing::instrument(skip(self), fields(peer = "replica"), err(Display))]
    pub async fn delete(&mut self, uuid: uuid::Uuid) -> Result<()> {
        let mut ops = Operations::new();
        let Some(mut t) = self.replica.get_task(uuid).await? else { return Ok(()) };
        t.set_status(Status::Deleted, &mut ops)?;
        self.replica.commit_operations(ops).await?;
        Ok(())
    }

    /// Pending inbox notes, newest first.
    pub async fn inbox(&mut self) -> Result<Vec<Note>> {
        let mut notes: Vec<Note> = self
            .replica
            .pending_tasks()
            .await?
            .into_iter()
            // The working set keeps finished and deleted tasks until the next sync rebuilds it.
            .filter(|t| t.get_status() == Status::Pending && t.get_value("tend_stage") == Some("inbox"))
            .map(|t| Note { uuid: t.get_uuid(), text: t.get_description().to_string(), entry: t.get_entry() })
            .collect();
        notes.sort_by_key(|n| std::cmp::Reverse(n.entry));
        Ok(notes)
    }

    /// Open list entries (stage list, task or logged, with a type) and their open chunks and
    /// sessions, as forgelink's Lists pane reads them.
    pub async fn lists(&mut self) -> Result<Vec<Entry>> {
        // Every task, not the working set: finished entries show when Done is on, and finished
        // sessions count as logged progress.
        let all: Vec<Task> = self.replica.all_tasks().await?.into_values().collect();
        let mut entries: Vec<Entry> = all
            .iter()
            .filter(|t| matches!(t.get_status(), Status::Pending | Status::Completed))
            .filter(|t| t.get_value("tend_type").is_some_and(|v| !v.is_empty()))
            .filter(|t| matches!(t.get_value("tend_stage"), Some("list" | "task" | "paused" | "logged")))
            .map(|t| Entry {
                uuid: t.get_uuid(),
                props: t.clone().into_task_data().iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
                notes: t.get_annotations().map(|a| (a.entry, a.description)).collect(),
                children: vec![],
                done: t.get_status() == Status::Completed,
                finished: 0,
            })
            .collect();
        let index: HashMap<String, usize> = entries.iter().enumerate().map(|(i, e)| (format!("{TASK_URL}{}", e.uuid), i)).collect();
        let num = |t: &Task, k: &str| crate::lists::whole(t.get_value(k));
        for t in &all {
            let Some(&i) = t.get_value(PARENT).and_then(|p| index.get(p)) else { continue };
            let span = num(t, "tend_from").zip(num(t, "tend_to"));
            let days = t.get_value("tend_days").filter(|d| !d.is_empty()).map(str::to_string);
            if span.is_none() && days.is_none() {
                continue;
            }
            match t.get_status() {
                Status::Completed => entries[i].finished += 1,
                Status::Pending => {
                    let tags = t.get_tags().filter(|g| g.is_user()).map(|g| format!("tag_{g}")).collect();
                    entries[i].children.push(Child { uuid: t.get_uuid(), title: t.get_description().to_string(), span, days, scheduled: t.get_scheduled(), tags });
                }
                _ => {}
            }
        }
        for e in &mut entries {
            e.children.sort_by_key(|c| (c.span.map(|s| s.0), c.scheduled));
        }
        tracing::debug!(
            entries = entries.len(),
            finished_entries = entries.iter().filter(|e| e.done).count(),
            children = entries.iter().map(|e| e.children.len()).sum::<usize>(),
            "read the lists from the replica: open and finished entries, open children, finished ones counted"
        );
        Ok(entries)
    }

    /// Apply a plan's writes in one commit: all of them land, or none do.
    #[tracing::instrument(skip(self, writes), fields(writes = writes.len(), peer = "replica"), err(Display))]
    pub async fn apply(&mut self, writes: Vec<Write>) -> Result<()> {
        let mut ops = Operations::new();
        let mut tasks: HashMap<uuid::Uuid, Task> = HashMap::new();
        for w in writes {
            match w {
                Write::Create { uuid, props } => {
                    let mut t = self.replica.create_task(uuid, &mut ops).await?;
                    t.set_status(Status::Pending, &mut ops)?;
                    t.set_entry(Some(chrono::Utc::now()), &mut ops)?;
                    for (k, v) in props {
                        t.set_value(k, Some(v), &mut ops)?;
                    }
                    tracing::debug!(%uuid, "created");
                    tasks.insert(uuid, t);
                }
                Write::Set { uuid, props } => {
                    let t = task(&mut self.replica, &mut tasks, uuid).await?;
                    for (k, v) in props {
                        t.set_value(k, v, &mut ops)?;
                    }
                }
                Write::Annotate { uuid, text } => {
                    task(&mut self.replica, &mut tasks, uuid).await?.add_annotation(Annotation { entry: chrono::Utc::now(), description: text }, &mut ops)?;
                }
                Write::Done(uuid) => task(&mut self.replica, &mut tasks, uuid).await?.done(&mut ops)?,
                Write::DoneAt { uuid, at, note } => {
                    let t = task(&mut self.replica, &mut tasks, uuid).await?;
                    if let Some(text) = note {
                        t.add_annotation(Annotation { entry: at, description: text }, &mut ops)?;
                    }
                    t.done(&mut ops)?;
                    // done() ends it now; it happened on the day it was logged for.
                    t.set_value("end", Some(at.timestamp().to_string()), &mut ops)?;
                    tracing::debug!(%uuid, %at, "done, back-dated");
                }
                Write::Delete(uuid) => task(&mut self.replica, &mut tasks, uuid).await?.set_status(Status::Deleted, &mut ops)?,
            }
        }
        self.replica.commit_operations(ops).await?;
        Ok(())
    }

    /// The `end` (epoch seconds) of the finished session or chunk under `parent`, for tests.
    #[cfg(test)]
    pub async fn replica_task_ended(&mut self, parent: uuid::Uuid) -> Result<i64> {
        let key = format!("{}{parent}", crate::lists::TASK_URL);
        let all: Vec<Task> = self.replica.all_tasks().await?.into_values().collect();
        let t = all
            .iter()
            .find(|t| t.get_status() == Status::Completed && t.get_value(crate::lists::PARENT) == Some(key.as_str()))
            .ok_or_else(|| color_eyre::eyre::eyre!("no finished child"))?;
        Ok(t.get_value("end").and_then(|e| e.parse().ok()).unwrap_or_default())
    }

    /// Changes made here that the server hasn't seen.
    pub async fn unsynced(&mut self) -> Result<usize> {
        Ok(self.replica.num_local_operations().await?)
    }

    #[tracing::instrument(skip(self, server), fields(peer = "sync_server", sent = tracing::field::Empty), err(Display))]
    pub async fn sync(&mut self, server: ServerConfig) -> Result<usize> {
        let before = self.unsynced().await.unwrap_or(0);
        let mut server = server.into_server().await.wrap_err("connecting to the sync server")?;
        // A phone is the constrained replica the docs describe: leave snapshots to htpc.
        self.replica.sync(&mut server, true).await?;
        tracing::Span::current().record("sent", before);
        Ok(before)
    }
}

#[cfg(test)]
mod tests {
    use tend::Split;

    use super::*;
    use crate::lists::{self, Logged, Target};

    async fn temp() -> (Store, PathBuf) {
        let dir = std::env::temp_dir().join(format!("jot-test-{}", uuid::Uuid::new_v4()));
        (Store::open(&dir).await.unwrap(), dir)
    }

    /// The replica round trip: an entry and its open session read back as forgelink lays them
    /// out, a logged session finishes it and makes the next, and finishing the entry closes
    /// both and leaves the lists empty.
    #[tokio::test]
    async fn lists_read_and_writes_apply_in_one_commit() {
        let (mut s, dir) = temp().await;
        let entry = uuid::Uuid::new_v4();
        let session = uuid::Uuid::new_v4();
        let p = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<Vec<_>>();
        s.apply(vec![
            Write::Create {
                uuid: entry,
                props: p(&[("description", "Dune"), ("project", "life.reading.dune"), ("tend_type", "book"), ("tend_stage", "list"), ("page", "142"), ("pages_total", "604")]),
            },
            Write::Create { uuid: session, props: p(&[("description", "Read Dune"), (PARENT, &format!("{TASK_URL}{entry}")), ("tend_days", "daily"), ("tag_forgelink", "")]) },
        ])
        .await
        .unwrap();
        s.jot("not a list entry").await.unwrap();

        let all = s.lists().await.unwrap();
        assert_eq!(all.len(), 1);
        let e = &all[0];
        assert_eq!((e.title(), e.num("page"), e.children.len()), ("Dune", Some(142), 1));
        let target = lists::target(e);
        assert!(matches!(&target, Target::Session(c) if c.uuid == session));

        let l = Logged { reached: Some(200), minutes: Some(30), feelings: vec!["curious".into()], note: Some("Arrakis".into()), day: None };
        let (w, _) = lists::progress_writes(e, Split::Pages, &target, &l, chrono::Local::now()).unwrap();
        s.apply(w).await.unwrap();
        let done = s.replica.get_task(session).await.unwrap().unwrap();
        assert_eq!(done.get_status(), Status::Completed);
        assert_eq!(done.get_description(), "Dune: pp. 143–200");
        assert_eq!(done.get_value("tend_minutes"), Some("30"));
        assert_eq!(done.get_value("feelings"), Some("curious"));
        assert_eq!(done.get_annotations().map(|a| a.description).collect::<Vec<_>>(), ["Arrakis"]);

        let all = s.lists().await.unwrap();
        let e = &all[0];
        assert_eq!(e.num("page"), Some(200));
        assert_eq!(e.children.len(), 1, "the next session replaces the finished one");
        assert_ne!(e.children[0].uuid, session);
        assert_eq!(e.children[0].days.as_deref(), Some("daily"));
        assert_eq!(e.children[0].tags, ["tag_forgelink"], "the next session keeps the tags of the one it follows");

        let (w, _) = lists::promote_writes(e, None, "abcd1234").unwrap();
        s.apply(w).await.unwrap();
        let all = s.lists().await.unwrap();
        assert_eq!(all[0].get("tend_trace"), Some("abcd1234"));
        assert_eq!(all[0].finished, 1, "the finished session counts as progress");
        let (w, _) = lists::finish_writes(&all[0], &[], None, false);
        s.apply(w).await.unwrap();
        let all = s.lists().await.unwrap();
        assert_eq!(all.len(), 1);
        assert!(all[0].done, "a finished entry is still read, for Done and Again");
        assert!(all[0].children.is_empty(), "its open session was deleted");
        assert_eq!(s.inbox().await.unwrap().len(), 1);

        // A deleted note leaves the inbox at once, without waiting for a sync to rebuild the
        // working set.
        let note = s.inbox().await.unwrap()[0].uuid;
        s.delete(note).await.unwrap();
        assert!(s.inbox().await.unwrap().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }
}
