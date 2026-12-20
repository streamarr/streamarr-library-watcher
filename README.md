<p align="center">

<br />

<img src="./docs/assets/streamarr-logo.svg" width="425" alt="Streamarr logo">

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

If you have write access, comment `/deploy-preview` on an open pull request to build the latest commit. The branch must belong to this repository. Closing the pull request removes the tag.

## Contributing

Install Rust with rustup and start Docker for the NATS integration tests. The repository pins the Rust toolchain in [rust-toolchain.toml](rust-toolchain.toml).

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

CI runs the tests on Linux, where the library watcher uses inotify. See [AGENTS.md](AGENTS.md) for instructions on running the Linux tests and testing the container image.
