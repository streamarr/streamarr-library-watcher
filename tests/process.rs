use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::time::timeout;

const HANG_GUARD: Duration = Duration::from_secs(15);

fn library_watcher() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_streamarr-library-watcher"));
    command
        .env_remove("NATS_URL")
        .env_remove("LIBRARY_WATCHER_STABILIZATION_PERIOD")
        .stdout(Stdio::piped())
        .kill_on_drop(true);
    command
}

async fn send_sigterm(child: &Child) {
    let id = child.id().expect("a running library watcher");
    let sent = Command::new("kill")
        .args(["-TERM", &id.to_string()])
        .status()
        .await
        .expect("a finished kill command");
    assert!(sent.success(), "kill could not send SIGTERM");
}

mod startup {
    use super::*;

    #[tokio::test]
    async fn should_refuse_to_start_with_a_message_that_names_the_variable_when_nats_url_is_unset()
    {
        let output = timeout(HANG_GUARD, library_watcher().output())
            .await
            .expect("an exit within the hang guard")
            .expect("a finished library watcher");

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            !output.status.success() && stdout.contains("NATS_URL"),
            "the library watcher exited with {} and wrote {stdout:?}",
            output.status
        );
    }
}

mod shutdown {
    use super::*;

    #[tokio::test]
    async fn should_exit_successfully_when_the_container_runtime_sends_sigterm() {
        // Nothing listens on the port, so the library watcher keeps trying to reach NATS.
        let mut child = library_watcher()
            .env("NATS_URL", "nats://127.0.0.1:1")
            .spawn()
            .expect("a running library watcher");
        let stdout = child.stdout.take().expect("a piped standard output");
        let mut lines = BufReader::new(stdout).lines();
        timeout(HANG_GUARD, async {
            while let Some(line) = lines.next_line().await.expect("a line of output") {
                if line.contains("The library watcher started") {
                    return;
                }
            }
            panic!("the library watcher exited before it started");
        })
        .await
        .expect("a startup message within the hang guard");

        send_sigterm(&child).await;
        let status = timeout(HANG_GUARD, child.wait())
            .await
            .expect("an exit within the hang guard")
            .expect("an exit status");

        assert!(status.success(), "the library watcher exited with {status}");
    }
}
