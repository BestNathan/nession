#!/usr/bin/env bash
# Only the protected snapshot publisher calls this script. OCI bytes are
# parsed and copied as data. The build's executables never run on this runner.
set -euo pipefail
plan=$1
input=$2
output=$3
image=ghcr.io/bestnathan/nession
source_sha="$(jq -er '.source_sha | select(test("^[0-9a-f]{40}$"))' "$plan")"
config="$(jq -er '.build_config_digest | select(test("^sha256:[0-9a-f]{64}$"))' "$plan")"
suffix="snapshot-$source_sha-${config#sha256:}"
roles=(agent server ui mcp)
arches=(amd64 arm64)
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# Inspect only the fixed BuildKit OCI archive layout; no link, device, path
# traversal or foreign member is admitted to the registry client.
for role in "${roles[@]}"; do
  for arch in "${arches[@]}"; do
    archive="$input/snapshot-oci-$arch-$GITHUB_RUN_ATTEMPT/$role-$arch.tar"
    python3 - "$archive" <<'PY'
import os
import re
import stat
import sys
import tarfile

name = sys.argv[1]
info = os.lstat(name)
if not stat.S_ISREG(info.st_mode) or not 0 < info.st_size <= 2 * 1024**3:
    raise SystemExit("invalid OCI archive size or type")
seen = set()
with tarfile.open(name, mode="r:") as archive:
    for entry in archive:
        if entry.name in seen or len(seen) >= 128:
            raise SystemExit("duplicate or excessive OCI archive members")
        seen.add(entry.name)
        valid_dir = entry.isdir() and entry.name in ("blobs", "blobs/sha256", ".")
        valid_file = entry.type in (tarfile.REGTYPE, tarfile.AREGTYPE) and (entry.name in ("index.json", "oci-layout") or
            re.fullmatch(r"blobs/sha256/[a-f0-9]{64}", entry.name))
        if not (valid_dir or valid_file):
            raise SystemExit("unexpected OCI archive member")
if not {"oci-layout", "index.json"}.issubset(seen):
    raise SystemExit("incomplete OCI archive")
PY
    skopeo inspect --raw "oci-archive:$archive" > "$tmp/$role-$arch"
    jq -e '.schemaVersion == 2 and (.layers | type == "array") and
      (.config.digest | test("^sha256:[0-9a-f]{64}$"))' "$tmp/$role-$arch" >/dev/null
    skopeo inspect --config "oci-archive:$archive" |
      jq -e --arg arch "$arch" '.os == "linux" and .architecture == $arch' >/dev/null
  done
done

# Every existing tag is checked before any write. Transport or permission
# errors are never treated as missing registry objects.
for role in "${roles[@]}"; do
  ref="$image:$role-$suffix"
  if skopeo inspect --raw "docker://$ref" > "$tmp/$role-index" 2>"$tmp/inspect-error"; then
    for arch in "${arches[@]}"; do
      expected="sha256:$(sha256sum "$tmp/$role-$arch" | cut -d' ' -f1)"
      jq -e --arg arch "$arch" --arg digest "$expected" '
        (.manifests | length) == 2 and
        ([.manifests[] | select(.platform.os == "linux" and .platform.architecture == $arch
          and .digest == $digest)] | length) == 1' "$tmp/$role-index" >/dev/null ||
        { echo "existing snapshot index has different bytes for $role/$arch" >&2; exit 1; }
    done
  elif grep -iq 'manifest unknown' "$tmp/inspect-error"; then
    rm "$tmp/$role-index"
  else
    echo "could not verify existing snapshot tag for $role" >&2
    exit 1
  fi
done

echo '{}' > "$output"
for role in "${roles[@]}"; do
  tag="$role-$suffix"
  children=()
  for arch in "${arches[@]}"; do
    child="sha256:$(sha256sum "$tmp/$role-$arch" | cut -d' ' -f1)"
    if [[ ! -f "$tmp/$role-index" ]]; then
      archive="$input/snapshot-oci-$arch-$GITHUB_RUN_ATTEMPT/$role-$arch.tar"
      # Attempt tags stage registry blobs; only the immutable index below is
      # used by provenance and deployment.
      skopeo copy --preserve-digests "oci-archive:$archive" \
        "docker://$image:$role-snapshot-build-$GITHUB_RUN_ID-$GITHUB_RUN_ATTEMPT-$arch"
    fi
    children+=("$image@$child")
  done
  if [[ ! -f "$tmp/$role-index" ]]; then
    docker buildx imagetools create --tag "$image:$tag" "${children[@]}"
    for attempt in 1 2 3 4 5; do
      if skopeo inspect --raw "docker://$image:$tag" > "$tmp/$role-index" 2>"$tmp/inspect-error"; then
        break
      fi
      cat "$tmp/inspect-error" >&2
      if ! grep -Eiq 'manifest unknown|50[0234]|timeout|timed out|connection reset|EOF|temporary failure|too many requests|429' "$tmp/inspect-error"; then
        echo "non-retryable error reading back published snapshot index for $role" >&2
        exit 1
      fi
      if [[ "$attempt" -eq 5 ]]; then
        echo "failed to read back published snapshot index for $role after $attempt attempts" >&2
        exit 1
      fi
      sleep "$((attempt * 2))"
    done
  fi
  index="sha256:$(sha256sum "$tmp/$role-index" | cut -d' ' -f1)"
  platforms="$(jq -ce --arg amd64 "${children[0]#*@}" --arg arm64 "${children[1]#*@}" '
    select(.schemaVersion == 2 and (.manifests | length) == 2) |
    [.manifests[] | select(.platform.os == "linux") | {key: .platform.architecture, value: .digest}] |
    from_entries | select(. == {amd64: $amd64, arm64: $arm64})' "$tmp/$role-index")"
  jq --arg role "$role" --arg tag "$tag" --arg registry "$image" --arg index "$index" \
    --argjson platforms "$platforms" '. + {($role): {
      tag: $tag, digests: {($registry): $index}, platform_digests: {($registry): $platforms}
    }}' "$output" > "$tmp/images.json"
  mv "$tmp/images.json" "$output"
done
echo "artifact_name=nession-build-provenance-$source_sha-${config#sha256:}" >> "$GITHUB_OUTPUT"
