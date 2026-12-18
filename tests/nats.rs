use std::error::Error;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_nats::jetstream::{self, consumer, stream};
use async_nats::{Client, Subscriber};
use contracts::streamarr::library::v1::library_event::Event;
use contracts::streamarr::library::v1::{LibraryAdded, LibraryEvent, LibraryRemoved};
use contracts::streamarr::library_watcher::v1::{
    FileChange, FileChangeKind, LibraryFolder, LibraryListReply, LibraryListRequest,
};
use futures_util::StreamExt;
use prost::Message;
use sha2::{Digest, Sha256};
use streamarr_library_watcher::Settings;
use tempfile::TempDir;
use testcontainers::core::{IntoContainerPort, WaitFor};
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, ContainerRequest, GenericImage, ImageExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, oneshot};
use tokio::task::{AbortHandle, JoinHandle};
use tokio::time::timeout;
use uuid::Uuid;

/// Long enough for a request that no server instance answers, which the NATS client gives up
/// after ten seconds.
const HANG_GUARD: Duration = Duration::from_secs(60);
const SHORT_STABILIZATION_PERIOD: Duration = Duration::from_millis(300);
const LONG_STABILIZATION_PERIOD: Duration = Duration::from_secs(1);
const WRITE_INTERVAL: Duration = Duration::from_millis(100);

// The NATS image that the server's Compose file runs.
const NATS_IMAGE: &str = "nats";
const NATS_TAG: &str = "2.15.4-alpine";
const NATS_PORT: u16 = 4222;

// The names that the server instances give the work queue, its consumer and their queue group.
const WORK_QUEUE: &str = "LIBRARY_FILES";
const SERVER_INSTANCES: &str = "streamarr-server";

const LIBRARY_LIST: &str = "streamarr.library.list";
const LIBRARY_EVENTS: &str = "streamarr.library.events";
const LIBRARY_FILES: &str = "streamarr.library.files.>";

fn nats_server() -> ContainerRequest<GenericImage> {
    GenericImage::new(NATS_IMAGE, NATS_TAG)
        .with_exposed_port(NATS_PORT.tcp())
        .with_wait_for(WaitFor::message_on_stderr("Server is ready"))
        .with_cmd(["--jetstream"])
}

/// Stands in for the server instances: a NATS server with JetStream, the answers to the library
/// watcher's requests for the library list, and the work queue that holds the reported changes.
///
/// The server instances answer a request for the library list only when the test asks them to.
struct ServerInstances {
    _nats: ContainerAsync<GenericImage>,
    host: String,
    port: u16,
    client: Client,
    requests: Subscriber,
    listed: Vec<LibraryFolder>,
    reports: Option<consumer::pull::Stream>,
}

impl ServerInstances {
    async fn start() -> Self {
        Self::start_with(nats_server()).await
    }

    async fn start_without_work_queue() -> Self {
        Self::start_nats(nats_server()).await
    }

    async fn start_with(nats: ContainerRequest<GenericImage>) -> Self {
        let mut server = Self::start_nats(nats).await;
        server.create_work_queue().await;
        server
    }

    async fn start_nats(nats: ContainerRequest<GenericImage>) -> Self {
        let nats = nats.start().await.expect("a running NATS server");
        let host = nats.get_host().await.expect("the NATS host").to_string();
        let port = nats
            .get_host_port_ipv4(NATS_PORT)
            .await
            .expect("the NATS port");
        let client = async_nats::connect(format!("nats://{host}:{port}"))
            .await
            .expect("a connection to NATS");
        let requests = client
            .queue_subscribe(LIBRARY_LIST, SERVER_INSTANCES.to_owned())
            .await
            .expect("a subscription to the library list");
        client.flush().await.expect("a flushed subscription");

        Self {
            _nats: nats,
            host,
            port,
            client,
            requests,
            listed: Vec::new(),
            reports: None,
        }
    }

    fn url(&self) -> String {
        format!("nats://{}:{}", self.host, self.port)
    }

