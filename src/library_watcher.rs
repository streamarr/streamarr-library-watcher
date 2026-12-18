use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use notify_debouncer_mini::notify::{self, EventKindMask, RecursiveMode};
use notify_debouncer_mini::{
    Config, DebounceEventHandler, DebounceEventResult, DebouncedEventBatch, DebouncedEventKind,
    Debouncer, new_debouncer_opt,
};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tracing::warn;
use uuid::Uuid;

use crate::Settings;
use crate::new_folders::NewFolderWatcher;

/// A library whose folder the library watcher watches.
#[derive(Clone, Debug, Eq, PartialEq)]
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
}

impl LibraryWatcher {
    /// Starts a library watcher that watches no library yet.
    ///
    /// The returned stream reports each change until the library watcher shuts down.
    ///
    /// # Errors
    ///
    /// Returns an error when the operating system refuses to start a watch.
    pub fn start(
        settings: &Settings,
    ) -> Result<(Self, UnboundedReceiver<FileChange>), notify::Error> {
        let (changes, receiver) = mpsc::unbounded_channel();
        let folders = LibraryFolders::default();
        let reporter = Reporter {
            folders: Arc::clone(&folders),
            changes,
        };
        // Access events would turn every read of a file into a change. A soft link is reported
        // as its own path, and the server decides what the link means.
        let notify_config = notify::Config::default()
            .with_event_kinds(EventKindMask::CORE)
            .with_follow_symlinks(false);
        let config = Config::default()
            .with_timeout(settings.stabilization_period)
            .with_notify_config(notify_config);
        let debouncer = new_debouncer_opt(config, reporter)?;

        Ok((Self { debouncer, folders }, receiver))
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

    /// Stops watching every library folder.
    ///
    /// The change stream ends without reporting the paths that are still changing.
    pub fn shutdown(self) {
        drop(self.debouncer);
    }
}

fn lock(folders: &LibraryFolders) -> MutexGuard<'_, HashMap<Uuid, PathBuf>> {
    folders.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Turns each path that the debouncer settles into a change for the path's library.
struct Reporter {
    folders: LibraryFolders,
    changes: UnboundedSender<FileChange>,
}

impl DebounceEventHandler for Reporter {
    fn handle_event(&mut self, result: DebounceEventResult) {
        match result {
            Ok(DebouncedEventBatch::Events(events)) => {
                for event in events {
                    if event.kind == DebouncedEventKind::Any {
                        self.report(event.path);
                    }
                }
            }
            Ok(DebouncedEventBatch::Rescan) => warn!(
                "The event buffer overflowed. The library watcher may have missed changes, and the next scan picks them up"
            ),
            Ok(_) => {}
            Err(error) => warn!(%error, "notify reported an error"),
        }
    }
}

impl Reporter {
    fn report(&self, path: PathBuf) {
        let Some(change) = change_of(&path) else {
            return;
        };
        // The lock covers the send, so no change for a library is sent after `remove_library`
        // returns. The metadata read above stays outside the lock.
        let folders = lock(&self.folders);
        let Some(library_id) = library_of(&folders, &path) else {
            return;
        };
        // The receiver only closes when nobody listens for changes any more.
        let _ = self.changes.send(FileChange {
            library_id,
            path,
            change,
        });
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

/// Returns no change for an existing folder.
fn change_of(path: &Path) -> Option<Change> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => None,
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
        let mut reporter = Reporter {
            folders: LibraryFolders::default(),
            changes,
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
