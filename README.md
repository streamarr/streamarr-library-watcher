<p align="center">

<br />

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./docs/assets/streamarr-lockup-on-dark.svg">
  <img src="./docs/assets/streamarr-lockup-on-light.svg" width="425" alt="Streamarr logo">
</picture>

<br />
<br />
<br />

<a href="LICENSE">
<img alt="GPL 3.0 License" src="https://img.shields.io/badge/license-GPL--3.0-orange.svg"/>
</a>

<a href="https://github.com/streamarr/streamarr-server/commit/0d33b22cf3dbb7efef179d48c1d9163698a5062e">
<img alt="Streamarr since 2022" src="https://img.shields.io/badge/since-2022-blue"/>
</a>

<a href="https://sonarcloud.io/summary/new_code?id=streamarr_streamarr-library-watcher">
<img alt="Code Coverage" src="https://sonarcloud.io/api/project_badges/measure?project=streamarr_streamarr-library-watcher&metric=coverage"/>
</a>

<a href="https://sonarcloud.io/summary/new_code?id=streamarr_streamarr-library-watcher">
<img alt="Security Rating" src="https://sonarcloud.io/api/project_badges/measure?project=streamarr_streamarr-library-watcher&metric=security_rating"/>
</a>

</p>

# Streamarr Library Watcher

Streamarr Library Watcher tells [Streamarr](https://github.com/streamarr/streamarr-server) when you add, change, or delete files in your library folders. The server decides which changes should update your library.

## Getting Started

Run one library watcher per Streamarr deployment. The library watcher needs access to the same NATS server and media files as the Streamarr server.

The example below assumes a Docker Compose service named `nats` with JetStream enabled. Before you start the container, adjust the network and media paths.

- Replace `streamarr_default` with the network that NATS uses. Run `docker network ls` to find the network, usually `<project>_default`.
- Replace `/srv/media` with your media folder on the host. Mount the folder read-only at the same path the server uses inside its container, such as `/media`.

```sh
docker run --name streamarr-library-watcher \
  --network streamarr_default \
  -e NATS_URL=nats://nats:4222 \
  -v /srv/media:/media:ro \
  streamarr/streamarr-library-watcher:latest
```

The library watcher runs as user and group `65532` and needs read access to every library folder.

## Settings

The library watcher reads environment variables at startup. If a setting is invalid, the library watcher exits and names the variable in the error message.

| Variable | Default | Description |
| --- | --- | --- |
| `NATS_URL` | Required | URL of the NATS server that Streamarr uses, such as `nats://nats:4222`. |
| `LIBRARY_WATCHER_STABILIZATION_PERIOD` | `30` | How long a path must stay unchanged before the library watcher reports the change, in whole seconds from 1 to 2147483647. |

## Architecture

The library watcher runs as a separate Rust service. The server sends the list of library folders over NATS. The library watcher reports changed and deleted paths through NATS JetStream.

For example, when you copy a folder into your library, the library watcher reports each file inside the folder. When you delete the folder, the library watcher reports the folder path once. The server treats every file under that path as deleted.

On `SIGTERM`, the library watcher stops watching folders and retrying reports. Pending changes live only in memory. The library watcher drops any changes that JetStream has yet to acknowledge. The next library scan picks up those changes.

[ADR 0121](https://github.com/streamarr/streamarr-adr/blob/main/adr/0121-a-separate-rust-library-watcher-reports-changed-and-deleted-paths-and-the-server-decides-which-changes-matter.adoc) explains how the library watcher and server divide the work.

## Container Images

[Docker Hub](https://hub.docker.com/r/streamarr/streamarr-library-watcher) hosts the `streamarr/streamarr-library-watcher` image.

| Tag | When the tag updates | Platforms |
| --- | --- | --- |
| `latest` | The project publishes its newest release. | Linux amd64 and arm64 |
| `<version>` | The project publishes that release. | Linux amd64 and arm64 |
| `sha-<revision>` | A push lands on `main`. | Linux amd64 and arm64 |
| `pr-<number>` | A contributor requests a preview. | Linux amd64 |

### Pull Request Previews

To publish a preview image, comment `/deploy-preview` in lowercase, with no other text, on an open pull request. You need write access, and the branch must belong to this repository. Pull requests from forks have no previews.

The [Preview Image workflow](.github/workflows/preview.yml) builds the newest commit of the pull request and pushes `pr-<number>`. The workflow then comments with the commit and the `docker pull` command. A build that takes longer than 30 minutes fails.

- Preview only code that you trust, because the build runs the code of the pull request.
- Post a new comment for each preview. An edited comment starts nothing.
- If the branch gets a new commit during the build, the workflow publishes nothing. Comment again to preview the new commit.
- To retry a failed preview, select **Re-run all jobs**. The publisher accepts only an image from the same run attempt.

When the pull request closes, [Preview Image Cleanup](.github/workflows/preview-cleanup.yml) signs in to Docker Hub and looks up `pr-<number>`. If Docker Hub answers that the tag does not exist (HTTP 404), the cleanup succeeds. If the tag exists, the cleanup deletes the tag. When Docker Hub refuses a request, the cleanup fails and the tag stays on Docker Hub:

- **The sign-in fails**: check the Docker Hub user name and token.
- **The lookup fails**: check that the token can read the repository.
- **The deletion fails with HTTP 403**: check that the token can delete tags. The cleanup of another Streamarr repository has received this answer.

The token must belong to a Docker Hub user. Docker Hub refuses the token of an organization with HTTP 403, whatever its permissions, because the cleanup uses an [older address](https://docs.docker.com/reference/api/hub/latest/) of the Docker Hub API. After you correct the token, re-run the cleanup.

If the connection breaks during the deletion, the cleanup fails and the tag may already be gone. Re-run the cleanup to find out.

## Contributing

Install Rust with rustup and install `jq`, which the tests of the release validation use. Start Docker for the NATS integration tests. The repository pins the Rust toolchain in [rust-toolchain.toml](rust-toolchain.toml).

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

CI runs the tests on Linux, where the library watcher uses inotify. See [AGENTS.md](AGENTS.md) for instructions on running the Linux tests and testing the container image.
