#!/usr/bin/env bash
# Prints the version in Cargo.toml, which release-please updates with each release.
set -euo pipefail

cargo metadata --no-deps --format-version 1 \
  | jq -er '.packages[] | select(.name == "streamarr-library-watcher") | .version'