    /// Creates the work queue as each server instance does when it connects.
    async fn create_work_queue(&mut self) {
        let stream = jetstream::new(self.client.clone())
            .create_stream(stream::Config {
                name: WORK_QUEUE.to_owned(),
                subjects: vec![LIBRARY_FILES.to_owned()],
                retention: stream::RetentionPolicy::WorkQueue,
                max_messages_per_subject: 1,
                ..stream::Config::default()
            })
            .await
            .expect("a work queue");
        let consumer = stream
            .create_consumer(consumer::pull::Config {
                durable_name: Some(SERVER_INSTANCES.to_owned()),
                ..consumer::pull::Config::default()
            })
            .await
            .expect("the consumer of the server instances");
        self.reports = Some(consumer.messages().await.expect("a pull"));
    }

    fn list(&mut self, folder: &Path) -> Uuid {
        let id = Uuid::new_v4();
        self.listed.push(LibraryFolder {
            library_id: id.to_string(),
            folder: path_bytes(folder).into(),
        });
        id
    }

    fn unlist(&mut self, id: Uuid) {
        self.listed
            .retain(|library| library.library_id != id.to_string());
    }

    async fn publish_library_event(&self, event: Event) {
        let event = LibraryEvent {
            server_instance_id: Uuid::new_v4().to_string(),
            event: Some(event),
        };
        self.client
            .publish(LIBRARY_EVENTS, event.encode_to_vec().into())
            .await
            .expect("a published library event");
        self.client.flush().await.expect("a flushed library event");
    }

    /// Returns the next request for the library list without an answer.
    async fn next_request(&mut self) -> async_nats::Message {
        let request = timeout(HANG_GUARD, self.requests.next())
            .await
            .expect("a request for the library list within the hang guard")
            .expect("an open subscription to the library list");
        LibraryListRequest::decode(request.payload.clone()).expect("a library list request");
        request
    }

    /// Answers the next request for the library list with the listed libraries.
    async fn answer_next_request(&mut self) {
        let request = self.next_request().await;
        let reply = LibraryListReply {
            libraries: self.listed.clone(),
        };
        self.client
            .publish(
                request.reply.expect("a reply subject"),
                reply.encode_to_vec().into(),
            )
            .await
            .expect("a published reply");
    }

    /// Returns once the library watcher has applied the last answer.
    ///
    /// A library event that adds a library makes the library watcher request the list again, but
    /// only after the library watcher has applied the previous answer.
    async fn await_answer_applied(&mut self) {
        self.publish_library_event(Event::LibraryAdded(LibraryAdded {
            library_id: Uuid::new_v4().to_string(),
        }))
        .await;
        self.answer_next_request().await;
    }

    /// Returns the next change in the work queue and acknowledges the change, as a server
    /// instance does once it has handled the change.
    async fn next_report(&mut self) -> Report {
        let reports = self.reports.as_mut().expect("a work queue");
        let message = timeout(HANG_GUARD, reports.next())
            .await
            .expect("a report within the hang guard")
            .expect("an open work queue")
            .expect("a delivered report");
        message.ack().await.expect("an acknowledged report");
        Report {
            subject: message.subject.to_string(),
            change: FileChange::decode(message.payload.clone()).expect("a FileChange"),
        }
    }

    /// Returns every report until two sentinel files in `folder` settle, without the sentinels'
    /// own reports.
    ///
    /// A path whose last event precedes the first sentinel settles no later than the first
    /// sentinel, and the second sentinel settles after every path reported with the first.
    async fn reports_until_settled(&mut self, folder: &Path) -> Vec<Report> {
        let mut reports = Vec::new();
        for sentinel in ["first-sentinel", "second-sentinel"] {
            let sentinel = folder.join(sentinel);
            File::create(&sentinel).expect("a sentinel file");
            loop {
                let report = self.next_report().await;
                if report.change.path == path_bytes(&sentinel) {
                    break;
                }
                reports.push(report);
            }
        }
        reports
    }
}

/// A change that the work queue holds.
#[derive(Debug, PartialEq)]
struct Report {
    subject: String,
    change: FileChange,
}

fn changed(library_id: Uuid, path: &Path) -> Report {
    report(library_id, path, FileChangeKind::Changed)
}

fn deleted(library_id: Uuid, path: &Path) -> Report {
    report(library_id, path, FileChangeKind::Deleted)
}

/// The report that the server's `docs/architecture.adoc` defines: the subject names the library
/// and the SHA-256 digest of the path's bytes in lowercase hexadecimal digits.
fn report(library_id: Uuid, path: &Path, kind: FileChangeKind) -> Report {
    let path_hash: String = Sha256::digest(path_bytes(path))
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Report {
        subject: format!("streamarr.library.files.{library_id}.{path_hash}"),
        change: FileChange {
            path: path_bytes(path).into(),
            kind: kind.into(),
        },
    }
}

