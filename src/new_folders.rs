use std::path::{Path, PathBuf};

use notify_debouncer_mini::notify::event::{CreateKind, ModifyKind};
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
pub(crate) struct NewFolderWatcher(RecommendedWatcher);

impl Watcher for NewFolderWatcher {
    fn new<F: EventHandler>(mut event_handler: F, config: Config) -> notify::Result<Self> {
        let watcher = RecommendedWatcher::new(
            move |result: notify::Result<Event>| {
                let files = result
                    .as_ref()
                    .map_or_else(|_| Vec::new(), files_in_new_folders);
                event_handler.handle_event(result);
                for file in files {
                    event_handler.handle_event(Ok(
                        Event::new(EventKind::Create(CreateKind::File)).add_path(file)
                    ));
                }
            },
            config,
        )?;
        Ok(Self(watcher))
    }

    fn watch(&mut self, path: &Path, recursive_mode: RecursiveMode) -> notify::Result<()> {
        self.0.watch(path, recursive_mode)
    }

    fn unwatch(&mut self, path: &Path) -> notify::Result<()> {
        self.0.unwatch(path)
    }

    fn kind() -> WatcherKind {
        RecommendedWatcher::kind()
    }
}

fn files_in_new_folders(event: &Event) -> Vec<PathBuf> {
    if !matches!(
        event.kind,
        EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(_))
    ) {
        return Vec::new();
    }

    event
        .paths
        .iter()
        .filter(|path| path.is_dir())
        .flat_map(|folder| WalkDir::new(folder).min_depth(1))
        .filter_map(Result::ok)
        .filter(|entry| !entry.file_type().is_dir())
        .map(walkdir::DirEntry::into_path)
        .collect()
}
