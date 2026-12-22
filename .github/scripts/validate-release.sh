#!/usr/bin/env bash
# Makes the checks of the shared validate-release action, which reads a Maven version, against the
# version in Cargo.toml.
set -euo pipefail

revision="$(git rev-parse HEAD)"
tagged_revision="$(git rev-parse --verify "refs/tags/${RELEASE_TAG}^{commit}")"
if [[ "${revision}" != "${tagged_revision}" ]]; then
  echo "::error::Release tag does not match the checked-out revision" >&2
  exit 1
fi
if ! git merge-base --is-ancestor "${revision}" origin/main; then
  echo "::error::Release revision is not an ancestor of main" >&2
  exit 1
fi
if [[ ! "${RELEASE_TAG}" =~ ^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]]; then
  echo "::error::Release tag must be stable SemVer (vX.Y.Z)" >&2
  exit 1
fi
cargo_version="$(.github/scripts/cargo-version.sh)"
if [[ "${RELEASE_TAG}" != "v${cargo_version}" ]]; then
  echo "::error::Release tag and Cargo version must agree" >&2
  exit 1
fi
if ! gh api "repos/${GITHUB_REPOSITORY}/releases/tags/${RELEASE_TAG}" |
    jq -e --arg tag "${RELEASE_TAG}" '.tag_name == $tag and .draft == false and .prerelease == false' >/dev/null; then
  echo "::error::Publish the stable GitHub release before publishing images" >&2
  exit 1
fi
echo "version=${cargo_version}" >> "${GITHUB_OUTPUT}"
echo "revision=${revision}" >> "${GITHUB_OUTPUT}"
