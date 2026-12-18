use std::fs::{self, File, OpenOptions};
use std::io::Write;
#[cfg(target_os = "linux")]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::time::SystemTime;
use std::time::{Duration, Instant};

use streamarr_library_watcher::{Change, FileChange, Library, LibraryWatcher, Settings};
use tempfile::TempDir;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use uuid::Uuid;

const HANG_GUARD: Duration = Duration::from_secs(15);
const SHORT_STABILIZATION_PERIOD: Duration = Duration::from_millis(300);
const LONG_STABILIZATION_PERIOD: Duration = Duration::from_secs(1);
const WRITE_INTERVAL: Duration = Duration::from_millis(100);

struct Fixture {
    watcher: LibraryWatcher,
    changes: UnboundedReceiver<FileChange>,
    root: PathBuf,
    _temporary_folder: TempDir,
}

impl Fixture {
    fn start(stabilization_period: Duration) -> Self {
        let temporary_folder = tempfile::tempdir().expect("a temporary folder");
        // macOS reports canonical paths, so libraries use the canonical temporary folder.
        let root = temporary_folder
            .path()
            .canonicalize()
            .expect("a canonical temporary folder");
        let (watcher, changes) = LibraryWatcher::start(&Settings {
            stabilization_period,
        })
        .expect("a started library watcher");

        Self {
            watcher,
            changes,
            root,
            _temporary_folder: temporary_folder,
        }
    }

    fn folder(&self, name: &str) -> PathBuf {
        let folder = self.root.join(name);
        fs::create_dir_all(&folder).expect("a folder");
        folder
    }

    fn add_library(&mut self, folder: &Path) -> Uuid {
        let id = Uuid::new_v4();
        self.watcher
            .add_library(Library {
                id,
                folder: folder.to_owned(),
            })
            .expect("a watched library folder");
        id
    }

    async fn next_change(&mut self) -> FileChange {
        timeout(HANG_GUARD, self.changes.recv())
            .await
            .expect("a change within the hang guard")
            .expect("an open change stream")
    }

    async fn next_change_for(&mut self, path: &Path) -> FileChange {
        loop {
            let change = self.next_change().await;
            if change.path == path {
                return change;
            }
        }
    }

    /// Returns every change reported before two sentinel files in `folder` settle, without the
    /// sentinels' own changes.
    ///
    /// The debouncer reports paths that settle at the same moment together, in no fixed order.
    /// A path whose last event precedes the first sentinel settles no later than the first
    /// sentinel. The second sentinel is written after the first sentinel's report, so the second
    /// sentinel settles after every path reported with the first sentinel.
    async fn changes_until_settled(&mut self, folder: &Path) -> Vec<FileChange> {
        let mut changes = Vec::new();
        for sentinel in ["first-sentinel", "second-sentinel"] {
            let sentinel = folder.join(sentinel);
            File::create(&sentinel).expect("a sentinel file");
            changes.extend(self.changes_before(&sentinel).await);
        }
        changes
    }

    /// Returns every change reported before the change for `path`, without that change.
    async fn changes_before(&mut self, path: &Path) -> Vec<FileChange> {
        let mut changes = Vec::new();
        loop {
            let change = self.next_change().await;
            if change.path == path {
                return changes;
            }
            changes.push(change);
        }
    }

    /// Waits until the changes for writes in `folder` before its library was added have settled.
    ///
    /// macOS can report writes made just before a watch started. Linux reports none.
    async fn settle_earlier_writes(&mut self, folder: &Path) {
        self.changes_until_settled(folder).await;
    }

    /// Returns every change reported until each of `paths` is reported and two sentinel files in
    /// `folder` settle, without the sentinels' own changes.
    ///
    /// The library watcher walks a new folder on its own thread, so the files of a new folder can
    /// reach the debouncer after the first sentinel.
    async fn changes_until_reported(
        &mut self,
        folder: &Path,
        paths: &[PathBuf],
    ) -> Vec<FileChange> {
        let mut changes: Vec<FileChange> = Vec::new();
        while !paths
            .iter()
            .all(|path| changes.iter().any(|change| change.path == *path))
        {
            changes.push(self.next_change().await);
        }
        changes.extend(self.changes_until_settled(folder).await);
        changes
    }
}

