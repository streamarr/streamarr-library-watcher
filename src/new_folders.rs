use std::cell::Cell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread::{self, JoinHandle};

use notify_debouncer_mini::notify::event::{CreateKind, ModifyKind, RenameMode};
use notify_debouncer_mini::notify::{
    self, Config, Event, EventHandler, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
    WatcherKind,
};
use walkdir::WalkDir;

/// The recommended notify watcher, which also reports each file inside a folder that appears.
///
/// notify reports a folder that appears as one path and reports nothing for the files that the
/// folder already holds, as after a move into a library. The debouncer then waits for each file
/// as for any other change.
///
/// The watcher also records each path at which an event removes or moves away an entry, before
/// the debouncer receives the event.
///
/// The debouncer receives a folder path only when an event removes or moves away the entry at
/// that path, or when the watcher cannot tell that the path is a folder. A change to a folder
/// that took the path would otherwise restart the wait for the path, and the server would get the
/// folder's new files before the deletion of the entry that the folder replaced.
pub(crate) struct NewFolderWatcher {
    /// `None` only while the watcher drops.
    watcher: Option<Arc<Mutex<RecommendedWatcher>>>,
    walk: Option<JoinHandle<()>>,
    /// Disconnects once notify drops the callback.
    callback_dropped: Receiver<()>,
}

impl Watcher for NewFolderWatcher {
    fn new<F: EventHandler>(event_handler: F, config: Config) -> notify::Result<Self> {
        let event_handler = Arc::new(Mutex::new(event_handler));
        let (new_folders, appeared_folders) = mpsc::channel();
        let (callback_alive, callback_dropped) = mpsc::channel();
        let callback = Callback {
            event_handler: Arc::clone(&event_handler),
            new_folders,
            removals: HANDED_OVER_REMOVALS
                .take()
                .expect("the debouncer builds the watcher inside recording_removals_in"),
            _alive: callback_alive,
        };
        let watcher = RecommendedWatcher::new(callback, config)?;
        let watcher = Arc::new(Mutex::new(watcher));
        let walked_watcher = Arc::downgrade(&watcher);
        let walk = thread::Builder::new()
            .name("library watcher folder walk".to_owned())
            .spawn(move || report_files(&appeared_folders, &walked_watcher, &event_handler))?;
        Ok(Self {
            watcher: Some(watcher),
            walk: Some(walk),
            callback_dropped,
        })
    }

    fn watch(&mut self, path: &Path, recursive_mode: RecursiveMode) -> notify::Result<()> {
        lock(self.watcher()).watch(path, recursive_mode)
    }

    fn unwatch(&mut self, path: &Path) -> notify::Result<()> {
        lock(self.watcher()).unwatch(path)
    }

    fn kind() -> WatcherKind {
        RecommendedWatcher::kind()
    }
}

impl NewFolderWatcher {
    fn watcher(&self) -> &Mutex<RecommendedWatcher> {
        self.watcher
            .as_deref()
            .expect("the watcher lives until the watcher drops")
    }
}

impl Drop for NewFolderWatcher {
    /// Returns once the walk and the notify callback have finished.
    fn drop(&mut self) {
        // The walk holds only a weak reference, so the watch ends here unless the walk is waiting
        // for `watched_paths`. The walk then stops at its next entry.
        self.watcher = None;
        if let Some(walk) = self.walk.take() {
            let _ = walk.join();
        }
        let _ = self.callback_dropped.recv();
    }
}

/// The notify callback, which hands each new folder to the walk, records each removal and passes
/// on the events.
struct Callback<F> {
    event_handler: Arc<Mutex<F>>,
    new_folders: mpsc::Sender<PathBuf>,
    removals: Removals,
    /// Never sends. `NewFolderWatcher` waits until this sender drops.
    _alive: mpsc::Sender<()>,
}

impl<F: EventHandler> EventHandler for Callback<F> {
    fn handle_event(&mut self, result: notify::Result<Event>) {
        let result = match result {
            Ok(event) => {
                for folder in new_folders_in(&event) {
                    // The receiver only closes when the library watcher shuts down.
                    let _ = self.new_folders.send(folder);
                }
                for path in removed_paths(&event) {
                    self.removals.record(path);
                }
                match without_folders_that_remain(event) {
                    Some(event) => Ok(event),
                    None => return,
                }
            }
            Err(error) => Err(error),
        };
        lock(&self.event_handler).handle_event(result);
    }
}

