# streamarr-library-watcher
Watches Streamarr library folders and reports file changes to the server over NATS

## Settings

The library watcher reads its settings from environment variables at startup. It refuses to start when a variable holds a value that it cannot use, and the message names the variable.

| Variable | Default | Meaning |
| --- | --- | --- |
| `NATS_URL` | none | The NATS server that the server instances use, such as `nats://nats:4222`. |
| `LIBRARY_WATCHER_STABILIZATION_PERIOD` | `30` | The seconds that a path must go without a change before the library watcher reports the path. |

The library watcher needs the library folders mounted read-only at the paths that the server uses.

## Container image

Each push to `main` publishes the image `streamarr/streamarr-library-watcher:sha-<revision>` on Docker Hub. Each published release publishes `streamarr/streamarr-library-watcher:<version>`, and moves `latest` when the release is the newest. Each image holds `linux/amd64` and `linux/arm64`.

A `/deploy-preview` comment from someone with write access publishes the head of an open pull request from a branch of this repository as `streamarr/streamarr-library-watcher:pr-<number>`, for `linux/amd64` only. Closing the pull request deletes that tag.

The image runs as user and group `65532`, never as root. That user needs to read every library folder. Mount the media library read-only at the path that the server uses, so the reported paths match the server's paths. The server's Compose file mounts the media library at `/media`.

The container must join the Docker network where NATS runs, so `nats` resolves to the NATS service:

```sh
docker run --name streamarr-library-watcher \
  --network "$COMPOSE_NETWORK" \
  -e NATS_URL=nats://nats:4222 \
  -v /path/to/media:/media:ro \
  streamarr/streamarr-library-watcher:latest
```

Set `COMPOSE_NETWORK` to the network of the Compose project that runs NATS. Compose names that network `<project>_default`. The project name defaults to the name of the folder that holds `docker-compose.yml`. `docker network ls` lists the networks.

SIGTERM stops the library watcher and its retries. The library watcher keeps pending changes only in memory, so it drops each change that JetStream has not acknowledged. A scan picks up those changes.
