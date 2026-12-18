//! Watches Streamarr library folders and reports each changed or deleted path to the server.

mod settings;

pub use settings::{Settings, SettingsError};
