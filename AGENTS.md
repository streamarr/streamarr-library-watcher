# Streamarr Library Watcher - Project Guidelines

## Commands
- `rust-toolchain.toml` pins the Rust toolchain. rustup installs the pinned toolchain on first use.
- `cargo test` runs every test. `cargo test <name>` runs the tests whose names contain `<name>`.
- `cargo fmt` formats the code. Format before committing. CI runs `cargo fmt --check`.
- `cargo clippy --all-targets -- -D warnings` lints the code. CI fails on any Clippy warning.
- CI runs on Linux, where `notify` uses inotify. On macOS, `notify` uses FSEvents, so a local run does not prove Linux behavior. The following commands run the tests on Linux with the pinned toolchain. The container runs as your own user. Root can read a file without permission, so the test of an unreadable file would then pass without checking the permission error. The tests in `tests/nats.rs` start NATS through the Docker socket. With Docker Desktop, group 0 owns the socket inside the container, and the NATS container publishes its port on `host.docker.internal`. The tests of the release validation need `jq`, which the Rust image lacks, so the command mounts the image of `jq`.
  ```sh
  toolchain=$(sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml)
  docker pull ghcr.io/jqlang/jq:1.8.1
  docker run --rm -u "$(id -u):$(id -g)" --group-add 0 --mount type=image,source=ghcr.io/jqlang/jq:1.8.1,target=/usr/local/sbin -v /var/run/docker.sock:/var/run/docker.sock -e TESTCONTAINERS_HOST_OVERRIDE=host.docker.internal -e HOME=/tmp -e CARGO_HOME=/tmp/cargo -e CARGO_TARGET_DIR=/tmp/target -e RUSTUP_TOOLCHAIN="$toolchain" -v "$PWD":/src:ro -w /src "rust:$toolchain" cargo test
  ```
