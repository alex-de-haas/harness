#!/usr/bin/env bash
set -euo pipefail

repo=ghcr.io/alex-de-haas/harness
version=$(jq -er .version apps/harness/manifest.json)
image="$repo:$version"
sources=()
for arch in amd64 arm64; do
  docker load -i "$RUNNER_TEMP/images/harness-$arch.tar.gz"
  test "$(docker image inspect harness:ci --format '{{.Os}}/{{.Architecture}}')" = "linux/$arch"
  test "$(docker image inspect harness:ci --format '{{index .Config.Labels "org.opencontainers.image.revision"}}')" = "$GITHUB_SHA"
  source="$repo:sha-$GITHUB_SHA-$arch"
  docker tag harness:ci "$source"
  docker push "$source"
  sources+=("$source")
done

# Fail closed on registry errors. A re-run may verify an existing release,
# but must never assign a published version to a different revision.
inspect() {
  docker buildx imagetools inspect --raw "$image" > "$RUNNER_TEMP/index.json"
}
if ! inspect 2>"$RUNNER_TEMP/inspect-error"; then
  if ! grep -Eiq 'manifest unknown|not found|MANIFEST_UNKNOWN' "$RUNNER_TEMP/inspect-error"; then
    cat "$RUNNER_TEMP/inspect-error" >&2
    exit 1
  fi
  docker buildx imagetools create --tag "$image" \
    --annotation "index:org.opencontainers.image.revision=$GITHUB_SHA" \
    --annotation "index:org.opencontainers.image.source=$GITHUB_SERVER_URL/$GITHUB_REPOSITORY" \
    "${sources[@]}"
  inspect
fi
jq -e --arg revision "$GITHUB_SHA" '
  .annotations["org.opencontainers.image.revision"] == $revision and
  ([.manifests[].platform | .os + "/" + .architecture] | sort) == ["linux/amd64", "linux/arm64"]
' "$RUNNER_TEMP/index.json"
echo "Published $image at $(sha256sum "$RUNNER_TEMP/index.json" | cut -d" " -f1)" >> "$GITHUB_STEP_SUMMARY"
