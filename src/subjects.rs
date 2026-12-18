use std::marker::PhantomData;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use async_nats::{Client, SubscribeError, jetstream};
use contracts::streamarr::library::v1::LibraryEvent;
use contracts::streamarr::library_watcher::v1::{FileChange, LibraryListReply, LibraryListRequest};
use futures_util::{Stream, StreamExt};
use prost::{DecodeError, Message};
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub(crate) const LIBRARY_EVENTS: Subject<LibraryEvent> = Subject::new("streamarr.library.events");

pub(crate) const LIBRARY_LIST: Request<LibraryListRequest, LibraryListReply> =
    Request::new("streamarr.library.list");

pub(crate) const LIBRARY_FILES: WorkQueue<FileChange> = WorkQueue::new("streamarr.library.files");

/// A subject on which every message holds a `T`.
pub(crate) struct Subject<T> {
    name: &'static str,
    message: PhantomData<fn() -> T>,
}

impl<T: Message + Default> Subject<T> {
    const fn new(name: &'static str) -> Self {
        Self {
            name,
            message: PhantomData,
        }
    }

    /// Subscribes to the subject. The NATS client subscribes again after each reconnect.
    pub(crate) async fn subscribe(
        &self,
        client: &Client,
    ) -> Result<impl Stream<Item = Result<T, DecodeError>> + Unpin + use<T>, SubscribeError> {
        let subscriber = client.subscribe(self.name).await?;
        Ok(subscriber.map(|message| T::decode(message.payload)))
    }
}

/// A subject on which the library watcher sends a request `Q`, and one server instance answers
/// with a reply `R`.
pub(crate) struct Request<Q, R> {
    name: &'static str,
    messages: PhantomData<fn(Q) -> R>,
}

impl<Q: Message, R: Message + Default> Request<Q, R> {
    const fn new(name: &'static str) -> Self {
        Self {
            name,
            messages: PhantomData,
        }
    }

    pub(crate) async fn request(
        &self,
        client: &Client,
        request: &Q,
    ) -> Result<R, async_nats::Error> {
        let reply = client
            .request(self.name, request.encode_to_vec().into())
            .await?;
        Ok(R::decode(reply.payload)?)
    }
}

/// The subjects below a prefix, one for each library and path, that a JetStream work queue keeps
/// until one server instance handles each message.
pub(crate) struct WorkQueue<T> {
    prefix: &'static str,
    message: PhantomData<fn() -> T>,
}

impl<T: Message> WorkQueue<T> {
    const fn new(prefix: &'static str) -> Self {
        Self {
            prefix,
            message: PhantomData,
        }
    }

    /// Returns `<prefix>.<libraryId>.<pathHash>`, where `pathHash` is the SHA-256 digest of the
    /// path's bytes in lowercase hexadecimal digits, as the server's `docs/architecture.adoc`
    /// defines.
    pub(crate) fn subject(&self, library_id: Uuid, path: &Path) -> String {
        let path_hash: String = Sha256::digest(path.as_os_str().as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        format!("{}.{library_id}.{path_hash}", self.prefix)
    }

    /// Publishes `message` on `subject` and returns once JetStream has stored the message.
    pub(crate) async fn publish(
        &self,
        jetstream: &jetstream::Context,
        subject: &str,
        message: &T,
    ) -> Result<(), async_nats::Error> {
        jetstream
            .publish(subject.to_owned(), message.encode_to_vec().into())
            .await?
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::*;

    // The library and paths of the examples in the server's docs/architecture.adoc.
    const LIBRARY_ID: Uuid = Uuid::from_u128(0x7f3c2a9e_1b4d_4e8f_9a6c_0d5e2f1b3a7c);

    #[test]
    fn should_name_the_library_and_the_sha256_of_the_path_when_the_path_is_valid_utf8() {
        let subject = LIBRARY_FILES.subject(LIBRARY_ID, Path::new("/media/film.mkv"));

        assert_eq!(
            subject,
            "streamarr.library.files.7f3c2a9e-1b4d-4e8f-9a6c-0d5e2f1b3a7c.d1b37919088f8e49902dba276c17df33ce9ab6cde4dbfd8872af4aab7e72bf42"
        );
    }

    #[test]
    fn should_name_the_library_and_the_sha256_of_the_path_bytes_when_the_path_is_not_valid_utf8() {
        let path = Path::new(OsStr::from_bytes(b"/media/Am\xE9lie.mkv"));

        let subject = LIBRARY_FILES.subject(LIBRARY_ID, path);

        assert_eq!(
            subject,
            "streamarr.library.files.7f3c2a9e-1b4d-4e8f-9a6c-0d5e2f1b3a7c.266f5e17d38978bb6773fd7dba2850e2d8f598547b7e98b625d4050f4347c0e8"
        );
    }
}