- `docker build -t streamarr-library-watcher:local .` builds the container image. `LIBRARY_WATCHER_IMAGE=streamarr-library-watcher:local cargo test --test nats -- --ignored` runs the image test against that image. CI builds the image for amd64 and arm64 and runs the image test before it publishes the image.
- `ci.yml`, `publish-release.yml`, `preview.yml` and `preview-cleanup.yml` make five calls to the image and preview workflows in [`streamarr/streamarr-workflows`](https://github.com/streamarr/streamarr-workflows). Keep the five calls at one full commit, followed by `# main`, so that Renovate proposes the next commit.
- The preview build runs pull request code in the default branch's context. Give the build job no secrets, no write access, no cache and no action from the pull request.
- `cargo llvm-cov --lcov --output-path lcov.info` measures test coverage. Install the tools once with `cargo install cargo-llvm-cov --locked` and `rustup component add llvm-tools`. The CI job `Sonar` sends the report to SonarCloud and fails when the quality gate fails.
- [Java watcher test mapping](docs/java-watcher-test-mapping.md) maps each test of the Java code that watched library folders to a Rust test, a server test or no counterpart. Keep the mapping current when a mapped Rust test changes its name.

## Engineering Philosophy

### TDD: Red-Green-Refactor
- Write a failing test first (red).
- Write the minimum code to make the test pass (green).
- Refactor with confidence (refactor).
- Every feature and bug fix starts with a test.
- When fixing a defect, first write a failing test through the public API, then write the smallest test that reproduces the problem, then make both pass.
- Refactor only when the tests are green. Never refactor while a test is red.
- Use the simplest solution that could possibly work.

### Concurrency and Eventual Consistency
- Investigate intermittent failures and establish their root cause before dismissing them.
- Eventual consistency is an intentional design trade-off. Temporary disagreement is acceptable when the system converges correctly without intervention or unintended side effects.
- Before treating a race as a defect, identify the violated guarantee, realistic triggering conditions and observable consequences.
- A synthetic reproducer establishes possibility. Assess likelihood and severity before adding synchronization, counters, flags or protocol fields.
- Recurring, realistic races suggest a design problem. Revisit state ownership and coordination before adding another defensive check.
- Prefer the simplest design that satisfies the required guarantees. Before blocking a merge, explain why the risk justifies the added complexity.

### Tidy First (Kent Beck)
- Separate all changes into two types:
    1. STRUCTURAL: Rearranging code without changing behavior (renaming, extracting functions, moving code)
    2. BEHAVIORAL: Adding or modifying actual functionality
- Never mix structural and behavioral changes in the same commit.
- Always make structural changes first when both are needed.
- Validate that structural changes don't alter behavior by running the tests before and after.

### Commit Discipline
- Only commit when all tests pass and all warnings are resolved.
- Each commit is a single logical unit of work.
- Commit subjects start with the lowercase prefix `structural:` or `behavioral:`, as in streamarr-server, streamarr-web and the transcode worker.
- Small, frequent commits over large, infrequent ones.
- Commit messages must be under 200 words.
- Always use signed commits (`git commit -S`).
- Keep GitHub stacked PR branches linear by rebasing dependent branches onto their updated bases. Put review fixes in ordinary commits. GitHub can lose changes made only inside merge commits when GitHub rebases the remaining stack after a merge.
- NEVER include Co-Authored-By trailers, "Generated by", "Authored by", or any AI attribution bylines in commits, PRs, issues, or any other artifacts.
- Eliminate duplication ruthlessly. Express intent through naming and structure.

### Code Style
- Prefer what `notify` and its debouncer crates already do over hand-written code. Write your own code only where no crate provides the behavior.
- Comments explain non-obvious contracts or why an implementation must be unusual. Comments do not narrate names, control flow or tests, and do not repeat ADR text.
- Use doc comments only for caller-visible contracts.

## Settled Decisions (do not revisit without an ADR)
- Architectural decisions live in the canonical [`streamarr/streamarr-adr`](https://github.com/streamarr/streamarr-adr) repository. Read the relevant ADR before revisiting a decision. Record a newly settled decision there with its `adr/template.adoc` and the next repository-wide number.
- **The library watcher knows paths, not media** ([ADR 0121](https://github.com/streamarr/streamarr-adr/blob/main/adr/0121-a-separate-rust-library-watcher-reports-changed-and-deleted-paths-and-the-server-decides-which-changes-matter.adoc)). The library watcher reports every changed or deleted file under a library folder. When a folder appears, the library watcher reports each file inside the folder and never the folder itself. When a folder is deleted or moved away, the library watcher reports the folder path once as deleted, even when another folder takes the path before the stabilization period ends. The server treats a deleted path as covering every file under the folder. The library watcher never follows a soft link and reports the link as its own path. The server decides which files to ignore, which extensions to reject and which files are subtitle files. Never filter files by name or extension here.
- **No database**: the library watcher has no database driver and never connects to PostgreSQL. The library watcher mounts the media library read-only at the server's path, so reported paths match the server's paths.
- **Messages**: NATS carries messages between Streamarr processes ([ADR 0120](https://github.com/streamarr/streamarr-adr/blob/main/adr/0120-streamarr-processes-exchange-protobuf-messages-through-nats-and-playback-never-depends-on-nats.adoc)). The server owns the `.proto` files. The library watcher uses the Rust crate that the Buf Schema Registry generates and keeps no copy of the definitions.
- **Runtime**: `tokio` is the async runtime, because `async-nats` requires `tokio`.

## Domain Language
- The shared glossary is [`GLOSSARY.md`](https://github.com/streamarr/streamarr-adr/blob/main/GLOSSARY.md) in the canonical [`streamarr/streamarr-adr`](https://github.com/streamarr/streamarr-adr) repository. The glossary is one vocabulary for every Streamarr repository, so this repository keeps no `GLOSSARY.md` of its own.
- Read the glossary before naming a concept. Use a glossary term when you mean that concept. The term's `_Avoid_` list names words that are wrong **for that concept** only, such as "file watcher" for the library watcher. Ordinary words such as `job`, `status` or `task` are fine in their usual software meaning. Most types need no glossary term. Prefer a plain, common name, and if the glossary forces an odd one, propose changing the glossary.
- A new or sharpened term is a pull request to `streamarr-adr`, together with an ADR when the term settles a decision.

## Writing
These rules apply to pull requests, issues, commit messages and documents.
- Active voice, short sentences, one point per sentence. Repeat the noun instead of "it" or "this".
- Use `GLOSSARY.md` terms.
- Use verbs that show what happens, such as "reports the path as deleted", not label verbs such as "handles" or "manages".
- Never name competitor products, private machines, or personal paths.

## Testing
- Test behavior through the public API. Tests in `tests/` start a `LibraryWatcher`, change real files and folders, and read the reported changes. A unit test inside a module is acceptable only where the public API cannot reach the behavior, such as a buffer overflow, or for pure parsing such as settings.
- `tests/workflows.rs` reads the workflows and runs the steps of the preview build and the release validation. Git, Cargo and `jq` are real. The Docker CLI and the GitHub CLI are the fakes in `tests/fixtures`.
- Name each test `should_<expected behavior>_when_<condition>`. Group tests in modules named after the area they cover.
- Each test has one reason to fail. A test must fail when the behavior it names breaks.
- Observe outcomes, such as reported changes and returned values, not calls. Use fakes, never mocking crates.
- Never sleep to wait for an outcome. Wait on the reported changes instead. A timeout guards against a hang and is never the asserted outcome, unless the requirement is a duration.
- Inject a clock where the code owns the timing. The debouncer in `notify-debouncer-mini` reads the real clock, so tests of the stability wait use short real periods.
- Tests that need NATS run NATS with Testcontainers.

## Twelve-Factor Principles ([12factor.net](https://12factor.net))
- **III. Config**: All environment-specific config comes from environment variables. The library watcher parses them once at startup and refuses to start on a malformed value, with a message that names the variable.
- **IV. Backing Services**: NATS and the media mount are attached resources. Configuration points the library watcher at them without code changes.
- **VI. Processes**: The library watcher is stateless. Pending changes live only in memory. A scan picks up any change that the library watcher misses.
- **IX. Disposability**: Fast startup and graceful shutdown. Shutdown stops watching and ends the reported changes.
- **X. Dev/Prod Parity**: CI runs the tests on Linux, where production runs inotify.
- **XI. Logs**: The library watcher writes logs to standard output as an event stream and never to files.
