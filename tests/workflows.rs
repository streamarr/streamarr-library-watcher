use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use tempfile::TempDir;

const SHARED_WORKFLOWS: &str = "streamarr/streamarr-workflows/.github/workflows";
const REPOSITORY: &str = "streamarr/streamarr-library-watcher";
const AUTHORIZED_REVISION: &str = "${{ needs.authorize_preview.outputs.revision }}";

/// The jobs that call a shared image or preview workflow: the caller, its job and the shared
/// workflow. Release Please runs apart from them, so its call may use another revision.
const SHARED_CALLS: [(&str, &str, &str); 5] = [
    ("ci.yml", "publish", "publish-image.yml"),
    (
        "publish-release.yml",
        "publish_release",
        "publish-image.yml",
    ),
    ("preview.yml", "authorize_preview", "authorize-preview.yml"),
    ("preview.yml", "publish_preview", "publish-preview.yml"),
    (
        "preview-cleanup.yml",
        "delete_preview_tag",
        "preview-cleanup.yml",
    ),
];

fn workflow_text(file: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".github/workflows")
        .join(file);
    fs::read_to_string(path).expect("a workflow file")
}

fn workflow(file: &str) -> Value {
    serde_saphyr::from_str(&workflow_text(file)).expect("a workflow in YAML")
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn is_full_commit(revision: &str) -> bool {
    revision.len() == 40 && revision.bytes().all(|b| b"0123456789abcdef".contains(&b))
}

fn run_git(folder: &Path, arguments: &[&str]) -> Output {
    Command::new("git")
        .current_dir(folder)
        .args(arguments)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Contributor")
        .env("GIT_AUTHOR_EMAIL", "contributor@example.com")
        .env("GIT_COMMITTER_NAME", "Contributor")
        .env("GIT_COMMITTER_EMAIL", "contributor@example.com")
        .output()
        .expect("a finished git command")
}

fn git(folder: &Path, arguments: &[&str]) -> String {
    let output = run_git(folder, arguments);
    assert!(
        output.status.success(),
        "git {arguments:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("git output in UTF-8")
        .trim()
        .to_owned()
}

/// The script of a step as the runner starts it, with the fake CLIs in front of the real ones.
fn bash(script: &str, folder: &Path) -> Command {
    assert!(
        !script.is_empty() && !script.contains("${{"),
        "the fixture cannot run {script:?}"
    );
    let path = std::env::var("PATH").expect("PATH");
    let fakes = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut command = Command::new("bash");
    command
        .args(["-e", "-c", script])
        .current_dir(folder)
        .env("PATH", format!("{}:{path}", fakes.display()))
        .env("GITHUB_REPOSITORY", REPOSITORY);
    command
}

/// Refuses a step that the job can skip, and a step whose failure the job ignores.
fn require_unconditional(step: &Value) {
    assert!(
        step["if"].is_null() && step["continue-on-error"].is_null(),
        "the job can continue without {step}"
    );
}

/// Refuses an input whose effect a fixture does not model.
fn require_known(inputs: &Value, known: &[&str]) {
    let inputs = inputs.as_object().expect("the inputs of an action");
    let unknown: Vec<_> = inputs
        .keys()
        .filter(|name| !known.contains(&name.as_str()))
        .collect();
    assert!(unknown.is_empty(), "the fixture cannot model {unknown:?}");
}

fn docker_hub_secrets() -> Value {
    json!({
        "dockerhub-username": "${{ secrets.DOCKERHUB_USERNAME }}",
        "dockerhub-token": "${{ secrets.DOCKERHUB_TOKEN }}",
    })
}

mod shared_revision {
    use super::*;

    #[test]
    fn should_call_every_shared_image_and_preview_workflow_at_one_commit_when_the_callers_run() {
        let mut revisions = BTreeSet::new();
        for (file, job, shared) in SHARED_CALLS {
            let workflow = workflow(file);
            let call = text(&workflow["jobs"][job]["uses"]);
            let revision = call
                .strip_prefix(&format!("{SHARED_WORKFLOWS}/{shared}@"))
                .unwrap_or_else(|| panic!("{job} in {file} calls {call:?}, not {shared}"));
            assert!(
                is_full_commit(revision),
                "{job} in {file} calls {revision:?}, which is not a full commit"
            );
            revisions.insert(revision.to_owned());
        }

        assert_eq!(revisions.len(), 1, "the callers disagree: {revisions:?}");
    }

    #[test]
    fn should_name_the_branch_of_each_commit_when_renovate_looks_for_a_newer_one() {
        for (file, job, shared) in SHARED_CALLS {
            let workflow = workflow_text(file);
            let calls: Vec<_> = workflow
                .lines()
                .filter(|line| line.contains(&format!("uses: {SHARED_WORKFLOWS}/{shared}@")))
                .collect();

            assert!(
                matches!(calls[..], [call] if call.ends_with(" # main")),
                "{job} in {file} needs one call that ends with # main, not {calls:?}"
            );
        }
    }
}

mod authorization {
    use super::*;

    #[test]
    fn should_send_only_candidate_commands_to_the_authorization_when_a_comment_arrives() {
        let workflow = workflow("preview.yml");
        let condition: Vec<_> = text(&workflow["jobs"]["authorize_preview"]["if"])
            .split_whitespace()
            .collect();

        assert_eq!(
            (&workflow["on"], condition.join(" ").as_str()),
            (
                &json!({"issue_comment": {"types": ["created"]}}),
                "github.event.issue.pull_request \
                 && github.event.comment.body == '/deploy-preview' \
                 && contains(fromJSON('[\"OWNER\",\"MEMBER\",\"COLLABORATOR\"]'), \
                 github.event.comment.author_association)"
            )
        );
    }

    #[test]
    fn should_give_the_shared_authorization_only_read_access_when_a_preview_is_requested() {
        let mut authorization = workflow("preview.yml")["jobs"]["authorize_preview"].clone();
        authorization["if"].take();
        authorization["uses"].take();

        assert_eq!(
            authorization,
            json!({"if": null, "permissions": {"pull-requests": "read"}, "uses": null})
        );
    }
}

mod build {
    use super::*;

    const OTHER_REVISION: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn build_job() -> Value {
        workflow("preview.yml")["jobs"]["build_preview"].clone()
    }

    /// The image inside an uploaded archive. `source` is the commit that the build copied.
    #[derive(Debug, PartialEq)]
    struct Image {
        name: String,
        platforms: String,
        revision: String,
        source: String,
    }

    /// What the build job of one run left behind.
    #[derive(Debug, Default)]
    struct Outcome {
        succeeded: bool,
        checked_out: bool,
        built: bool,
        errors: String,
        artifacts: BTreeMap<String, Image>,
    }

    /// Runs the steps of the build job. Git is real, Docker is a fake, and the fixture performs the
    /// checkout and the upload that GitHub's own actions perform.
    struct PreviewBuild {
        folder: TempDir,
        authorized: String,
        newer: String,
        authorization: Option<String>,
        checkout: Option<String>,
        run: String,
        attempt: String,
        docker: BTreeMap<&'static str, String>,
    }

    impl PreviewBuild {
        /// A pull request that received another commit after the authorization.
        fn new() -> Self {
            let folder = TempDir::new().expect("a temporary folder");
            let origin = folder.path().join("origin");
            fs::create_dir_all(folder.path().join("temp")).expect("a folder for the runner");
            fs::create_dir(&origin).expect("a folder for the repository");
            let commit = |subject| {
                git(&origin, &["commit", "--allow-empty", "-m", subject]);
                git(&origin, &["rev-parse", "HEAD"])
            };
            git(&origin, &["init", "--quiet", "--initial-branch=main"]);
            fs::copy(
                Path::new(env!("CARGO_MANIFEST_DIR")).join("Dockerfile"),
                origin.join("Dockerfile"),
            )
            .expect("the Dockerfile in the repository");
            git(&origin, &["add", "Dockerfile"]);
            commit("main");
            git(&origin, &["checkout", "--quiet", "-b", "pull-request"]);
            let authorized = commit("authorized");
            let newer = commit("newer");
            git(&origin, &["checkout", "--quiet", "main"]);
            Self {
                folder,
                authorized,
                newer,
                authorization: None,
                checkout: None,
                run: "123".to_owned(),
                attempt: "2".to_owned(),
                docker: BTreeMap::new(),
            }
        }

        fn with_authorization_output(mut self, revision: &str) -> Self {
            self.authorization = Some(revision.to_owned());
            self
        }

        fn with_checkout_of(mut self, revision: &str) -> Self {
            self.checkout = Some(revision.to_owned());
            self
        }

        fn with_run(mut self, run: &str) -> Self {
            self.run = run.to_owned();
            self
        }

        fn with_attempt(mut self, attempt: &str) -> Self {
            self.attempt = attempt.to_owned();
            self
        }

        fn with_built_platform(mut self, platform: &str) -> Self {
            self.docker.insert("BUILT_PLATFORM", platform.to_owned());
            self
        }

        fn with_built_revision(mut self, revision: &str) -> Self {
            self.docker.insert("BUILT_REVISION", revision.to_owned());
            self
        }

        fn with_lost_archive(mut self) -> Self {
            self.docker.insert("LOST_ARCHIVE", "true".to_owned());
            self
        }

        fn temp(&self) -> PathBuf {
            self.folder.path().join("temp")
        }

        fn workspace(&self) -> PathBuf {
            self.folder.path().join("workspace")
        }

        fn resolve(&self, value: &Value) -> String {
            let authorization = self.authorization.as_ref().unwrap_or(&self.authorized);
            let resolved = text(value)
                .replace(AUTHORIZED_REVISION, authorization)
                .replace("${{ github.repository }}", REPOSITORY)
                .replace("${{ github.run_id }}", &self.run)
                .replace("${{ github.run_attempt }}", &self.attempt)
                .replace("${{ runner.temp }}", &self.temp().to_string_lossy());
            assert!(!resolved.contains("${{"), "no value for {resolved:?}");
            resolved
        }

        fn run(&self) -> Outcome {
            let workflow = workflow("preview.yml");
            let job = &workflow["jobs"]["build_preview"];
            let platform = match text(&job["runs-on"]) {
                runner if !runner.starts_with("ubuntu-") => {
                    panic!("the fixture cannot model the runner {runner}")
                }
                runner if runner.ends_with("-arm") => "linux/arm64",
                _ => "linux/amd64",
            };
            let mut outcome = Outcome::default();
            for step in job["steps"].as_array().expect("the steps of the job") {
                require_unconditional(step);
                let action = text(&step["uses"]).split('@').next().unwrap_or_default();
                let passed = match action {
                    "actions/checkout" => self.check_out(&step["with"]),
                    "actions/upload-artifact" => self.upload(&step["with"], &mut outcome),
                    _ => {
                        let variables = [&workflow["env"], &job["env"], &step["env"]];
                        self.run_script(step, variables, platform, &mut outcome)
                    }
                };
                outcome.checked_out = self.workspace().join(".git").exists();
                outcome.built = self.temp().join("built-image").exists();
                if !passed {
                    return outcome;
                }
            }
            outcome.succeeded = true;
            outcome
        }

        /// Checks out the default branch when the step names no commit, as actions/checkout does.
        fn check_out(&self, inputs: &Value) -> bool {
            require_known(inputs, &["ref", "persist-credentials"]);
            let requested = self.resolve(&inputs["ref"]);
            let revision = self.checkout.as_ref().unwrap_or(&requested);
            git(
                self.folder.path(),
                &["clone", "--quiet", "origin", "workspace"],
            );
            revision.is_empty()
                || run_git(&self.workspace(), &["checkout", "--quiet", revision])
                    .status
                    .success()
        }

        fn upload(&self, inputs: &Value, outcome: &mut Outcome) -> bool {
            let settings = ["if-no-files-found", "compression-level", "retention-days"];
            require_known(inputs, &[&["name", "path"][..], &settings].concat());
            let path = PathBuf::from(self.resolve(&inputs["path"]));
            let Ok(archive) = fs::read_to_string(&path) else {
                return inputs["if-no-files-found"] != "error";
            };
            let [name, platforms, source, revision] = archive
                .splitn(4, '\n')
                .map(str::to_owned)
                .collect::<Vec<_>>()
                .try_into()
                .expect("an archive of the fake Docker CLI");
            let image = Image {
                name,
                platforms,
                revision,
                source,
            };
            let file = path.file_name().expect("a file name").to_string_lossy();
            outcome
                .artifacts
                .insert(format!("{}/{file}", text(&inputs["name"])), image);
            true
        }

        fn run_script(
            &self,
            step: &Value,
            variables: [&Value; 3],
            platform: &str,
            outcome: &mut Outcome,
        ) -> bool {
            let workspace = self.workspace();
            let folder = if workspace.exists() {
                workspace
            } else {
                self.temp()
            };
            let variables = variables
                .into_iter()
                .filter_map(Value::as_object)
                .flatten()
                .map(|(name, value)| (name, self.resolve(value)));
            let output = bash(text(&step["run"]), &folder)
                .env("GITHUB_RUN_ID", &self.run)
                .env("GITHUB_RUN_ATTEMPT", &self.attempt)
                .env("GITHUB_SHA", OTHER_REVISION)
                .env("RUNNER_TEMP", self.temp())
                .envs(variables)
                .env("NATIVE_PLATFORM", platform)
                .envs(&self.docker)
                .output()
                .expect("a finished script");
            outcome.errors += &String::from_utf8_lossy(&output.stderr);
            output.status.success()
        }
    }

    #[test]
    fn should_upload_the_authorized_commit_as_the_image_of_this_attempt_when_the_branch_moves_on() {
        let build = PreviewBuild::new();

        let outcome = build.run();

        assert_eq!(
            outcome.artifacts,
            BTreeMap::from([(
                "preview-image/preview-image.tar".to_owned(),
                Image {
                    name: "index.docker.io/streamarr/streamarr-library-watcher:build-123-2-x86_64"
                        .to_owned(),
                    platforms: "linux/amd64".to_owned(),
                    revision: build.authorized.clone(),
                    source: build.authorized.clone(),
                }
            )])
        );
    }

    #[test]
    fn should_name_the_image_after_the_run_and_the_attempt_when_a_preview_runs_again() {
        for (run, attempt) in [("123", "3"), ("456", "1")] {
            let outcome = PreviewBuild::new()
                .with_run(run)
                .with_attempt(attempt)
                .run();

            let names: Vec<_> = outcome
                .artifacts
                .values()
                .map(|image| &image.name)
                .collect();
            assert_eq!(
                names,
                [&format!(
                    "index.docker.io/{REPOSITORY}:build-{run}-{attempt}-x86_64"
                )]
            );
        }
    }

    #[test]
    fn should_check_out_nothing_when_the_authorization_names_no_full_commit() {
        let not_hexadecimal = "z".repeat(40);
        let uppercase = "A".repeat(40);
        for revision in [
            "",
            "main",
            "pull-request",
            "refs/pull/42/head",
            "abc1234",
            &not_hexadecimal,
            &uppercase,
        ] {
            let outcome = PreviewBuild::new()
                .with_authorization_output(revision)
                .run();

            assert!(
                !outcome.succeeded && !outcome.checked_out,
                "the build continued with {revision:?}: {outcome:?}"
            );
        }
    }

    #[test]
    fn should_build_nothing_when_the_checkout_holds_another_commit() {
        let build = PreviewBuild::new();
        let newer = build.newer.clone();

        let outcome = build.with_checkout_of(&newer).run();

        assert!(
            outcome.checked_out && !outcome.built && !outcome.succeeded,
            "the build ran the code of another commit: {outcome:?}"
        );
    }

    #[test]
    fn should_upload_nothing_when_the_image_has_another_platform_or_revision() {
        for build in [
            PreviewBuild::new().with_built_platform("linux/arm64"),
            PreviewBuild::new().with_built_platform("windows/amd64"),
            PreviewBuild::new().with_built_revision(""),
            PreviewBuild::new().with_built_revision(OTHER_REVISION),
        ] {
            let outcome = build.run();

            assert!(
                outcome.built && !outcome.succeeded && outcome.artifacts.is_empty(),
                "the build accepted {:?}: {outcome:?}",
                build.docker
            );
        }
    }

    #[test]
    fn should_upload_nothing_when_text_follows_the_commit_in_the_revision_label() {
        for text in ["\n", "\nother", " "] {
            let build = PreviewBuild::new();
            let label = format!("{}{text}", build.authorized);

            let outcome = build.with_built_revision(&label).run();

            assert!(
                outcome.built && !outcome.succeeded && outcome.artifacts.is_empty(),
                "the build accepted the label {label:?}: {outcome:?}"
            );
        }
    }

    #[test]
    fn should_fail_when_the_archive_is_missing() {
        let outcome = PreviewBuild::new().with_lost_archive().run();

        assert!(
            outcome.built && !outcome.succeeded,
            "the build passed without an archive: {outcome:?}"
        );
    }

    #[test]
    fn should_have_only_read_access_when_pull_request_code_runs() {
        let workflow = workflow("preview.yml");

        assert_eq!(
            [
                &workflow["permissions"],
                &workflow["jobs"]["build_preview"]["permissions"]
            ],
            [&json!({}), &json!({"contents": "read"})]
        );
    }

    #[test]
    fn should_hold_no_credential_when_pull_request_code_runs() {
        let workflow = workflow("preview.yml");
        let job = &workflow["jobs"]["build_preview"];
        let readable = json!([workflow["env"], job]).to_string();
        let mut credentials: Vec<_> = ["secrets", "github.token", "environment"]
            .into_iter()
            .filter(|credential| readable.contains(credential))
            .collect();
        // actions/checkout leaves the token of the job in the workspace unless the step forbids it.
        let steps = job["steps"].as_array().expect("the steps of the job");
        if steps.iter().any(|step| {
            text(&step["uses"]).starts_with("actions/checkout@")
                && step["with"]["persist-credentials"] != false
        }) {
            credentials.push("the token of the checkout");
        }

        assert!(
            credentials.is_empty(),
            "pull request code can read {credentials:?}"
        );
    }

    #[test]
    fn should_run_only_the_checkout_and_the_upload_at_full_commits_when_pull_request_code_runs() {
        let job = build_job();
        let actions: Vec<_> = job["steps"]
            .as_array()
            .expect("the steps of the job")
            .iter()
            .filter_map(|step| step["uses"].as_str())
            .map(|action| action.split_once('@').unwrap_or((action, "")))
            .map(|(action, revision)| (action, is_full_commit(revision)))
            .collect();

        assert_eq!(
            actions,
            [
                ("actions/checkout", true),
                ("actions/upload-artifact", true)
            ]
        );
    }

    #[test]
    fn should_use_no_cache_when_pull_request_code_runs() {
        let job = build_job().to_string();

        assert!(!job.contains("cache"), "the build uses a cache: {job}");
    }

    #[test]
    fn should_wait_for_the_authorization_when_a_command_arrives() {
        let job = build_job();

        assert_eq!(
            [&job["needs"], &job["if"], &job["continue-on-error"]],
            [&json!("authorize_preview"), &Value::Null, &Value::Null]
        );
    }

    #[test]
    fn should_stop_after_thirty_minutes_when_the_build_hangs() {
        assert_eq!(build_job()["timeout-minutes"], 30);
    }
}

mod publication {
    use super::*;

    #[test]
    fn should_give_the_shared_publisher_pull_request_write_access_when_the_build_succeeds() {
        let mut publication = workflow("preview.yml")["jobs"]["publish_preview"].clone();
        publication["uses"].take();

        assert_eq!(
            publication,
            json!({
                "needs": "build_preview",
                "permissions": {"pull-requests": "write"},
                "uses": null,
                "secrets": docker_hub_secrets(),
            })
        );
    }

    #[test]
    fn should_leave_the_queue_to_the_shared_workflows_when_a_pull_request_closes_during_a_preview()
    {
        for file in ["preview.yml", "preview-cleanup.yml"] {
            assert!(
                !workflow(file).to_string().contains("\"concurrency\""),
                "{file} adds a second queue"
            );
        }
    }
}

mod cleanup {
    use super::*;

    #[test]
    fn should_delete_the_preview_without_github_access_when_a_pull_request_of_this_repository_closes()
     {
        let mut cleanup = workflow("preview-cleanup.yml");
        cleanup["name"].take();
        cleanup["jobs"]["delete_preview_tag"]["uses"].take();

        assert_eq!(
            cleanup,
            json!({
                "name": null,
                "on": {"pull_request": {"types": ["closed"]}},
                "permissions": {},
                "jobs": {"delete_preview_tag": {
                    "if": "github.event.pull_request.head.repo.full_name == github.repository",
                    "uses": null,
                    "secrets": docker_hub_secrets(),
                }},
            })
        );
    }
}

mod release {
    use super::*;

    const TAG: &str = "v1.2.3";
    const TOKEN: &str = "fixture-token";

    #[derive(Clone, Copy, Debug)]
    enum Trigger {
        /// GitHub published the release.
        Published,
        /// A person retries the tag after main moved on.
        Retry,
    }

    const TRIGGERS: [Trigger; 2] = [Trigger::Published, Trigger::Retry];

    /// A repository with the release commit and a later commit on main.
    struct Repository {
        folder: TempDir,
        released: String,
        later: String,
    }

    impl Repository {
        fn new(cargo_version: &str) -> Self {
            let folder = TempDir::new().expect("a temporary folder");
            let origin = folder.path().join("origin");
            let scripts = Path::new(".github/scripts");
            fs::create_dir_all(origin.join(scripts)).expect("a folder for the scripts");
            fs::create_dir(origin.join("src")).expect("a folder for the sources");
            for script in ["validate-release.sh", "cargo-version.sh"] {
                let script = scripts.join(script);
                fs::copy(
                    Path::new(env!("CARGO_MANIFEST_DIR")).join(&script),
                    origin.join(&script),
                )
                .expect("a script of this repository");
            }
            fs::write(origin.join("src/lib.rs"), "").expect("an empty library");
            let manifest = format!(
                "[package]\nname = \"streamarr-library-watcher\"\nversion = \"{cargo_version}\"\n"
            );
            fs::write(origin.join("Cargo.toml"), manifest).expect("a manifest");
            git(&origin, &["init", "--quiet", "--initial-branch=main"]);
            git(&origin, &["add", "."]);
            git(&origin, &["commit", "-m", "release"]);
            git(&origin, &["tag", TAG]);
            let released = git(&origin, &["rev-parse", "HEAD"]);
            git(&origin, &["commit", "--allow-empty", "-m", "later"]);
            let later = git(&origin, &["rev-parse", "HEAD"]);
            Self {
                folder,
                released,
                later,
            }
        }

        fn workspace(&self) -> PathBuf {
            self.folder.path().join("workspace")
        }
    }

    /// What the validation job left behind. The images build only after the job succeeds.
    #[derive(Debug)]
    struct Outcome {
        released: String,
        succeeded: bool,
        outputs: String,
        errors: String,
    }

    /// Runs the steps of the validation job in a repository with the tag v1.2.3, which holds the
    /// current scripts. Git, Cargo and jq are real, and GitHub is a fake. The tests already run with
    /// the pinned toolchain, so the fixture skips the installation of the toolchain.
    struct Validation {
        trigger: Trigger,
        cargo_version: String,
        github_release: Option<Value>,
    }

    impl Validation {
        fn of(trigger: Trigger) -> Self {
            Self {
                trigger,
                cargo_version: "1.2.3".to_owned(),
                github_release: Some(stable_release()),
            }
        }

        fn with_cargo_version(mut self, version: &str) -> Self {
            self.cargo_version = version.to_owned();
            self
        }

        fn with_github_release(mut self, release: Option<Value>) -> Self {
            self.github_release = release;
            self
        }

        fn run(&self) -> Outcome {
            let repository = Repository::new(&self.cargo_version);
            let workflow = workflow("publish-release.yml");
            let job = &workflow["jobs"]["validate_release"];
            let outputs = repository.folder.path().join("outputs");
            let mut outcome = Outcome {
                released: repository.released.clone(),
                succeeded: true,
                outputs: String::new(),
                errors: String::new(),
            };
            for step in job["steps"].as_array().expect("the steps of the job") {
                require_unconditional(step);
                if text(&step["uses"]).starts_with("actions/checkout@") {
                    self.check_out(&step["with"], &repository);
                    continue;
                }
                if step["run"] == "rustup toolchain install" {
                    continue;
                }
                let variables = [&workflow["env"], &job["env"], &step["env"]]
                    .into_iter()
                    .filter_map(Value::as_object)
                    .flatten()
                    .map(|(name, value)| (name, self.resolve(value, &repository)));
                let release = self.github_release.as_ref().map(Value::to_string);
                let output = bash(text(&step["run"]), &repository.workspace())
                    .env_remove("GH_TOKEN")
                    .env_remove("GITHUB_TOKEN")
                    .env("GITHUB_OUTPUT", &outputs)
                    .env("RELEASE", release.unwrap_or_default())
                    .envs(variables)
                    .output()
                    .expect("a finished script");
                outcome.errors += &String::from_utf8_lossy(&output.stderr);
                outcome.succeeded = output.status.success();
                if !outcome.succeeded {
                    break;
                }
            }
            outcome.outputs = fs::read_to_string(outputs).unwrap_or_default();
            outcome
        }

        fn resolve(&self, value: &Value, repository: &Repository) -> String {
            let (sha, reference) = match self.trigger {
                Trigger::Published => (&repository.released, repository.released.clone()),
                Trigger::Retry => (&repository.later, format!("refs/tags/{TAG}")),
            };
            let resolved = text(value)
                .replace(
                    "${{ inputs.tag != '' && format('refs/tags/{0}', inputs.tag) || github.sha }}",
                    &reference,
                )
                .replace("${{ inputs.tag || github.event.release.tag_name }}", TAG)
                .replace("${{ github.sha }}", sha)
                .replace("${{ github.token }}", TOKEN);
            assert!(!resolved.contains("${{"), "no value for {resolved:?}");
            resolved
        }

        /// Fetches every branch and tag for the depth 0 and otherwise only the requested commit, as
        /// actions/checkout does.
        fn check_out(&self, inputs: &Value, repository: &Repository) {
            require_known(inputs, &["ref", "fetch-depth", "persist-credentials"]);
            let reference = self.resolve(&inputs["ref"], repository);
            let folder = repository.folder.path();
            let workspace = repository.workspace();
            git(folder, &["init", "--quiet", "workspace"]);
            git(&workspace, &["remote", "add", "origin", "../origin"]);
            match inputs["fetch-depth"].as_u64().unwrap_or(1) {
                0 => {
                    git(&workspace, &["fetch", "--quiet", "--tags", "origin"]);
                    git(&workspace, &["checkout", "--quiet", &reference]);
                }
                depth => {
                    let depth = format!("--depth={depth}");
                    git(
                        &workspace,
                        &["fetch", "--quiet", &depth, "origin", &reference],
                    );
                    git(&workspace, &["checkout", "--quiet", "FETCH_HEAD"]);
                }
            }
        }
    }

    fn stable_release() -> Value {
        json!({"tag_name": TAG, "draft": false, "prerelease": false})
    }

    fn release_with(field: &str, value: Value) -> Option<Value> {
        let mut release = stable_release();
        release[field] = value;
        Some(release)
    }

    #[track_caller]
    fn assert_rejected(outcome: &Outcome, reason: &str) {
        assert!(
            !outcome.succeeded && outcome.outputs.is_empty() && outcome.errors.contains(reason),
            "the validation did not fail without outputs because of {reason:?}: {outcome:?}"
        );
    }

    #[test]
    fn should_succeed_with_the_version_and_the_commit_of_the_tag_when_the_release_is_stable() {
        for trigger in TRIGGERS {
            let outcome = Validation::of(trigger).run();

            let outputs = format!("version=1.2.3\nrevision={}\n", outcome.released);
            assert_eq!(
                (outcome.succeeded, &outcome.outputs),
                (true, &outputs),
                "{trigger:?}: {}",
                outcome.errors
            );
        }
    }

    #[test]
    fn should_fail_without_outputs_when_github_has_no_stable_release_for_the_tag() {
        for release in [
            release_with("prerelease", json!(true)),
            release_with("prerelease", Value::Null),
            release_with("draft", json!(true)),
            release_with("draft", Value::Null),
            release_with("tag_name", json!("v1.2.4")),
            Some(json!({"tag_name": TAG, "draft": false})),
            None,
        ] {
            for trigger in TRIGGERS {
                let outcome = Validation::of(trigger)
                    .with_github_release(release.clone())
                    .run();

                assert_rejected(&outcome, "Publish the stable GitHub release");
            }
        }
    }

    #[test]
    fn should_fail_without_outputs_when_the_cargo_version_differs_from_the_tag() {
        for trigger in TRIGGERS {
            let outcome = Validation::of(trigger).with_cargo_version("1.2.4").run();

            assert_rejected(&outcome, "Release tag and Cargo version must agree");
        }
    }

    #[test]
    fn should_build_and_publish_no_image_when_the_validation_fails() {
        let workflow = workflow("publish-release.yml");
        let jobs = [
            "validate_release",
            "build_release_images",
            "publish_release",
        ]
        .map(|job| &workflow["jobs"][job]);
        let ignored: Vec<_> = jobs
            .iter()
            .filter(|job| !job["if"].is_null() || !job["continue-on-error"].is_null())
            .collect();

        assert_eq!(
            jobs.map(|job| &job["needs"]),
            [
                &Value::Null,
                &json!("validate_release"),
                &json!(["validate_release", "build_release_images"])
            ]
        );
        assert!(ignored.is_empty(), "a job ignores a failure: {ignored:?}");
    }
}
