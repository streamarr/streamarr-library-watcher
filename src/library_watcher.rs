use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use notify_debouncer_mini::notify::{self, EventKindMask, RecursiveMode};
use notify_debouncer_mini::{
    Config, DebounceEventHandler, DebounceEventResult, DebouncedEventBatch, DebouncedEventKind,
    Debouncer, new_debouncer_opt,
};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tracing::warn;
use uuid::Uuid;

use crate::new_folders::{self, NewFolderWatcher, Removals};

/// A library whose folder the library watcher watches.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Library {
    pub id: Uuid,
    pub folder: PathBuf,
}

/// A path under a library folder that changed or was deleted.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileChange {
    pub library_id: Uuid,
    pub path: PathBuf,
    pub change: Change,
}

/// Whether a reported path changed or was deleted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Change {
    Changed,
    Deleted,
}

type LibraryFolders = Arc<Mutex<HashMap<Uuid, PathBuf>>>;

/// Watches library folders and reports each path once the path stops changing.
pub struct LibraryWatcher {
    debouncer: Debouncer<NewFolderWatcher>,
    folders: LibraryFolders,
    /// Disconnects once the debouncer thread drops the reporter.
    reporter_dropped: std::sync::mpsc::Receiver<()>,
}

impl LibraryWatcher {
    /// Starts a library watcher that watches no library yet.
    ///
    /// The library watcher reports a path once no event for the path arrives within
    /// `stabilization_period`. The returned stream reports each change until the library watcher
    /// shuts down.
    ///
    /// # Errors
    ///
    /// Returns an error when the operating system refuses to start a watch.
    pub fn start(
        stabilization_period: Duration,
    ) -> Result<(Self, UnboundedReceiver<FileChange>), notify::Error> {
        let (changes, receiver) = mpsc::unbounded_channel();
        let folders = LibraryFolders::default();
        let (reporter_alive, reporter_dropped) = std::sync::mpsc::channel();
        let removals = Removals::default();
        let reporter = Reporter {
            folders: Arc::clone(&folders),
            removals: removals.clone(),
            changes,
            _alive: reporter_alive,
        };
        // Access events would turn every read of a file into a change. A soft link is reported
        // as its own path, and the server decides what the link means.
        let notify_config = notify::Config::default()
            .with_event_kinds(EventKindMask::CORE)
            .with_follow_symlinks(false);
        let config = Config::default()
            .with_timeout(stabilization_period)
            .with_notify_config(notify_config);
        let debouncer =
            new_folders::recording_removals_in(&removals, || new_debouncer_opt(config, reporter))?;

        Ok((
            Self {
                debouncer,
                folders,
                reporter_dropped,
            },
            receiver,
        ))
    }

    /// Starts watching the library's folder and everything under the folder.
    ///
    /// # Errors
    ///
    /// Returns an error when the folder cannot be watched, for example because the folder does
    /// not exist. The library watcher then keeps no record of the library.
    pub fn add_library(&mut self, library: Library) -> Result<(), notify::Error> {
        self.debouncer
            .watcher()
            .watch(&library.folder, RecursiveMode::Recursive)?;
        lock(&self.folders).insert(library.id, library.folder);
        Ok(())
    }

    /// Stops watching the library's folder. Removing an unknown library has no effect.
    ///
    /// # Errors
    ///
    /// Returns an error when the operating system refuses to remove the watch.
    pub fn remove_library(&mut self, id: Uuid) -> Result<(), notify::Error> {
        let Some(folder) = lock(&self.folders).remove(&id) else {
            return Ok(());
        };
        self.debouncer.watcher().unwatch(&folder)
    }

    /// Stops watching every library folder and returns once the library watcher has stopped
    /// reading the library folders.
    ///
    /// The change stream has ended when this method returns. The paths that were still changing
    /// are not reported.
    pub fn shutdown(self) {
        drop(self.debouncer);
        let _ = self.reporter_dropped.recv();
    }
}