fn path_bytes(path: &Path) -> Vec<u8> {
    path.as_os_str().as_bytes().to_vec()
}

/// A library watcher that runs until the test ends or shuts it down.
struct RunningWatcher {
    shutdown: oneshot::Sender<()>,
    run: JoinHandle<Result<(), Box<dyn Error + Send + Sync>>>,
}

impl RunningWatcher {
    fn start(nats_url: &str, stabilization_period: Duration) -> Self {
        let settings = Settings {
            stabilization_period,
            nats_url: nats_url.parse().expect("a NATS URL"),
        };
        let (shutdown, requested) = oneshot::channel();
        let run = tokio::spawn(streamarr_library_watcher::run(settings, async {
            let _ = requested.await;
        }));
        Self { shutdown, run }
    }

    async fn shut_down(self) {
        let _ = self.shutdown.send(());
        timeout(HANG_GUARD, self.run)
            .await
            .expect("a library watcher that stops within the hang guard")
            .expect("a library watcher that does not panic")
            .expect("a library watcher that stops without an error");
    }
}

/// Library folders in a temporary folder.
struct Folders {
    root: PathBuf,
    _temporary_folder: TempDir,
}

impl Folders {
    fn new() -> Self {
        let temporary_folder = tempfile::tempdir().expect("a temporary folder");
        // macOS reports canonical paths, so libraries use the canonical temporary folder.
        let root = temporary_folder
            .path()
            .canonicalize()
            .expect("a canonical temporary folder");
        Self {
            root,
            _temporary_folder: temporary_folder,
        }
    }

    fn folder(&self, name: &str) -> PathBuf {
        let folder = self.root.join(name);
        fs::create_dir_all(&folder).expect("a folder");
        folder
    }
}

/// Forwards connections to NATS, as the network between the library watcher and NATS does.
struct Proxy {
    url: String,
    refusing: Arc<AtomicBool>,
    refused: Arc<Notify>,
    forwarded: Arc<Mutex<Vec<AbortHandle>>>,
}

impl Proxy {
    async fn start(server: &ServerInstances) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a port for the proxy");
        let url = format!(
            "nats://{}",
            listener.local_addr().expect("the proxy's address")
        );
        let nats = (server.host.clone(), server.port);
        let proxy = Self {
            url,
            refusing: Arc::default(),
            refused: Arc::default(),
            forwarded: Arc::default(),
        };
        let refusing = Arc::clone(&proxy.refusing);
        let refused = Arc::clone(&proxy.refused);
        let forwarded = Arc::clone(&proxy.forwarded);
        tokio::spawn(async move {
            while let Ok((mut client, _)) = listener.accept().await {
                if refusing.load(Ordering::SeqCst) {
                    drop(client);
                    refused.notify_one();
                    continue;
                }
                let nats = nats.clone();
                let forwarding = tokio::spawn(async move {
                    let mut nats = TcpStream::connect(nats)
                        .await
                        .expect("a connection to NATS");
                    let _ = tokio::io::copy_bidirectional(&mut client, &mut nats).await;
                });
                forwarded.lock().unwrap().push(forwarding.abort_handle());
            }
        });
        proxy
    }

    /// Closes every forwarded connection, as a network failure does.
    fn cut(&self) {
        for connection in self.forwarded.lock().unwrap().drain(..) {
            connection.abort();
        }
    }

    /// Closes each new connection at once, as when NATS is not running.
    fn refuse(&self) {
        self.refusing.store(true, Ordering::SeqCst);
    }

    fn forward(&self) {
        self.refusing.store(false, Ordering::SeqCst);
    }

    async fn await_refused_connection(&self) {
        timeout(HANG_GUARD, self.refused.notified())
            .await
            .expect("a refused connection within the hang guard");
    }
}

fn append(path: &Path) {
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| file.write_all(b"media"))
        .expect("an appended file");
}

