#!/usr/bin/env bash
# Pushes the image that passed the image test as the native image of one architecture. Writes the
# receipt from which the shared publish-image workflow builds the multi-architecture image.
set -euo pipefail

image=${1:?Supply the image that passed the image test}
architecture=${2:?Supply the native image architecture}
revision=${3:?Supply the full source revision of the image}
repository=streamarr/streamarr-library-watcher

case "$architecture" in
  amd64|arm64) ;;
  *) echo 'Unsupported image architecture.' >&2; exit 1 ;;
esac
if [[ ! $revision =~ ^[a-f0-9]{40}$ ]]; then
  echo 'Image publication requires a full source revision.' >&2
  exit 1
fi
labeled=$(docker image inspect --format '{{ index .Config.Labels "org.opencontainers.image.revision" }}' "$image")
if [[ $labeled != "$revision" ]]; then
  echo 'The tested image comes from another source revision.' >&2
  exit 1
fi

tag="$repository:sha-$revision-$architecture"
docker tag "$image" "$tag"
docker push "$tag"
digest=$(docker buildx imagetools inspect "$tag" --format '{{ json .Manifest }}' | jq -er .digest)
jq -n --arg source "$revision" --arg architecture "$architecture" --arg image "$repository@$digest" \
  '{sourceRevision: $source, architecture: $architecture, image: $image}' > "$architecture-image.json"
printf '%s\n' "$repository@$digest"