fn changed(library_id: Uuid, path: &Path) -> FileChange {
    FileChange {
        library_id,
        path: path.to_owned(),
        change: Change::Changed,
    }
}

fn deleted(library_id: Uuid, path: &Path) -> FileChange {
    FileChange {
        library_id,
        path: path.to_owned(),
        change: Change::Deleted,
    }
}

#[cfg(target_os = "linux")]
fn touch(folder: &File) {
    folder
        .set_modified(SystemTime::now())
        .expect("a touched folder");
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

mod file_changes {
    use super::*;

    #[tokio::test]
    async fn should_report_a_new_file_as_changed_when_the_file_stops_changing() {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let movies = fixture.folder("movies");
        let library_id = fixture.add_library(&movies);
        let path = movies.join("Movie (2024).mkv");

        File::create(&path).expect("an empty file");

        assert_eq!(
            fixture.next_change_for(&path).await,
            changed(library_id, &path)
        );
    }

    #[tokio::test]
    async fn should_report_a_modified_file_as_changed_when_the_file_stops_changing() {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let movies = fixture.folder("movies");
        let path = movies.join("Movie (2024).mkv");
        append(&path);
        let library_id = fixture.add_library(&movies);

        append(&path);

        assert_eq!(
            fixture.next_change_for(&path).await,
            changed(library_id, &path)
        );
    }

    #[tokio::test]
    async fn should_report_a_file_as_deleted_when_the_file_is_deleted() {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let movies = fixture.folder("movies");
        let path = movies.join("Movie (2024).mkv");
        append(&path);
        let library_id = fixture.add_library(&movies);

        fs::remove_file(&path).expect("a deleted file");

        assert_eq!(
            fixture.next_change_for(&path).await,
            deleted(library_id, &path)
        );
    }

    #[tokio::test]
    async fn should_report_a_file_in_a_subfolder_when_the_library_folder_contains_the_subfolder() {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let shows = fixture.folder("shows");
        let season = fixture.folder("shows/Show (2024)/Season 01");
        let library_id = fixture.add_library(&shows);
        let path = season.join("Show (2024) - S01E01.mkv");

        append(&path);

        assert_eq!(
            fixture.next_change_for(&path).await,
            changed(library_id, &path)
        );
    }

    #[tokio::test]
    async fn should_wait_one_stabilization_period_when_a_new_file_does_not_change() {
        // Long enough that the delivery time of the operating system stays well below one period.
        let stabilization_period = Duration::from_secs(2);
        let mut fixture = Fixture::start(stabilization_period);
        let movies = fixture.folder("movies");
        fixture.add_library(&movies);
        let path = movies.join("Movie (2024).mkv");
        let written = Instant::now();

        append(&path);
        fixture.next_change_for(&path).await;

        let waited = written.elapsed();
        assert!(
            waited >= stabilization_period && waited < stabilization_period * 2,
            "the change arrived {waited:?} after the write"
        );
    }

    #[tokio::test]
    async fn should_report_a_file_only_after_the_file_stops_changing() {
        let mut fixture = Fixture::start(LONG_STABILIZATION_PERIOD);
        let movies = fixture.folder("movies");
        fixture.add_library(&movies);
        let path = movies.join("Movie (2024).mkv");

        let copy = keep_changing(&path, LONG_STABILIZATION_PERIOD * 2);
        let last_write = tokio::select! {
            last_write = copy => last_write.expect("a finished copy"),
            change = fixture.next_change_for(&path) => {
                panic!("{change:?} arrived while the file was still changing")
            }
        };
        fixture.next_change_for(&path).await;

        assert!(
            last_write.elapsed() >= LONG_STABILIZATION_PERIOD,
            "the change arrived {:?} after the last write",
            last_write.elapsed()
        );
    }

    #[tokio::test]
    async fn should_report_a_settled_file_when_another_file_is_still_changing() {
        let mut fixture = Fixture::start(LONG_STABILIZATION_PERIOD);
        let movies = fixture.folder("movies");
        fixture.add_library(&movies);
        let copying = movies.join("Copying (2024).mkv");
        append(&copying);
        let copy = keep_changing(&copying, Duration::MAX);
        let settled = movies.join("Settled (2024).mkv");

        append(&settled);
        let mut changes = Vec::new();
        loop {
            let change = fixture.next_change().await;
            if change.path == settled {
                break;
            }
            changes.push(change);
        }
        copy.abort();

        assert_eq!(
            changes,
            [],
            "the settled file must be the first report while the copy goes on"
        );
    }

    #[tokio::test]
    async fn should_report_a_file_once_when_the_file_changes_several_times_before_it_stops_changing()
     {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let movies = fixture.folder("movies");
        let library_id = fixture.add_library(&movies);
        let path = movies.join("Movie (2024).mkv");

        for _ in 0..3 {
            append(&path);
        }

        assert_eq!(
            fixture.changes_until_settled(&movies).await,
            [changed(library_id, &path)]
        );
    }

    #[tokio::test]
    async fn should_report_a_file_again_when_the_file_changes_after_it_was_reported() {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let movies = fixture.folder("movies");
        let library_id = fixture.add_library(&movies);
        let path = movies.join("Movie (2024).mkv");
        append(&path);
        fixture.next_change_for(&path).await;

        append(&path);

        assert_eq!(
            fixture.next_change_for(&path).await,
            changed(library_id, &path)
        );
    }

    #[tokio::test]
    async fn should_report_a_file_as_deleted_when_the_file_is_deleted_before_it_stops_changing() {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let movies = fixture.folder("movies");
        let library_id = fixture.add_library(&movies);
        let path = movies.join("Movie (2024).mkv");

        append(&path);
        fs::remove_file(&path).expect("a deleted file");

        assert_eq!(
            fixture.next_change_for(&path).await,
            deleted(library_id, &path)
        );
    }

    #[tokio::test]
    async fn should_report_nothing_when_a_file_is_read() {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let movies = fixture.folder("movies");
        let path = movies.join("Movie (2024).mkv");
        append(&path);
        fixture.add_library(&movies);
        fixture.settle_earlier_writes(&movies).await;

        fs::read(&path).expect("a read file");

        assert_eq!(fixture.changes_until_settled(&movies).await, []);
    }

    #[tokio::test]
    async fn should_report_a_file_as_changed_when_the_file_is_recreated_before_it_stops_changing() {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let movies = fixture.folder("movies");
        let library_id = fixture.add_library(&movies);
        let path = movies.join("Movie (2024).mkv");

        append(&path);
        fs::remove_file(&path).expect("a deleted file");
        append(&path);

        assert_eq!(
            fixture.next_change_for(&path).await,
            changed(library_id, &path)
        );
    }

    // macOS withholds events for paths that the process cannot read. Production runs on Linux.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn should_report_a_file_as_changed_when_the_watcher_cannot_read_the_file() {
        struct Unlocked<'a>(&'a Path);

        impl Drop for Unlocked<'_> {
            fn drop(&mut self) {
                fs::set_permissions(self.0, fs::Permissions::from_mode(0o755))
                    .expect("an unlocked folder");
            }
        }

        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let movies = fixture.folder("movies");
        let locked = fixture.folder("movies/Movie (2024)");
        let path = locked.join("Movie (2024).mkv");
        append(&path);
        let library_id = fixture.add_library(&movies);

        append(&path);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("a locked folder");
        let _unlocked = Unlocked(&locked);

        assert_eq!(
            fixture.next_change_for(&path).await,
            changed(library_id, &path)
        );
    }
}

