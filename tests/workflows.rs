use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};
use tempfile::TempDir;

const SHARED_WORKFLOWS: &str = "streamarr/streamarr-workflows/.github/workflows";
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
                revision.len() == 40 && revision.bytes().all(|b| b"0123456789abcdef".contains(&b)),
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
    fn should_ask_the_shared_workflow_for_the_commit_when_a_trusted_commenter_posts_the_command() {
        let workflow = workflow("preview.yml");
        let mut authorization = workflow["jobs"]["authorize_preview"].clone();
        let condition = text(&authorization["if"])
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        authorization["if"] = condition.into();
        authorization["uses"].take();

        assert_eq!(
            (&workflow["on"], authorization),
            (
                &json!({"issue_comment": {"types": ["created"]}}),
                json!({
                    "if": "github.event.issue.pull_request \
                        && github.event.comment.body == '/deploy-preview' \
                        && contains(fromJSON('[\"OWNER\",\"MEMBER\",\"COLLABORATOR\"]'), \
                        github.event.comment.author_association)",
                    "permissions": {"pull-requests": "read"},
                    "uses": null,
                })
            )
        );
    }
}

mod build {
    use super::*;

    const REPOSITORY: &str = "streamarr/streamarr-library-watcher";
    const RUN_ID: &str = "123";
    const RUN_ATTEMPT: &str = "2";
    const OTHER_REVISION: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn build_job() -> Value {
        workflow("preview.yml")["jobs"]["build_preview"].clone()
    }

    fn git(folder: &Path, arguments: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(folder)
            .args(arguments)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Contributor")
            .env("GIT_AUTHOR_EMAIL", "contributor@example.com")
            .env("GIT_COMMITTER_NAME", "Contributor")
            .env("GIT_COMMITTER_EMAIL", "contributor@example.com")
            .output()
            .expect("a finished git command");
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
        built: BTreeMap<&'static str, String>,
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
                built: BTreeMap::new(),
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

        fn with_built_platform(mut self, platform: &str) -> Self {
            self.built.insert("BUILT_PLATFORM", platform.to_owned());
            self
        }

        fn with_built_revision(mut self, revision: &str) -> Self {
            self.built.insert("BUILT_REVISION", revision.to_owned());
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
                .replace("${{ github.run_id }}", RUN_ID)
                .replace("${{ github.run_attempt }}", RUN_ATTEMPT)
                .replace("${{ runner.temp }}", &self.temp().to_string_lossy());
            assert!(!resolved.contains("${{"), "no value for {resolved:?}");
            resolved
        }

        fn run(&self) -> Outcome {
            let workflow = workflow("preview.yml");
            let job = &workflow["jobs"]["build_preview"];
            let mut outcome = Outcome::default();
            for step in job["steps"].as_array().expect("the steps of the job") {
                assert!(
                    step["if"].is_null() && step["continue-on-error"].is_null(),
                    "the job can continue without {step}"
                );
                let action = text(&step["uses"]).split('@').next().unwrap_or_default();
                let passed = match action {
                    "actions/checkout" => self.check_out(&step["with"]),
                    "actions/upload-artifact" => self.upload(&step["with"], &mut outcome),
                    _ => {
                        let variables = [&workflow["env"], &job["env"], &step["env"]];
                        self.run_script(step, variables, &mut outcome)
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
            let requested = self.resolve(&inputs["ref"]);
            let revision = self.checkout.as_ref().unwrap_or(&requested);
            git(
                self.folder.path(),
                &["clone", "--quiet", "origin", "workspace"],
            );
            if !revision.is_empty() {
                git(&self.workspace(), &["checkout", "--quiet", revision]);
            }
            true
        }

        fn upload(&self, inputs: &Value, outcome: &mut Outcome) -> bool {
            let path = PathBuf::from(self.resolve(&inputs["path"]));
            let Ok(archive) = fs::read_to_string(&path) else {
                return false;
            };
            let mut lines = archive.lines().map(str::to_owned);
            let mut line = || lines.next().unwrap_or_default();
            let image = Image {
                name: line(),
                platforms: line(),
                revision: line(),
                source: line(),
            };
            let file = path.file_name().expect("a file name").to_string_lossy();
            outcome
                .artifacts
                .insert(format!("{}/{file}", text(&inputs["name"])), image);
            true
        }

        fn run_script(&self, step: &Value, variables: [&Value; 3], outcome: &mut Outcome) -> bool {
            let script = text(&step["run"]);
            assert!(
                !script.is_empty() && !script.contains("${{"),
                "the fixture cannot run {step}"
            );
            let workspace = self.workspace();
            let folder = if workspace.exists() {
                workspace
            } else {
                self.temp()
            };
            let path = std::env::var("PATH").expect("PATH");
            let fakes = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
            let variables = variables
                .into_iter()
                .filter_map(Value::as_object)
                .flatten()
                .map(|(name, value)| (name, self.resolve(value)));
            let output = Command::new("bash")
                .args(["-e", "-c", script])
                .current_dir(folder)
                .env("PATH", format!("{}:{path}", fakes.display()))
                .env("GITHUB_REPOSITORY", REPOSITORY)
                .env("GITHUB_RUN_ID", RUN_ID)
                .env("GITHUB_RUN_ATTEMPT", RUN_ATTEMPT)
                .env("GITHUB_SHA", OTHER_REVISION)
                .env("RUNNER_TEMP", self.temp())
                .envs(variables)
                .envs(&self.built)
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
    fn should_check_out_nothing_when_the_authorization_names_no_full_commit() {
        for revision in ["", "main", "pull-request", "refs/pull/42/head", "abc1234"] {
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
            outcome.checked_out && !outcome.built,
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
                build.built
            );
        }
    }

    #[test]
    fn should_hold_no_credential_and_only_read_access_when_pull_request_code_runs() {
        let workflow = workflow("preview.yml");
        let job = &workflow["jobs"]["build_preview"];
        let checkouts: Vec<_> = job["steps"]
            .as_array()
            .expect("the steps of the job")
            .iter()
            .filter(|step| text(&step["uses"]).starts_with("actions/checkout@"))
            .map(|step| &step["with"]["persist-credentials"])
            .collect();

        assert_eq!(
            (&workflow["permissions"], &job["permissions"], checkouts),
            (
                &json!({}),
                &json!({"contents": "read"}),
                vec![&json!(false)]
            )
        );
        let readable = json!([workflow["env"], job]).to_string();
        for credential in ["secrets", "github.token", "environment"] {
            assert!(
                !readable.contains(credential),
                "pull request code can read {credential}"
            );
        }
    }

    #[test]
    fn should_run_only_pinned_github_actions_without_a_cache_when_pull_request_code_runs() {
        let job = build_job();
        let actions: Vec<_> = job["steps"]
            .as_array()
            .expect("the steps of the job")
            .iter()
            .filter_map(|step| step["uses"].as_str())
            .map(|action| action.split_once('@').expect("a pinned action"))
            .map(|(action, revision)| (action, revision.len()))
            .collect();

        assert_eq!(
            actions,
            [("actions/checkout", 40), ("actions/upload-artifact", 40)]
        );
        assert!(!job.to_string().contains("cache"), "the build uses a cache");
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