/// Appends to `path` at short intervals for `duration`, as a copy into the library does, and
/// returns the time just before the last write.
///
/// The interval only paces the copy. The tests wait on reported changes, never on this interval.
fn keep_changing(path: &Path, duration: Duration) -> JoinHandle<Instant> {
    let path = path.to_owned();
    tokio::spawn(async move {
        let started = Instant::now();
        loop {
            let written = Instant::now();
            append(&path);
            if started.elapsed() >= duration {
                return written;
            }
            tokio::time::sleep(WRITE_INTERVAL).await;
        }
    })
}

/// Starts a library watcher and returns once the library watcher watches the listed libraries.
async fn start_watching(
    server: &mut ServerInstances,
    stabilization_period: Duration,
) -> RunningWatcher {
    let watcher = RunningWatcher::start(&server.url(), stabilization_period);
    server.answer_next_request().await;
    server.await_answer_applied().await;
    watcher
}

/// Subscribes to the subjects of the reported changes, so the test sees each attempt to publish a
/// change, stored or not.
async fn attempts_to_report(server: &ServerInstances) -> Subscriber {
    let attempts = server
        .client
        .subscribe(LIBRARY_FILES)
        .await
        .expect("a subscription to the reported changes");
    server.client.flush().await.expect("a flushed subscription");
    attempts
}

async fn next_attempt(attempts: &mut Subscriber) {
    timeout(HANG_GUARD, attempts.next())
        .await
        .expect("an attempt within the hang guard")
        .expect("an open subscription to the reported changes");
}

mod publishing {
    use super::*;

    /// Fails when the work queue receives a report while `path` is still changing, and returns
    /// the time just before the last write.
    async fn copy_without_reports(server: &mut ServerInstances, path: &Path) -> Instant {
        let copy = keep_changing(path, LONG_STABILIZATION_PERIOD * 2);
        tokio::select! {
            last_write = copy => last_write.expect("a finished copy"),
            report = server.next_report() => {
                panic!("{report:?} arrived while the file was still changing")
            }
        }
    }

    #[tokio::test]
    async fn should_publish_a_new_file_as_changed_on_the_subject_of_its_library_and_path_when_the_file_stops_changing()
     {
        let mut server = ServerInstances::start().await;
        let folders = Folders::new();
        let movies = folders.folder("movies");
        let library_id = server.list(&movies);
        let _watcher = start_watching(&mut server, SHORT_STABILIZATION_PERIOD).await;
        let path = movies.join("Movie (2024).mkv");

        File::create(&path).expect("an empty file");

        assert_eq!(server.next_report().await, changed(library_id, &path));
    }

    #[tokio::test]
    async fn should_publish_a_deleted_file_as_deleted_when_the_file_is_deleted() {
        let mut server = ServerInstances::start().await;
        let folders = Folders::new();
        let movies = folders.folder("movies");
        let path = movies.join("Movie (2024).mkv");
        append(&path);
        let library_id = server.list(&movies);
        let _watcher = start_watching(&mut server, SHORT_STABILIZATION_PERIOD).await;

        fs::remove_file(&path).expect("a deleted file");

        assert_eq!(server.next_report().await, deleted(library_id, &path));
    }

    // macOS file systems refuse a name that is not valid UTF-8.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn should_publish_the_bytes_of_the_path_when_the_path_is_not_valid_utf8() {
        use std::ffi::OsStr;

        let mut server = ServerInstances::start().await;
        let folders = Folders::new();
        let movies = folders.folder("movies");
        let library_id = server.list(&movies);
        let _watcher = start_watching(&mut server, SHORT_STABILIZATION_PERIOD).await;
        let path = movies.join(OsStr::from_bytes(b"Am\xE9lie (2001).mkv"));

        File::create(&path).expect("an empty file");