mod folders {
    use super::*;

    #[tokio::test]
    async fn should_report_the_files_of_a_new_folder_and_not_the_folder_when_the_folder_appears() {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let shows = fixture.folder("shows");
        fixture.folder("shows/Show (2024)");
        let library_id = fixture.add_library(&shows);
        let season = fixture.folder("shows/Show (2024)/Season 01");
        let episodes: Vec<PathBuf> = (1..=10)
            .map(|episode| season.join(format!("Show (2024) - S01E{episode:02}.mkv")))
            .collect();

        for episode in &episodes {
            append(episode);
        }

        let mut changes = fixture.changes_until_reported(&shows, &episodes).await;
        changes.sort_by(|left, right| left.path.cmp(&right.path));
        assert_eq!(
            changes,
            episodes
                .iter()
                .map(|episode| changed(library_id, episode))
                .collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn should_report_the_files_of_a_folder_when_the_folder_is_moved_into_a_library() {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let movies = fixture.folder("movies");
        let library_id = fixture.add_library(&movies);
        let download = fixture.folder("downloads/Movie (2024)");
        append(&download.join("Movie (2024).mkv"));
        append(&download.join("Movie (2024).en.srt"));
        let movie = movies.join("Movie (2024)");
        let files = [
            movie.join("Movie (2024).en.srt"),
            movie.join("Movie (2024).mkv"),
        ];

        fs::rename(&download, &movie).expect("a folder moved into the library");

        let mut changes = fixture.changes_until_reported(&movies, &files).await;
        changes.sort_by(|left, right| left.path.cmp(&right.path));
        assert_eq!(changes, files.map(|file| changed(library_id, &file)));
    }

    // macOS reports both renames of a path as one rename without a direction. Production runs on
    // Linux.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn should_report_the_old_folder_as_deleted_before_the_new_files_when_a_folder_is_replaced()
     {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let movies = fixture.folder("movies");
        let title = fixture.folder("movies/Title");
        append(&title.join("old.mkv"));
        let archive = fixture.folder("archive");
        let replacement = fixture.folder("downloads/Title");
        append(&replacement.join("new.mkv"));
        let library_id = fixture.add_library(&movies);
        fixture.settle_earlier_writes(&movies).await;
        let new_file = title.join("new.mkv");

        fs::rename(&title, archive.join("Title")).expect("a folder moved out of the library");
        fs::rename(&replacement, &title).expect("a folder moved into the library");
        // An importer sets the folder's mode a moment after the move, once the walk has handed
        // the new file to the debouncer. The pause only places the mode change there.
        tokio::time::sleep(WRITE_INTERVAL).await;
        fs::set_permissions(&title, fs::Permissions::from_mode(0o750)).expect("a changed mode");

        assert_eq!(
            fixture
                .changes_until_reported(&movies, &[title.clone(), new_file.clone()])
                .await,
            [deleted(library_id, &title), changed(library_id, &new_file)]
        );
    }

    // After both sentinels settle, FSEvents can report the folder's creation again together with
    // the folder's metadata events. Production runs on Linux.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn should_report_nothing_when_the_metadata_of_a_folder_changes() {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let movies = fixture.folder("movies");
        let movie = fixture.folder("movies/Movie (2024)");
        append(&movie.join("Movie (2024).mkv"));
        fixture.add_library(&movies);
        fixture.settle_earlier_writes(&movies).await;

        fs::set_permissions(&movie, fs::Permissions::from_mode(0o700)).expect("a changed mode");
        touch(&File::open(&movie).expect("an open folder"));

        assert_eq!(fixture.changes_until_settled(&movies).await, []);
    }

    // On macOS, notify restarts its FSEvents stream for each added or removed library, and the
    // restarted stream can report earlier writes again. Production runs on Linux.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn should_report_nothing_when_a_folder_changes_while_the_watcher_cannot_reach_the_folder()
    {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let shows = fixture.folder("shows");
        let show = fixture.folder("shows/Show (2024)");
        let season = fixture.folder("shows/Show (2024)/Season 01");
        append(&season.join("Show (2024) - S01E01.mkv"));
        fixture.add_library(&shows);
        fixture.settle_earlier_writes(&shows).await;
        let open_season = File::open(&season).expect("an open folder");
        let delivered = shows.join("delivered");

        fs::set_permissions(&show, fs::Permissions::from_mode(0o600))
            .expect("a folder that cannot be searched");
        touch(&open_season);
        // notify delivers the events of one inotify stream in order, so the report of a file
        // written after the touch shows that the watcher saw the touch. The folder keeps changing
        // until then and settles only after access returns.
        File::create(&delivered).expect("a file written after the touch");
        let touching = tokio::spawn(async move {
            loop {
                tokio::time::sleep(WRITE_INTERVAL).await;
                touch(&open_season);
            }
        });
        let mut changes = fixture.changes_before(&delivered).await;
        touching.abort();
        let _ = touching.await;
        fs::set_permissions(&show, fs::Permissions::from_mode(0o755))
            .expect("a folder that can be searched again");
        changes.extend(fixture.changes_until_settled(&shows).await);

        assert_eq!(changes, []);
    }

    #[tokio::test]
    async fn should_report_a_folder_as_deleted_when_the_folder_is_moved_out_of_a_library() {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let movies = fixture.folder("movies");
        let movie = fixture.folder("movies/Movie (2024)");
        append(&movie.join("Movie (2024).mkv"));
        append(&movie.join("Movie (2024).en.srt"));
        let archive = fixture.folder("archive");
        let library_id = fixture.add_library(&movies);
        fixture.settle_earlier_writes(&movies).await;

        fs::rename(&movie, archive.join("Movie (2024)"))
            .expect("a folder moved out of the library");

        assert_eq!(
            fixture.changes_until_settled(&movies).await,
            [deleted(library_id, &movie)]
        );
    }
}

mod soft_links {
    use std::os::unix::fs::symlink;

