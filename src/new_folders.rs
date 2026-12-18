use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;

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
/// The debouncer receives a folder path only when an event removes or moves away the entry at
/// that path. A folder path that settles therefore held an entry that is gone, even when another
/// folder took the path before the path settled.
pub(crate) struct NewFolderWatcher(Arc<Mutex<RecommendedWatcher>>);

impl Watcher for NewFolderWatcher {
    fn new<F: EventHandler>(event_handler: F, config: Config) -> notify::Result<Self> {
        let event_handler = Arc::new(Mutex::new(event_handler));
        let (new_folders, appeared_folders) = mpsc::channel();
        let watcher = RecommendedWatcher::new(
            {
                let event_handler = Arc::clone(&event_handler);
                move |result: notify::Result<Event>| {
                    let result = match result {
                        Ok(event) => {
                            for folder in new_folders_in(&event) {
                                // The receiver only closes when the library watcher shuts down.
                                let _ = new_folders.send(folder);
                            }
                            match without_folders_that_remain(event) {
                                Some(event) => Ok(event),
                                None => return,
                            }
                        }
                        Err(error) => Err(error),
                    };
                    lock(&event_handler).handle_event(result);
                }
            },
            config,
        )?;
        let watcher = Arc::new(Mutex::new(watcher));
        let walked_watcher = Arc::downgrade(&watcher);
        thread::Builder::new()
            .name("library watcher folder walk".to_owned())
            .spawn(move || report_files(&appeared_folders, &walked_watcher, &event_handler))?;
        Ok(Self(watcher))
    }

    fn watch(&mut self, path: &Path, recursive_mode: RecursiveMode) -> notify::Result<()> {
        lock(&self.0).watch(path, recursive_mode)
    }

    fn unwatch(&mut self, path: &Path) -> notify::Result<()> {
        lock(&self.0).unwatch(path)
    }

    fn kind() -> WatcherKind {
        RecommendedWatcher::kind()
    }
}

fn report_files<F: EventHandler>(
    appeared_folders: &Receiver<PathBuf>,
    watcher: &Weak<Mutex<RecommendedWatcher>>,
    event_handler: &Mutex<F>,
) {
    for folder in appeared_folders {
        let Some(watcher) = watcher.upgrade() else {
            return;
        };
        // notify's inotify loop watches a new folder only after it delivers the folder's event,
        // so a walk before then misses a file that appears in between. The same loop answers
        // `watched_paths` only after it watches the new folder. FSEvents needs no such wait,
        // because FSEvents watches every folder under a library from the start.
        let _ = lock(&watcher).watched_paths();
        drop(watcher);

        for file in files_in(&folder) {
            lock(event_handler).handle_event(Ok(
                Event::new(EventKind::Create(CreateKind::File)).add_path(file)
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
fn without_folders_that_remain(event: Event) -> Option<Event> {
    if event.paths.is_empty() {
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

fn files_in(folder: &Path) -> impl Iterator<Item = PathBuf> {
    WalkDir::new(folder)
        .follow_root_links(false)
        .min_depth(1)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| !entry.file_type().is_dir())
        .map(walkdir::DirEntry::into_path)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
