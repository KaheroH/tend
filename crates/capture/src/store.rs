//! The phone's own taskchampion replica: jotted notes are pending tasks with
//! `tend_stage:inbox`, synced to htpc's server whenever it's reachable. Nothing here needs the
//! network; `sync` is the only call that does.

use std::path::{Path, PathBuf};

use color_eyre::eyre::{Result, WrapErr as _, eyre};
use serde::Deserialize;
use taskchampion::{Operations, Replica, ServerConfig, Status, storage::AccessMode};

/// `~/.config/tend/jot.toml` (or `$JOT_CONFIG`).
///
/// ```toml
/// server_url = "http://<sync-host>:10222"          # the taskchampion-sync-server
/// client_id = "…"                          # the same client ID as the other replicas
/// encryption_secret_file = "~/.config/tend/jot-secret"   # mode 600, the sync secret
/// # data_dir = "~/.local/share/jot"
/// ```
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub server_url: Option<String>,
    pub client_id: Option<uuid::Uuid>,
    pub encryption_secret_file: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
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
                Ok(Config { server_url: None, client_id: None, encryption_secret_file: None, data_dir: None })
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
            .filter(|t| t.get_value("tend_stage") == Some("inbox"))
            .map(|t| Note { uuid: t.get_uuid(), text: t.get_description().to_string(), entry: t.get_entry() })
            .collect();
        notes.sort_by_key(|n| std::cmp::Reverse(n.entry));
        Ok(notes)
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