    use super::*;

    struct Import {
        movies: PathBuf,
        library_id: Uuid,
        real: PathBuf,
        marker: PathBuf,
        alias: PathBuf,
    }

    /// Watches `movies` with a `Real` folder and moves in an `Album` folder that holds a marker and
    /// a soft link to `Real`.
    async fn import_an_album_with_a_soft_link(fixture: &mut Fixture) -> Import {
        let movies = fixture.folder("movies");
        let real = fixture.folder("movies/Real");
        append(&real.join("existing.mkv"));
        let library_id = fixture.add_library(&movies);
        fixture.settle_earlier_writes(&movies).await;
        let download = fixture.folder("downloads/Album");
        append(&download.join("marker.nfo"));
        symlink(&real, download.join("Alias")).expect("a soft link");
        let album = movies.join("Album");

        fs::rename(&download, &album).expect("a folder moved into the library");

        Import {
            movies,
            library_id,
            real,
            marker: album.join("marker.nfo"),
            alias: album.join("Alias"),
        }
    }

    #[tokio::test]
    async fn should_report_a_soft_link_itself_when_a_folder_with_a_soft_link_moves_into_a_library()
    {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let import = import_an_album_with_a_soft_link(&mut fixture).await;
        let paths = [import.alias.clone(), import.marker.clone()];

        let mut changes = fixture.changes_until_reported(&import.movies, &paths).await;

        changes.sort_by(|left, right| left.path.cmp(&right.path));
        assert_eq!(changes, paths.map(|path| changed(import.library_id, &path)));
    }

