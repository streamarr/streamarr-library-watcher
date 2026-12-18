use std::collections::HashSet;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

use async_nats::Client;
use contracts::streamarr::library::v1::LibraryEvent;
use contracts::streamarr::library::v1::library_event::Event;
use contracts::streamarr::library_watcher::v1::{LibraryFolder, LibraryListRequest};
use futures_util::{Stream, StreamExt};
use prost::DecodeError;
use tokio::sync::Notify;
use tracing::{info, warn};
use uuid::Uuid;

use crate::RETRY_DELAY;
use crate::library_watcher::{Library, LibraryWatcher};
use crate::subjects::LIBRARY_LIST;

/// Watches the folders of the libraries that the server lists, and requests the list again
/// whenever `list_wanted` is notified or a library event adds or removes a library.
///
/// The caller subscribes to `events` before the first request, so `events` holds each library
/// event that a server instance publishes after it answers.
pub(crate) async fn keep_libraries_current(
    client: &Client,
    watcher: &mut LibraryWatcher,
    mut events: impl Stream<Item = Result<LibraryEvent, DecodeError>> + Unpin,
    list_wanted: &Notify,
) {
    let mut watched = HashSet::new();
    loop {
        tokio::select! {
            () = list_wanted.notified() => {
                let listed = request_library_list(client).await;
                watch_only(watcher, &mut watched, listed);
            }
            Some(event) = events.next() => {
                if adds_or_removes_a_library(event) {
                    list_wanted.notify_one();
                }
            }
        }
    }
}

async fn request_library_list(client: &Client) -> HashSet<Library> {
    loop {
        match LIBRARY_LIST.request(client, &LibraryListRequest {}).await {
            Ok(reply) => return reply.libraries.into_iter().filter_map(library_of).collect(),
            Err(error) => {
                warn!(%error, "No server instance answered the request for the library list. The library watcher asks again");
                tokio::time::sleep(RETRY_DELAY).await;
            }
        }
    }
}

fn library_of(listed: LibraryFolder) -> Option<Library> {
    match Uuid::try_parse(&listed.library_id) {
        Ok(id) => Some(Library {
            id,
            folder: PathBuf::from(OsStr::from_bytes(&listed.folder)),
        }),
        Err(error) => {
            warn!(%error, library_id = listed.library_id, "Skipped a listed library whose id is not a UUID");
            None
        }
    }
}

/// Stops watching each library that `listed` lacks and starts watching each listed library that
/// the library watcher does not watch yet. `watched` holds the libraries that the library watcher
/// watches.
fn watch_only(
    watcher: &mut LibraryWatcher,
    watched: &mut HashSet<Library>,
    listed: HashSet<Library>,
) {
    for library in watched.difference(&listed) {
        info!(library_id = %library.id, folder = ?library.folder, "Stopped watching the library folder");
        if let Err(error) = watcher.remove_library(library.id) {
            warn!(%error, library_id = %library.id, folder = ?library.folder, "Could not remove the watch of the library folder");
        }
    }
    watched.retain(|library| listed.contains(library));

    for library in listed {
        if watched.contains(&library) {
            continue;
        }
        match watcher.add_library(library.clone()) {
            Ok(()) => {
                info!(library_id = %library.id, folder = ?library.folder, "Watching the library folder");
                watched.insert(library);
            }
            // A folder that is not mounted yet gets another chance with the next library list.
            Err(error) => {
                warn!(%error, library_id = %library.id, folder = ?library.folder, "Could not watch the library folder");
            }
        }
    }
}

fn adds_or_removes_a_library(event: Result<LibraryEvent, DecodeError>) -> bool {
    match event {
        Ok(event) => matches!(
            event.event,
            Some(Event::LibraryAdded(_) | Event::LibraryRemoved(_))
        ),
        Err(error) => {
            warn!(%error, "Skipped a library event that is not a valid LibraryEvent");
            false
        }
    }
}
