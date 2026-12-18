use std::os::unix::ffi::OsStrExt;

use async_nats::jetstream;
use contracts::streamarr::library_watcher::v1::{self, FileChangeKind};
use prost::bytes::Bytes;
use tokio::sync::mpsc::UnboundedReceiver;
use tracing::{debug, warn};

use crate::RETRY_DELAY;
use crate::library_watcher::{Change, FileChange};
use crate::subjects::LIBRARY_FILES;

/// Publishes each change to the work queue in the order of `changes`, and publishes a change
/// again until JetStream acknowledges it.
pub(crate) async fn publish_changes(
    jetstream: jetstream::Context,
    mut changes: UnboundedReceiver<FileChange>,
) {
    while let Some(change) = changes.recv().await {
        let subject = LIBRARY_FILES.subject(change.library_id, &change.path);
        let message = v1::FileChange {
            path: Bytes::copy_from_slice(change.path.as_os_str().as_bytes()),
            kind: match change.change {
                Change::Changed => FileChangeKind::Changed,
                Change::Deleted => FileChangeKind::Deleted,
            }
            .into(),
        };
        while let Err(error) = LIBRARY_FILES.publish(&jetstream, &subject, &message).await {
            warn!(%error, path = ?change.path, "JetStream did not acknowledge a change. The library watcher publishes the change again");
            tokio::time::sleep(RETRY_DELAY).await;
        }
        debug!(path = ?change.path, change = ?change.change, "Reported a change");
    }
}
