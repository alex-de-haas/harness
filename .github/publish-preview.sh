#!/usr/bin/env bash
set -euo pipefail

# Read the single-image docker save archive directly. Use the digest of the
# copied manifest so a later tag lookup cannot substitute a different image.
copy_image() {
  local arch=$1 destination=$2
  local archive="docker-archive:$RUNNER_TEMP/images/harness-$arch.tar.gz"
  skopeo inspect --config "$archive" | jq -e --arg arch "$arch" --arg revision "$GITHUB_SHA" '
    .os == "linux" and .architecture == $arch and
    .config.Labels["org.opencontainers.image.revision"] == $revision
  ' >/dev/null || {
    echo "::error::Expected a linux/$arch archive for revision $GITHUB_SHA" >&2
    return 1
  }
  skopeo copy --retry-times 3 --format v2s2 --digestfile "$RUNNER_TEMP/$arch.digest" \
    "$archive" "$destination"
}

# Exercise the same archive and copy path on unprivileged pull request runners.
if [[ ${1:-} == --check-archive ]]; then
  copy_image "$2" "dir:$RUNNER_TEMP/check-image"
  checksum=$(sha256sum "$RUNNER_TEMP/check-image/manifest.json")
  test "$(<"$RUNNER_TEMP/$2.digest")" = "sha256:${checksum%% *}"
  exit 0
fi

repo=ghcr.io/alex-de-haas/harness
version=$(jq -er .version apps/harness/manifest.json)
image="$repo:$version"
sources=()
declare -A digests
for arch in amd64 arm64; do
  source="$repo:sha-$GITHUB_SHA-$arch"
  copy_image "$arch" "docker://$source"
  digest=$(<"$RUNNER_TEMP/$arch.digest")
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