    #[tokio::test]
    async fn should_report_a_file_under_its_real_path_when_a_soft_link_leads_to_its_folder() {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let import = import_an_album_with_a_soft_link(&mut fixture).await;
        fixture
            .changes_until_reported(&import.movies, &[import.marker])
            .await;
        let path = import.real.join("true.mkv");

        append(&path);

        assert_eq!(
            fixture.changes_until_settled(&import.movies).await,
            [changed(import.library_id, &path)]
        );
    }

    #[tokio::test]
    async fn should_report_a_broken_soft_link_as_changed_when_the_link_appears() {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let movies = fixture.folder("movies");
        let library_id = fixture.add_library(&movies);
        let link = movies.join("Broken");

        symlink(fixture.root.join("missing"), &link).expect("a broken soft link");

        assert_eq!(
            fixture.next_change_for(&link).await,
            changed(library_id, &link)
        );
    }
}

mod library_matching {
    use super::*;

    #[tokio::test]
    async fn should_report_a_change_for_the_library_with_the_longest_folder_when_library_folders_overlap()
     {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let movies = fixture.folder("movies");
        let special = fixture.folder("movies/special");
        fixture.add_library(&movies);
        let special_id = fixture.add_library(&special);
        let path = special.join("Movie (2024).mkv");

        append(&path);

        assert_eq!(
            fixture.next_change_for(&path).await,
            changed(special_id, &path)
        );
    }

    #[tokio::test]
    async fn should_report_a_change_for_the_enclosing_library_when_a_folder_only_shares_a_name_prefix_with_another_library()
     {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let media = fixture.folder("media");
        let film = fixture.folder("media/film");
        let films = fixture.folder("media/films");
        let media_id = fixture.add_library(&media);
        fixture.add_library(&film);
        let path = films.join("title.mkv");

        append(&path);

        assert_eq!(
            fixture.next_change_for(&path).await,
            changed(media_id, &path)
        );
    }
}

mod library_set {
    use super::*;