        assert_eq!(server.next_report().await, changed(library_id, &path));
    }

    #[tokio::test]
    async fn should_publish_a_new_file_only_after_the_file_stops_changing() {
        let mut server = ServerInstances::start().await;
        let folders = Folders::new();
        let movies = folders.folder("movies");
        server.list(&movies);
        let _watcher = start_watching(&mut server, LONG_STABILIZATION_PERIOD).await;
        let path = movies.join("Movie (2024).mkv");

        let last_write = copy_without_reports(&mut server, &path).await;
        server.next_report().await;

        assert!(
            last_write.elapsed() >= LONG_STABILIZATION_PERIOD,
            "the report arrived {:?} after the last write",
            last_write.elapsed()
        );
    }

    #[tokio::test]
    async fn should_publish_a_modified_file_only_after_the_file_stops_changing() {
        let mut server = ServerInstances::start().await;
        let folders = Folders::new();
        let movies = folders.folder("movies");
        let path = movies.join("Movie (2024).mkv");
        append(&path);
        server.list(&movies);
        let _watcher = start_watching(&mut server, LONG_STABILIZATION_PERIOD).await;

        let last_write = copy_without_reports(&mut server, &path).await;
        server.next_report().await;

        assert!(
            last_write.elapsed() >= LONG_STABILIZATION_PERIOD,
            "the report arrived {:?} after the last write",
            last_write.elapsed()
        );
    }

    #[tokio::test]
    async fn should_publish_a_change_again_until_jetstream_acknowledges_the_change() {
        let mut server = ServerInstances::start_without_work_queue().await;
        let folders = Folders::new();
        let movies = folders.folder("movies");
        let library_id = server.list(&movies);
        let _watcher = start_watching(&mut server, SHORT_STABILIZATION_PERIOD).await;
        let mut attempts = attempts_to_report(&server).await;
        let path = movies.join("Movie (2024).mkv");

        File::create(&path).expect("an empty file");
        next_attempt(&mut attempts).await;
        attempts.unsubscribe().await.expect("no more attempts");
        server.create_work_queue().await;

        assert_eq!(server.next_report().await, changed(library_id, &path));
    }
}

mod library_list {
    use super::*;

    #[tokio::test]
    async fn should_request_the_library_list_again_when_no_server_instance_answers_the_request() {
        let mut server = ServerInstances::start().await;
        let folders = Folders::new();
        let movies = folders.folder("movies");
        let library_id = server.list(&movies);
        let _watcher = RunningWatcher::start(&server.url(), SHORT_STABILIZATION_PERIOD);
        server.next_request().await;

        server.answer_next_request().await;
        server.await_answer_applied().await;
        let path = movies.join("Movie (2024).mkv");
        File::create(&path).expect("an empty file");

        assert_eq!(server.next_report().await, changed(library_id, &path));
    }

    #[tokio::test]
    async fn should_watch_the_other_listed_libraries_when_a_listed_folder_cannot_be_watched() {
        let mut server = ServerInstances::start().await;
        let folders = Folders::new();
        server.list(&folders.root.join("unmounted"));
        let movies = folders.folder("movies");
        let library_id = server.list(&movies);
        let _watcher = start_watching(&mut server, SHORT_STABILIZATION_PERIOD).await;
        let path = movies.join("Movie (2024).mkv");

        File::create(&path).expect("an empty file");

        assert_eq!(server.next_report().await, changed(library_id, &path));
    }

    #[tokio::test]
    async fn should_watch_a_library_when_a_library_event_adds_the_library() {
        let mut server = ServerInstances::start().await;
        let folders = Folders::new();
        let movies = folders.folder("movies");
        let _watcher = start_watching(&mut server, SHORT_STABILIZATION_PERIOD).await;
        let library_id = server.list(&movies);

        server
            .publish_library_event(Event::LibraryAdded(LibraryAdded {
                library_id: library_id.to_string(),
            }))
            .await;
        server.answer_next_request().await;
        server.await_answer_applied().await;
        let path = movies.join("Movie (2024).mkv");
        File::create(&path).expect("an empty file");

        assert_eq!(server.next_report().await, changed(library_id, &path));
    }

    #[tokio::test]
    async fn should_stop_watching_a_library_when_a_library_event_removes_the_library() {
        let mut server = ServerInstances::start().await;
        let folders = Folders::new();
        let movies = folders.folder("movies");
        let shows = folders.folder("shows");
        let library_id = server.list(&movies);
        server.list(&shows);
        let _watcher = start_watching(&mut server, SHORT_STABILIZATION_PERIOD).await;
        let before = movies.join("Before (2024).mkv");
        File::create(&before).expect("an empty file");
        assert_eq!(server.next_report().await, changed(library_id, &before));
        server.unlist(library_id);

        server
            .publish_library_event(Event::LibraryRemoved(LibraryRemoved {
                library_id: library_id.to_string(),
            }))
            .await;
        server.answer_next_request().await;
        server.await_answer_applied().await;
        File::create(movies.join("After (2024).mkv")).expect("an empty file");

        assert_eq!(server.reports_until_settled(&shows).await, []);
    }
}