fn report_files<F: EventHandler>(
    appeared_folders: &Receiver<PathBuf>,
    watcher: &Weak<Mutex<RecommendedWatcher>>,
    event_handler: &Mutex<F>,
) {
    for folder in appeared_folders {
        let Some(running) = watcher.upgrade() else {
            return;
        };
        // notify's inotify loop watches a new folder only after it delivers the folder's event,
        // so a walk before then misses a file that appears in between. The same loop answers
        // `watched_paths` only after it watches the new folder. FSEvents needs no such wait,
        // because FSEvents watches every folder under a library from the start.
        let _ = lock(&running).watched_paths();
        drop(running);

        // A walk stops before any entry, folders included, so empty folders cannot hold up
        // shutdown.
        for entry in entries_in(&folder) {
            if watcher.strong_count() == 0 {
                return;
            }
            let Some(file) = entry.ok().filter(|entry| !entry.file_type().is_dir()) else {
                continue;
            };
            lock(event_handler).handle_event(Ok(
                Event::new(EventKind::Create(CreateKind::File)).add_path(file.into_path())
            ));
        }
    }
}

fn new_folders_in(event: &Event) -> Vec<PathBuf> {
    if !matches!(
        event.kind,
        EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(_))
    ) {
        return Vec::new();
    }

    event
        .paths
        .iter()
        .filter(|path| is_folder(path))
        .cloned()
        .collect()
}

/// Returns `event` without the folders that the event leaves in place, or `None` when no path
/// remains.
///
/// A rescan notice passes unchanged, because the reporter warns about it. On macOS the notice can
/// name a folder that remains.
fn without_folders_that_remain(event: Event) -> Option<Event> {
    if event.paths.is_empty() || event.need_rescan() {
        return Some(event);
    }
    let paths: Vec<PathBuf> = event
        .paths
        .iter()
        .enumerate()
        .filter(|(index, path)| removes(&event.kind, *index) || !is_folder(path))
        .map(|(_, path)| path.clone())
        .collect();
    (!paths.is_empty()).then_some(Event { paths, ..event })
}

fn removed_paths(event: &Event) -> impl Iterator<Item = &PathBuf> {
    event
        .paths
        .iter()
        .enumerate()
        .filter(|(index, _)| removes(&event.kind, *index))
        .map(|(_, path)| path)
}

/// Whether `kind` removes or moves away the entry at the path with `index`.
fn removes(kind: &EventKind, index: usize) -> bool {
    match kind {
        EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(RenameMode::From)) => true,
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => index == 0,
        _ => false,
    }
}

fn is_folder(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|metadata| metadata.is_dir())
}

fn entries_in(folder: &Path) -> walkdir::IntoIter {
    WalkDir::new(folder)
        .follow_root_links(false)
        .min_depth(1)
        .into_iter()
}

/// The paths at which an event removed or moved away an entry, each kept until the path settles.
#[derive(Clone, Default)]
pub(crate) struct Removals(Arc<Mutex<HashSet<PathBuf>>>);

impl Removals {
    fn record(&self, path: &Path) {
        lock(&self.0).insert(path.to_owned());
    }

    /// Whether an event removed or moved away the entry at `path` since `path` last settled.
    pub(crate) fn take(&self, path: &Path) -> bool {
        lock(&self.0).remove(path)
    }
}

thread_local! {
    static HANDED_OVER_REMOVALS: Cell<Option<Removals>> = const { Cell::new(None) };
}

/// Runs `build`, so that the `NewFolderWatcher` that `build` creates records removals in
/// `removals`.
///
/// The debouncer builds the watcher itself and passes the watcher only notify's config. The
/// removals therefore reach the watcher through this thread.
pub(crate) fn recording_removals_in<T>(removals: &Removals, build: impl FnOnce() -> T) -> T {
    HANDED_OVER_REMOVALS.set(Some(removals.clone()));
    let built = build();
    HANDED_OVER_REMOVALS.set(None);
    built
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use notify_debouncer_mini::notify::event::Flag;

    use super::*;

    #[test]
    fn should_pass_on_a_rescan_notice_when_the_notice_names_a_folder() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let (events, passed_on) = mpsc::channel();
        let (new_folders, _appeared_folders) = mpsc::channel();
        let (alive, _dropped) = mpsc::channel();
        let mut callback = Callback {
            event_handler: Arc::new(Mutex::new(events)),
            new_folders,
            removals: Removals::default(),
            _alive: alive,
        };
        let notice = Event::new(EventKind::Other)
            .set_flag(Flag::Rescan)
            .add_path(folder.path().to_owned());

        callback.handle_event(Ok(notice.clone()));

        assert_eq!(
            passed_on.try_recv().ok().and_then(notify::Result::ok),
            Some(notice)
        );
    }
}
