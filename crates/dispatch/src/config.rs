//! `~/.config/tend/config.toml` (or `$TEND_CONFIG`): the dispatcher's own settings. Every key is
//! optional.
//!
//! ```toml
//! max_runs = 4                       # actions running at once
//! sync = "auto"                      # after writes: "auto" (if this replica syncs), "on", "off"
//! papers_dir = "/data/media/papers"  # where `tend act paper` saves PDFs
//! # unpaywall_email = "…"            # Unpaywall requires one; unset skips it
//! # igdb_file = "/run/secrets/tend-igdb"  # {"client_id", "client_secret"}; unset or missing: Wikidata only
//! audible_region = "us"              # the Audible store `tend act audiobook` asks Audnexus about
//! ```

use std::path::PathBuf;

use color_eyre::eyre::{Context as _, Result};
use serde::Deserialize;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Sync {
    #[default]
    Auto,
    On,
    Off,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    pub max_runs: usize,
    pub sync: Sync,
    pub papers_dir: PathBuf,
    pub unpaywall_email: Option<String>,
    /// IGDB credentials (a Twitch app's `client_id` and `client_secret`, as JSON) for
    /// `tend act game`. Unset, or a path that doesn't exist: games get Wikidata only.
    pub igdb_file: Option<PathBuf>,
    /// Audible store region for Audnexus lookups (`us`, `uk`, `de`, `ca`, `au`, `fr`, `in`,
    /// `it`, `jp`, `es`): ASINs and running times differ between stores.
    pub audible_region: String,
}

impl Default for Config {
    fn default() -> Self {
        Self { max_runs: 4, sync: Sync::Auto, papers_dir: "/data/media/papers".into(), unpaywall_email: None, igdb_file: None, audible_region: "us".into() }
    }
}

impl Config {
    pub fn path() -> PathBuf {
        std::env::var_os("TEND_CONFIG")
            .map(PathBuf::from)
            .unwrap_or_else(|| dirs::config_dir().unwrap_or_default().join("tend").join("config.toml"))
    }

    #[tracing::instrument(level = "info", fields(path = %Self::path().display()), err(Display))]
    pub fn load() -> Result<Self> {
        let path = Self::path();
        let cfg = match std::fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).wrap_err_with(|| format!("parsing {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                tracing::info!("no config file: using defaults (max_runs 4, sync auto, papers in /data/media/papers, no Unpaywall, Audible region us)");
                Config::default()
            }
            Err(e) => return Err(e).wrap_err_with(|| format!("reading {}", path.display())),
        };
        tracing::info!(max_runs = cfg.max_runs, sync = ?cfg.sync, papers_dir = %cfg.papers_dir.display(), unpaywall = cfg.unpaywall_email.is_some(), igdb = ?cfg.igdb_file, audible_region = %cfg.audible_region, "config loaded");
        Ok(cfg)
    }
}
