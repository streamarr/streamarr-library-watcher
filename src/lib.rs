//! Watches Streamarr library folders and reports each changed or deleted path to the server.

mod library_watcher;
mod new_folders;
mod settings;

pub use library_watcher::{Change, FileChange, Library, LibraryWatcher};
pub use notify_debouncer_mini::notify::Error as WatchError;
pub use settings::{Settings, SettingsError};
