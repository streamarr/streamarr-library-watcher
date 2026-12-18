# Java watcher test mapping

Before this repository existed, `streamarr-server` watched library folders with Java code: `DirectoryWatchingService`, `FileEventProcessor`, `PollingFileStabilityChecker`, `LibraryAddedWatchStarter` and `LibraryWatcherConfig`.
Four test classes hold 53 tests for that code.
Before the server removes the Java code, every one of the 53 tests maps to exactly one outcome
([streamarr/streamarr-server#1211](https://github.com/streamarr/streamarr-server/issues/1211), "Library watcher tests"):

- **Rust**: a named test in this repository checks the behavior.
- **Server**: a later `streamarr-server` pull request writes a server test. The server test starts from a JetStream message that reports the change. The table says what the server test checks.
- **No counterpart**: the Java test checks only a Java implementation detail. The table gives the reason.

The port succeeds when every mapped test passes.

| Outcome | Tests |
| --- | --- |
| Rust | 35 |
| Server | 8 |
| No counterpart | 10 |
| Total | 53 |

Rust test names below are relative to their file.
Tests in `tests/library_watcher.rs` drive the public `LibraryWatcher` with real files and folders.
Tests in `tests/nats.rs` run the whole library watcher against NATS in Testcontainers. A fake answers for the server instances, and each test reads the reported changes from the JetStream work queue.
A name without a file belongs to `tests/library_watcher.rs`.
`src/library_watcher.rs` holds the one unit test that the public API cannot reach.

## `DirectoryWatchingServiceTest` (16)

| Java test | Outcome | Counterpart |
| --- | --- | --- |
| `shouldRejectAWatcherWhenItsRetrySleeperIsMissing` | No counterpart | The sleeper paused the Java retry loop. JetStream redelivery replaces the retry loop, so the library watcher has no retry sleeper. |
| `shouldSkipSetupWhenNoDirectoriesConfigured` | Rust | `file_changes::should_report_a_new_file_as_changed_when_the_file_stops_changing` starts the library watcher with no library and then adds the first library. |
| `shouldStartWatcherWhenFirstDirectoryAdded` | Rust | `file_changes::should_report_a_new_file_as_changed_when_the_file_stops_changing` |
| `shouldRestartWatcherWhenAdditionalDirectoryAdded` | Rust | `library_set::should_report_the_files_of_a_library_when_the_library_is_added_to_a_watched_set` |
| `shouldLeaveCommonForkJoinPoolIdleWhenWatchingDirectory` | No counterpart | The common fork-join pool exists only in the Java virtual machine. |
| `shouldDoNothingWhenRemovingFromEmptyDirectorySet` | Rust | `library_set::should_report_a_later_library_when_a_library_is_removed_from_an_empty_set` |
| `shouldDoNothingWhenRemovingDirectoryNotInWatchSet` | Rust | `library_set::should_keep_reporting_the_watched_libraries_when_an_unknown_library_is_removed` |
| `shouldStopWatcherWhenLastDirectoryRemoved` | Rust | `library_set::should_report_the_files_of_the_sole_library_when_the_library_is_removed_and_added_again` |
| `shouldRestartWatcherWithRemainingDirectories` | Rust | `library_set::should_keep_reporting_a_nested_library_when_the_enclosing_library_is_removed` |
| `shouldHandleStopWatchingWhenWatcherIsNull` | No counterpart | The Java service held a null watcher until the first folder arrived. The Rust `LibraryWatcher` exists only once started. |
| `shouldCloseWatcherAndShutdownProcessor` | Rust | `shutdown::should_end_the_change_stream_without_reporting_a_pending_change_when_the_watcher_shuts_down` |
| `shouldStopWatchingDirectoryOnLibraryRemovedEvent` | Rust | `library_list::should_stop_watching_a_library_when_a_library_event_removes_the_library` in `tests/nats.rs` |
| `shouldReturnImmediatelyWhenAsyncWatchingIsTriggered` | No counterpart | Spring called the Java service from a transaction listener, which must not block. The library watcher has no Spring caller. |
| `shouldNotBlockCallingThreadWhenInitializingWithExistingLibraries` | No counterpart | Spring initialized the Java service on its startup thread, which must not block. The library watcher has no Spring caller. |
| `shouldNotPropagateExceptionWhenAsyncWatcherSetupFails` | Rust | `library_list::should_watch_the_other_listed_libraries_when_a_listed_folder_cannot_be_watched` in `tests/nats.rs`. A library event makes the library watcher request the library list, and the library watcher applies every list the same way. |
| `shouldNotPropagateExceptionWhenSetupFailsOnInitialization` | Rust | `library_list::should_watch_the_other_listed_libraries_when_a_listed_folder_cannot_be_watched` in `tests/nats.rs`. The library watcher cannot watch one folder of the list that it requests at startup. |

## `FileEventProcessorTest` (28)

| Java test | Outcome | Counterpart |
| --- | --- | --- |
| `shouldRecoverAProbeRequestWhenSnapshotReadingFailsWithoutAnotherFileEvent` | Server | When recording the probe request fails, the server leaves the message unacknowledged. JetStream delivers the message again, and the server then records the probe request. |
| `shouldWaitLongerBeforeEachRetryWhenProbeRequestsKeepFailing` | No counterpart | The Java retry loop backed off inside the process. JetStream redelivers an unacknowledged message after the acknowledgment wait that NATS sets by default. |
| `shouldDelayTheProbeRequestWhenTheFileIsStillChanging` | Rust | `publishing::should_publish_a_new_file_only_after_the_file_stops_changing` in `tests/nats.rs` |
| `shouldRequestProbesForOtherFilesWhenOneFileIsStillChanging` | Rust | `file_changes::should_report_a_settled_file_when_another_file_is_still_changing` writes the first chunk of the copy before the settled file and keeps the copy going until the settled file is reported. |
| `shouldCancelAPendingProbeRequestWhenItsWatcherWorkIsCancelled` (deletion, reset, shutdown) | No counterpart | The three cases stop the Java retry loop. JetStream redelivery replaces the retry loop. The stream keeps only the newest message per path, so a reported deletion replaces a pending change. |
| `shouldAcceptALaterFileEventWhenProcessingFailsForANonRetryableReason` | Server | After the server rejects a reported change for a reason that a retry cannot fix, the server processes a later change for the same path. |
| `shouldNotProcessEventsWhenShutDown` | Rust | `shutdown::should_end_the_change_stream_without_reporting_a_pending_change_when_the_watcher_shuts_down` |
| `shouldNotThrowWhenOverflowEventReceived` | Rust | `library_watcher::tests::should_warn_when_the_event_buffer_overflows` in `src/library_watcher.rs` |
| `shouldNotProcessFileWhenExtensionIsUnsupported` | Server | The server ignores a reported change to `readme.txt` and creates no media file. |
| `shouldProcessFileWhenStable` | Server | For a reported change to a media file, the server creates the media file and records its probe request. |
| `shouldNotProcessFileWhenUnstable` | Rust | `publishing::should_publish_a_modified_file_only_after_the_file_stops_changing` in `tests/nats.rs` |
| `shouldDeduplicateWhenMultipleEventsForSamePath` | Rust | `file_changes::should_report_a_file_once_when_the_file_changes_several_times_before_it_stops_changing` |
| `shouldSkipStabilityCheckWhenNoLibraryMatchesPath` | Rust | `library_set::should_report_nothing_for_a_pending_change_when_its_library_is_removed` writes under the library folder and removes the library before the change settles. |
| `shouldResolveToLongestMatchWhenLibraryPathsOverlap` | Rust | `library_matching::should_report_a_change_for_the_library_with_the_longest_folder_when_library_folders_overlap` |
| `shouldSkipStabilityCheckWhenPathSharesStringPrefixButNotPathPrefix` | Rust | `library_matching::should_report_a_change_for_the_enclosing_library_when_a_folder_only_shares_a_name_prefix_with_another_library` |
| `shouldCleanUpInFlightMapWhenProcessingCompletes` | Rust | `file_changes::should_report_a_file_again_when_the_file_changes_after_it_was_reported` |
| `shouldCleanUpInFlightMapWhenStabilityFails` | No counterpart | The Java checker could give up on a file and return failure, and the Java processor then removed the path from its in-flight map. `notify-debouncer-mini` never gives up on a pending path, so the library watcher has no failed check and no in-flight map. |
| `shouldInterruptStabilityCheckWhenFileIsDeleted` | Rust | `file_changes::should_report_a_file_as_deleted_when_the_file_is_deleted_before_it_stops_changing` |
| `shouldRemoveFromInFlightMapWhenDeleteEventReceived` | Rust | `file_changes::should_report_a_file_as_changed_when_the_file_is_recreated_before_it_stops_changing` |
| `shouldCleanUpInFlightMapWhenProcessingThrowsException` | Server | When processing a reported change throws, the server still processes the next change for the same path. |
| `shouldSkipStabilityCheckWhenLibraryAddedAfterReset` | No counterpart | The Java processor matched paths against its own copy of the library list, and that copy could lag behind the database. The library watcher matches paths against the libraries that the library watcher watches. |
| `shouldInterruptInFlightStabilityChecksWhenShutDown` | Rust | `shutdown::should_end_the_change_stream_without_reporting_a_pending_change_when_the_watcher_shuts_down` |
| `shouldReprocessFileWhenDeleteCancelsInFlightCheck` | Rust | `file_changes::should_report_a_file_as_changed_when_the_file_is_recreated_before_it_stops_changing` |
| `shouldSkipStabilityCheckWhenPathIsDirectory` | Rust | `folders::should_report_the_files_of_a_new_folder_and_not_the_folder_when_the_folder_appears` |
| `shouldAnnounceASubtitleFileOnceItIsStableWhenTheWatcherReportsIt` (create, modify) | Server | For a reported change to a subtitle file, the server announces the subtitle file, creates no media file and records no probe request. |
| `shouldAnnounceASubtitleFileAtOnceWhenTheWatcherReportsItDeleted` | Server | For a reported deletion of a subtitle file, the server announces the subtitle file. |
| `shouldAnnounceNothingWhenASubtitleFileNeverStabilizes` | Rust | `publishing::should_publish_a_new_file_only_after_the_file_stops_changing` in `tests/nats.rs` |
| `shouldAnnounceNoSubtitleFileWhenTheWatcherReportsAMediaFileDeleted` | Server | For a reported deletion of a media file, the server announces no subtitle file. |

## `PollingFileStabilityCheckerTest` (8)

| Java test | Outcome | Counterpart |
| --- | --- | --- |
| `shouldReturnTrueWhenFileIsAlreadyStable` | Rust | `file_changes::should_report_a_new_file_as_changed_when_the_file_stops_changing` |
| `shouldReturnTrueWhenFileStabilizesAfterGrowing` | Rust | `file_changes::should_report_a_file_only_after_the_file_stops_changing` |
| `shouldReturnFalseWhenFileDoesNotExist` | Rust | `file_changes::should_report_a_file_as_deleted_when_the_file_is_deleted_before_it_stops_changing` |
| `shouldReturnFalseWhenFileIsDeletedDuringCheck` | Rust | `file_changes::should_report_a_file_as_deleted_when_the_file_is_deleted_before_it_stops_changing` |
| `shouldReturnFalseWhenMaxWaitExceeded` | No counterpart | The max wait freed the thread that polled the file size. The library watcher polls no file and holds no thread per file. |
| `shouldReturnFalseWhenFileIsInaccessible` | Rust | `file_changes::should_report_a_file_as_changed_when_the_watcher_cannot_read_the_file` runs only on Linux, because macOS sends no event for a path that the process cannot read. |
| `shouldReturnTrueWhenFileIsZeroBytes` | Rust | `file_changes::should_report_a_new_file_as_changed_when_the_file_stops_changing` creates an empty file. |
| `shouldReturnFalseWhenInterrupted` | Rust | `shutdown::should_end_the_change_stream_without_reporting_a_pending_change_when_the_watcher_shuts_down` |

## `LibraryAddedWatchStarterTest` (1)

| Java test | Outcome | Counterpart |
| --- | --- | --- |
| `shouldStartDirectoryWatchingWhenLibraryEventIsReceived` | Rust | `library_list::should_watch_a_library_when_a_library_event_adds_the_library` in `tests/nats.rs` |

## Integration tests that build the Java watcher

Two server integration tests build the Java watcher directly. A JetStream message alone cannot replace either test.

| Java test | Outcome | Counterpart |
| --- | --- | --- |
| `SchedulerProbeQuietPeriodIT.shouldSpendOneQuietPeriodWhenTheWatcherWaitsForAnUnchangedFile` | Rust and server | The test splits in two. `file_changes::should_wait_one_stabilization_period_when_a_new_file_does_not_change` checks that the wait lasts at least one stabilization period and less than two. A server test starts from a JetStream message for an unchanged file and checks that the server records the probe request without waiting a quiet period. |
| `MediaFileProbeTaskSchedulingIT.shouldRecoverWatcherSchedulingWhenTheDatabaseRecoversWithoutAnotherFileEvent` | Server | While PostgreSQL rejects the probe request, the server leaves the message unacknowledged. JetStream delivers the message again after PostgreSQL recovers, and the server records the probe request for the replaced file. |

The other five tests in `SchedulerProbeQuietPeriodIT` and the other six tests in `MediaFileProbeTaskSchedulingIT` do not build the Java watcher and must still pass.
`ProbeTaskCompletion` and `SchedulerProbeQuietPeriodIT` read `library.watcher.stabilization-period-seconds` as the probe quiet period, so the server keeps that setting and `LibraryWatcherPropertiesTest` until the server gives the quiet period a setting of its own.

## Behavior that differs from the Java watcher

- The Java checker read the file size every `LIBRARY_WATCHER_POLL_INTERVAL` seconds and gave up after `LIBRARY_WATCHER_MAX_WAIT` seconds. The library watcher reports a path once no event for the path arrives within `LIBRARY_WATCHER_STABILIZATION_PERIOD` seconds (default 30). The library watcher reads neither of the other two settings.
- The library watcher refuses to start when `LIBRARY_WATCHER_STABILIZATION_PERIOD` is not a whole number from 1 to 2147483647. The server reads the same variable as a Java `int`, and 2147483647 is the largest `int`. The Java properties replaced a value of 0 or below with the default.
- The library watcher reports every deletion under a library folder. The Java processor announced only deleted subtitle files.
- When a folder appears in a library, the library watcher waits until each file inside the folder stops changing and then reports each file. The library watcher never reports the new folder itself. The Java watcher sent an event for every file inside a new folder too.
- When a folder is deleted or moved away, the library watcher reports the folder path as deleted and keeps no index of the files inside. The server treats a deleted path as covering every file under that path. The Java watcher reported each known file under the folder as deleted.
- When another folder takes the path of a deleted or moved-away folder before the stabilization period ends, the library watcher reports the path as deleted before the files of the new folder.
- When the library watcher cannot read a changed path, the library watcher reports the path as changed and the server decides. The Java checker skipped the file.
