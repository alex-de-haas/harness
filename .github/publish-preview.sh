#!/usr/bin/env bash
set -euo pipefail

repo=ghcr.io/alex-de-haas/harness
version=$(jq -er .version apps/harness/manifest.json)
image="$repo:$version"
sources=()
declare -A digests
for arch in amd64 arm64; do
  docker load -i "$RUNNER_TEMP/images/harness-$arch.tar.gz"
  test "$(docker image inspect harness:ci --format '{{.Os}}/{{.Architecture}}')" = "linux/$arch"
  test "$(docker image inspect harness:ci --format '{{index .Config.Labels "org.opencontainers.image.revision"}}')" = "$GITHUB_SHA"
  source="$repo:sha-$GITHUB_SHA-$arch"
  docker tag harness:ci "$source"
  docker push "$source"
  digest=$(docker buildx imagetools inspect "$source" | awk '$1 == "Digest:" {print $2}')
  [[ $digest =~ ^sha256:[0-9a-f]{64}$ ]]
  digests[$arch]=$digest
  sources+=("$repo@$digest")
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
  docker buildx imagetools create --tag "$image" "${sources[@]}"
  inspect
fi
jq -e --arg amd "${digests[amd64]}" --arg arm "${digests[arm64]}" '
  ([.manifests[] | [.platform.os, .platform.architecture, .digest]] | sort) ==
  [["linux", "amd64", $amd], ["linux", "arm64", $arm]]
' "$RUNNER_TEMP/index.json"
echo "Verified $image for linux/amd64 and linux/arm64" >> "$GITHUB_STEP_SUMMARY"