    /// Keeps `path` changing and returns once the debouncer holds a pending change for `path`.
    ///
    /// The marker in `marker_folder` settles one stabilization period after its write. By then
    /// the earlier events for `path` have reached the debouncer, and the writes keep `path`
    /// pending.
    async fn keep_pending(
        fixture: &mut Fixture,
        path: &Path,
        marker_folder: &Path,
    ) -> JoinHandle<Instant> {
        append(path);
        let copy = keep_changing(path, Duration::MAX);
        let marker = marker_folder.join("marker");
        append(&marker);
        fixture.next_change_for(&marker).await;
        copy
    }

    #[tokio::test]
    async fn should_report_a_later_library_when_a_library_is_removed_from_an_empty_set() {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        fixture
            .watcher
            .remove_library(Uuid::new_v4())
            .expect("an ignored removal");
        let movies = fixture.folder("movies");
        let movies_id = fixture.add_library(&movies);
        let path = movies.join("Movie (2024).mkv");

        append(&path);

        assert_eq!(
            fixture.next_change_for(&path).await,
            changed(movies_id, &path)
        );
    }

    #[tokio::test]
    async fn should_report_the_files_of_the_sole_library_when_the_library_is_removed_and_added_again()
     {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let movies = fixture.folder("movies");
        let movies_id = fixture.add_library(&movies);
        fixture
            .watcher
            .remove_library(movies_id)
            .expect("a removed library");
        fixture
            .watcher
            .add_library(Library {
                id: movies_id,
                folder: movies.clone(),
            })
            .expect("a library added again");
        let path = movies.join("Movie (2024).mkv");

        append(&path);

        assert_eq!(
            fixture.next_change_for(&path).await,
            changed(movies_id, &path)
        );
    }

    #[tokio::test]
    async fn should_report_nothing_for_a_pending_change_when_its_library_is_removed() {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let movies = fixture.folder("movies");
        let shows = fixture.folder("shows");
        let movies_id = fixture.add_library(&movies);
        fixture.add_library(&shows);
        let copy = keep_pending(&mut fixture, &movies.join("Movie (2024).mkv"), &shows).await;

        fixture
            .watcher
            .remove_library(movies_id)
            .expect("a removed library");
        copy.abort();

        assert_eq!(fixture.changes_until_settled(&shows).await, []);
    }

    #[tokio::test]
    async fn should_report_a_pending_change_for_the_enclosing_library_when_the_nested_library_is_removed()
     {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let movies = fixture.folder("movies");
        let special = fixture.folder("movies/special");
        let movies_id = fixture.add_library(&movies);
        let special_id = fixture.add_library(&special);
        let path = special.join("Movie (2024).mkv");
        let copy = keep_pending(&mut fixture, &path, &movies).await;

        fixture
            .watcher
            .remove_library(special_id)
            .expect("a removed library");
        copy.abort();

        assert_eq!(
            fixture.next_change_for(&path).await,
            changed(movies_id, &path)
        );
    }

    #[tokio::test]
    async fn should_report_the_files_of_a_library_when_the_library_is_added_to_a_watched_set() {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let movies = fixture.folder("movies");
        let shows = fixture.folder("shows");
        fixture.add_library(&movies);
        let shows_id = fixture.add_library(&shows);
        let path = shows.join("Show (2024) - S01E01.mkv");

        append(&path);

        assert_eq!(
            fixture.next_change_for(&path).await,
            changed(shows_id, &path)
        );
    }

    #[tokio::test]
    async fn should_stop_reporting_the_files_of_a_library_when_the_library_is_removed() {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let movies = fixture.folder("movies");
        let shows = fixture.folder("shows");
        let movies_id = fixture.add_library(&movies);
        fixture.add_library(&shows);
        fixture
            .watcher
            .remove_library(movies_id)
            .expect("a removed library");

        append(&movies.join("Movie (2024).mkv"));

        assert_eq!(fixture.changes_until_settled(&shows).await, []);
    }

