//! Watches Streamarr library folders and reports each changed or deleted path to the server.

mod library_list;
mod library_watcher;
mod new_folders;
mod publishing;
mod settings;
mod subjects;

use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use async_nats::{ConnectOptions, Event, jetstream};
use tokio::sync::Notify;

pub use library_watcher::{Change, FileChange, Library, LibraryWatcher};
pub use notify_debouncer_mini::notify::Error as WatchError;
pub use settings::{Settings, SettingsError};

use library_list::keep_libraries_current;
use publishing::publish_changes;
use subjects::LIBRARY_EVENTS;

/// How long the library watcher waits before it asks again for a library list that no server
/// instance gave, or publishes again a change that JetStream did not acknowledge.
const RETRY_DELAY: Duration = Duration::from_secs(1);

/// Runs the library watcher until `shutdown` completes.
///
/// The library watcher connects to NATS and keeps trying while NATS is unreachable. After each
/// connection, it requests the library list until a server instance answers, and then watches
/// the folder of each listed library. A library event that adds or removes a library makes the
/// library watcher request the list again. The library watcher publishes each change to the
/// JetStream work queue and publishes the change again until JetStream acknowledges it.
///
/// Once `shutdown` completes, the library watcher stops watching and drops each change that
/// JetStream has not acknowledged. A scan picks up those changes.
///
/// # Errors
///
/// Returns an error when the operating system refuses to start a watch, or when the NATS client
/// refuses the subscription to library events.
pub async fn run(
    settings: Settings,
    shutdown: impl Future<Output = ()>,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let list_wanted = Arc::new(Notify::new());
    let client = ConnectOptions::new()
        .retry_on_initial_connect()
        .event_callback({
            let list_wanted = Arc::clone(&list_wanted);
            move |event| {
                let list_wanted = Arc::clone(&list_wanted);
                async move {
                    // The library watcher may have missed library events while it was
                    // disconnected, so each connection, the first included, asks for the list.
                    if matches!(event, Event::Connected) {
                        list_wanted.notify_one();
                    }
                }
            }
        })
        .connect(settings.nats_url)
        .await?;
    // The subscription comes before the first request for the list, so no library event that
    // follows the server's answer goes missing.
    let events = LIBRARY_EVENTS.subscribe(&client).await?;
    let (mut watcher, changes) = LibraryWatcher::start(settings.stabilization_period)?;
    let publishing = tokio::spawn(publish_changes(jetstream::new(client.clone()), changes));

    tokio::select! {
        () = keep_libraries_current(&client, &mut watcher, events, &list_wanted) => {}
        () = shutdown => {}
    }

    publishing.abort();
    tokio::task::spawn_blocking(move || watcher.shutdown()).await?;
    Ok(())
}