fn lock(folders: &LibraryFolders) -> MutexGuard<'_, HashMap<Uuid, PathBuf>> {
    folders.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Turns each path that the debouncer settles into a change for the path's library.
struct Reporter {
    folders: LibraryFolders,
    removals: Removals,
    changes: UnboundedSender<FileChange>,
    /// Never sends. `LibraryWatcher::shutdown` waits until this sender drops.
    _alive: std::sync::mpsc::Sender<()>,
}

impl DebounceEventHandler for Reporter {
    fn handle_event(&mut self, result: DebounceEventResult) {
        match result {
            Ok(DebouncedEventBatch::Events(events)) => self.report(
                events
                    .into_iter()
                    .filter(|event| event.kind == DebouncedEventKind::Any)
                    .map(|event| event.path),
            ),
            Ok(DebouncedEventBatch::Rescan) => warn!(
                "The event buffer overflowed. The library watcher may have missed changes, and the next scan picks them up"
            ),
            Ok(_) => {}
            Err(error) => warn!(%error, "notify reported an error"),
        }
    }
}

impl Reporter {
    fn report(&self, settled_paths: impl Iterator<Item = PathBuf>) {
        let mut changes: Vec<(PathBuf, Change)> = settled_paths
            .filter_map(|path| {
                let removed = self.removals.take(&path);
                change_of(&path, removed).map(|change| (path, change))
            })
            .collect();
        // The files of a folder that replaced another folder can settle in the same batch as the
        // deletion of the old folder. The server must get the deletion first.
        changes.sort_by_key(|(_, change)| *change != Change::Deleted);

        // The lock covers the sends, so no change for a library is sent after `remove_library`
        // returns. The metadata reads above stay outside the lock.
        let folders = lock(&self.folders);
        for (path, change) in changes {
            if let Some(library_id) = library_of(&folders, &path) {
                // The receiver only closes when nobody listens for changes any more.
                let _ = self.changes.send(FileChange {
                    library_id,
                    path,
                    change,
                });
            }
        }
    }
}

/// Returns the library whose folder is the longest whole-component prefix of `path`.
fn library_of(folders: &HashMap<Uuid, PathBuf>, path: &Path) -> Option<Uuid> {
    folders
        .iter()
        .filter(|(_, folder)| path.starts_with(folder))
        .max_by_key(|(_, folder)| folder.components().count())
        .map(|(id, _)| *id)
}

/// Returns the change at a settled `path`, where `removed` tells whether an event removed or
/// moved away the entry at `path` while `path` was pending.
fn change_of(path: &Path, removed: bool) -> Option<Change> {
    match std::fs::symlink_metadata(path) {
        // A folder is reported only as the deletion of an entry that an event removed, even when
        // another folder took the path. A folder that stayed in place holds the same files.
        Ok(metadata) if metadata.is_dir() => removed.then_some(Change::Deleted),
        Err(error) if error.kind() == ErrorKind::NotFound => Some(Change::Deleted),
        // A path that may still exist is reported as changed, so the server reads it and decides.
        Ok(_) | Err(_) => Some(Change::Changed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing_test::traced_test;

    #[test]
    #[traced_test]
    fn should_warn_when_the_event_buffer_overflows() {
        let (changes, _receiver) = mpsc::unbounded_channel();
        let (alive, _dropped) = std::sync::mpsc::channel();
        let mut reporter = Reporter {
            folders: LibraryFolders::default(),
            removals: Removals::default(),
            changes,
            _alive: alive,
        };

        reporter.handle_event(Ok(DebouncedEventBatch::Rescan));

        logs_assert(|lines: &[&str]| {
            lines
                .iter()
                .any(|line| line.contains("WARN") && line.contains("event buffer overflowed"))
                .then_some(())
                .ok_or_else(|| format!("no overflow warning in {lines:?}"))
        });
    }
}
