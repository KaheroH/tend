//! Wake the dispatcher when the Taskwarrior database changes: a local `task` write, or a sync
//! pulling in changes from another replica (nixos, the phone).

use std::{path::Path, sync::mpsc};

use color_eyre::eyre::{Result, WrapErr as _};
use notify::{RecursiveMode, Watcher as _};

use crate::dispatch::Event;

/// Keep the returned watcher alive for as long as wake-ups are wanted.
#[tracing::instrument(skip(tx), fields(dir = %dir.display(), peer = "taskwarrior"), err(Display))]
pub fn start(dir: &Path, tx: mpsc::Sender<Event>) -> Result<notify::RecommendedWatcher> {
    let mut w = notify::recommended_watcher(move |res: notify::Result<notify::Event>| match res {
        // Reads (opening the database) also fire on some backends; only changes matter.
        Ok(ev) => {
            tracing::trace!(kind = ?ev.kind, paths = ?ev.paths, "fs event");
            if is_write(&ev) {
                let _ = tx.send(Event::Wake("taskwarrior changed"));
            }
        }
        Err(e) => tracing::warn!(error = %e, "watch error: the 30 s tick still sweeps"),
    })
    .wrap_err("creating the file watcher")?;
    w.watch(dir, RecursiveMode::NonRecursive).wrap_err_with(|| format!("watching {}", dir.display()))?;
    tracing::info!("watching the Taskwarrior data directory");
    Ok(w)
}

/// A data write to the database or its write-ahead log. SQLite touches the `-shm` index and
/// opens and closes the WAL on every read, so counting those would make each sweep's own
/// `task export` wake the next sweep, forever.
fn is_write(ev: &notify::Event) -> bool {
    use notify::event::{EventKind, ModifyKind};
    matches!(ev.kind, EventKind::Modify(ModifyKind::Data(_)) | EventKind::Modify(ModifyKind::Any))
        && ev.paths.iter().any(|p| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            name.ends_with(".sqlite3") || name.ends_with(".sqlite3-wal")
        })
}

#[cfg(test)]
mod tests {
    use notify::event::{AccessKind, DataChange, EventKind, ModifyKind};

    fn ev(kind: EventKind, path: &str) -> notify::Event {
        notify::Event::new(kind).add_path(path.into())
    }

    #[test]
    fn reads_do_not_count() {
        let data = EventKind::Modify(ModifyKind::Data(DataChange::Any));
        assert!(super::is_write(&ev(data, "/t/taskchampion.sqlite3-wal")));
        assert!(super::is_write(&ev(data, "/t/taskchampion.sqlite3")));
        assert!(!super::is_write(&ev(data, "/t/taskchampion.sqlite3-shm")));
        assert!(!super::is_write(&ev(EventKind::Access(AccessKind::Any), "/t/taskchampion.sqlite3")));
    }
}