    #[tokio::test]
    async fn should_report_the_files_of_a_nested_library_for_the_enclosing_library_when_the_nested_library_is_removed()
     {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let movies = fixture.folder("movies");
        let special = fixture.folder("movies/special");
        let movies_id = fixture.add_library(&movies);
        let special_id = fixture.add_library(&special);
        fixture
            .watcher
            .remove_library(special_id)
            .expect("a removed library");
        let path = special.join("Movie (2024).mkv");

        append(&path);

        assert_eq!(
            fixture.next_change_for(&path).await,
            changed(movies_id, &path)
        );
    }

    #[tokio::test]
    async fn should_keep_reporting_a_nested_library_when_the_enclosing_library_is_removed() {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let movies = fixture.folder("movies");
        let special = fixture.folder("movies/special");
        let movies_id = fixture.add_library(&movies);
        let special_id = fixture.add_library(&special);
        fixture
            .watcher
            .remove_library(movies_id)
            .expect("a removed library");
        let path = special.join("Movie (2024).mkv");

        append(&path);

        assert_eq!(
            fixture.next_change_for(&path).await,
            changed(special_id, &path)
        );
    }

    #[tokio::test]
    async fn should_keep_reporting_the_watched_libraries_when_an_unknown_library_is_removed() {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let movies = fixture.folder("movies");
        let movies_id = fixture.add_library(&movies);
        fixture
            .watcher
            .remove_library(Uuid::new_v4())
            .expect("an ignored removal");
        let path = movies.join("Movie (2024).mkv");

        append(&path);

        assert_eq!(
            fixture.next_change_for(&path).await,
            changed(movies_id, &path)
        );
    }

    #[tokio::test]
    async fn should_keep_reporting_the_watched_libraries_when_a_library_folder_cannot_be_watched() {
        let mut fixture = Fixture::start(SHORT_STABILIZATION_PERIOD);
        let movies = fixture.folder("movies");
        let movies_id = fixture.add_library(&movies);
        fixture
            .watcher
            .add_library(Library {
                id: Uuid::new_v4(),
                folder: fixture.root.join("missing"),
            })
            .expect_err("a missing folder cannot be watched");
        let path = movies.join("Movie (2024).mkv");

        append(&path);

        assert_eq!(
            fixture.next_change_for(&path).await,
            changed(movies_id, &path)
        );
    }
}

mod shutdown {
    use tokio::sync::mpsc::error::TryRecvError;

    use super::*;

    #[tokio::test]
    async fn should_end_the_change_stream_without_reporting_a_pending_change_when_the_watcher_shuts_down()
     {
        let mut fixture = Fixture::start(Duration::from_secs(60));
        let movies = fixture.folder("movies");
        fixture.add_library(&movies);
        append(&movies.join("Movie (2024).mkv"));
        let Fixture {
            watcher,
            mut changes,
            ..
        } = fixture;

        watcher.shutdown();

        assert_eq!(changes.try_recv(), Err(TryRecvError::Disconnected));
    }

    /// Returns the paths under `folder` that the process holds open.
    #[cfg(target_os = "linux")]
    fn open_paths_under(folder: &Path) -> Vec<PathBuf> {
        fs::read_dir("/proc/self/fd")
            .expect("the open file descriptors")
            .filter_map(|entry| fs::read_link(entry.ok()?.path()).ok())
            .filter(|path| path.starts_with(folder))
            .collect()
    }

    // Only Linux lists the open file descriptors of a process under /proc.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn should_stop_walking_a_new_folder_when_the_watcher_shuts_down() {
        let mut fixture = Fixture::start(Duration::from_secs(60));
        let movies = fixture.folder("movies");
        fixture.add_library(&movies);
        let download = fixture.folder("downloads/Season 01");
        for episode in 0..20_000 {
            File::create(download.join(format!("Show (2024) - S01E{episode:05}.mkv")))
                .expect("an episode");
        }
        let season = movies.join("Season 01");
        fs::rename(&download, &season).expect("a folder moved into the library");
        let started = Instant::now();
        while open_paths_under(&season).is_empty() {
            assert!(
                started.elapsed() < HANG_GUARD,
                "the walk never opened the folder"
            );
            std::thread::yield_now();
        }

        fixture.watcher.shutdown();

        assert_eq!(open_paths_under(&season), Vec::<PathBuf>::new());
    }
}
