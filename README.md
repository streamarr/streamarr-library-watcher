# streamarr-library-watcher
Watches Streamarr library folders and reports file changes to the server over NATS

## Settings

The library watcher reads its settings from environment variables at startup. It refuses to start when a variable holds a value that it cannot use, and the message names the variable.

| Variable | Default | Meaning |
| --- | --- | --- |
| `NATS_URL` | none | The NATS server that the server instances use, such as `nats://nats:4222`. |
| `LIBRARY_WATCHER_STABILIZATION_PERIOD` | `30` | The seconds that a path must go without a change before the library watcher reports the path. |

The library watcher needs the library folders mounted read-only at the paths that the server uses.