mod nats_outages {
    use super::*;

    #[tokio::test]
    async fn should_watch_the_listed_libraries_when_nats_becomes_reachable_after_the_library_watcher_starts()
     {
        let mut server = ServerInstances::start().await;
        let proxy = Proxy::start(&server).await;
        let folders = Folders::new();
        let movies = folders.folder("movies");
        let library_id = server.list(&movies);
        proxy.refuse();
        let _watcher = RunningWatcher::start(&proxy.url, SHORT_STABILIZATION_PERIOD);
        proxy.await_refused_connection().await;

        proxy.forward();
        server.answer_next_request().await;
        server.await_answer_applied().await;
        let path = movies.join("Movie (2024).mkv");
        File::create(&path).expect("an empty file");

        assert_eq!(server.next_report().await, changed(library_id, &path));
    }

    #[tokio::test]
    async fn should_request_the_library_list_again_when_the_library_watcher_reconnects() {
        let mut server = ServerInstances::start().await;
        let proxy = Proxy::start(&server).await;
        let folders = Folders::new();
        let movies = folders.folder("movies");
        let _watcher = RunningWatcher::start(&proxy.url, SHORT_STABILIZATION_PERIOD);
        // The first request gets no answer, so no answer that the cut loses can list the library
        // that the server adds during the outage.
        server.next_request().await;

        proxy.cut();
        server.answer_next_request().await;
        let library_id = server.list(&movies);
        server.answer_next_request().await;
        server.await_answer_applied().await;
        let path = movies.join("Movie (2024).mkv");
        File::create(&path).expect("an empty file");

        assert_eq!(server.next_report().await, changed(library_id, &path));
    }
}

mod shutdown {
    use super::*;

    #[tokio::test]
    async fn should_stop_when_shutdown_is_requested_while_a_change_waits_for_an_acknowledgment() {
        let mut server = ServerInstances::start_without_work_queue().await;
        let folders = Folders::new();
        let movies = folders.folder("movies");
        server.list(&movies);
        let watcher = start_watching(&mut server, SHORT_STABILIZATION_PERIOD).await;
        let mut attempts = attempts_to_report(&server).await;
        File::create(movies.join("Movie (2024).mkv")).expect("an empty file");
        next_attempt(&mut attempts).await;

        watcher.shut_down().await;
    }
}

mod image {
    use std::fs::Permissions;
    use std::os::unix::fs::PermissionsExt;

    use testcontainers::core::{AccessMode, Mount, NetworkAttachment};

    use super::*;

    #[tokio::test]
    #[ignore = "needs the image that LIBRARY_WATCHER_IMAGE names, such as streamarr-library-watcher:local"]
    async fn should_report_a_new_file_at_the_server_path_when_the_image_watches_a_read_only_mount()
    {
        let image = std::env::var("LIBRARY_WATCHER_IMAGE").expect("LIBRARY_WATCHER_IMAGE");
        let (name, tag) = image.rsplit_once(':').expect("an image with a tag");
        let network = format!("library-watcher-{}", Uuid::new_v4());
        let mut server = ServerInstances::start_with(
            nats_server().with_network(NetworkAttachment::new(&network).with_alias("nats")),
        )
        .await;
        let media = Folders::new();
        // The image runs as a user that does not own the folder.
        fs::set_permissions(&media.root, Permissions::from_mode(0o755)).expect("a readable folder");
        media.folder("movies");
        let library_id = server.list(Path::new("/media/movies"));
        let _watcher = GenericImage::new(name, tag)
            .with_network(&network)
            .with_env_var("NATS_URL", "nats://nats:4222")
            .with_env_var("LIBRARY_WATCHER_STABILIZATION_PERIOD", "1")
            .with_mount(
                Mount::bind_mount(media.root.to_string_lossy(), "/media")
                    .with_access_mode(AccessMode::ReadOnly),
            )
            .start()
            .await
            .expect("a running library watcher");

        server.answer_next_request().await;
        server.await_answer_applied().await;
        File::create(media.root.join("movies/Movie (2024).mkv")).expect("an empty file");

        assert_eq!(
            server.next_report().await,
            changed(library_id, Path::new("/media/movies/Movie (2024).mkv"))
        );
    }
}
