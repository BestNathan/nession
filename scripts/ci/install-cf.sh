#!/usr/bin/env bash
# Consume the already published cf toolchain (#4241), not a mutable tag or
# a fresh source build on every site plan. No Cloudflare credential here.
set -euo pipefail
umask 077
: "${RUNNER_TEMP:?}" "${GITHUB_PATH:?}"
repo=bestnathan/nession-toolchain
index=sha256:fa98b3e8fa0c3e5cfc9edd43c502dea6f911e008f84fbd0901f2abc0e1215a92
work="$(mktemp -d "$RUNNER_TEMP/cf-download.XXXXXX")"
trap 'rm -rf -- "$work"' EXIT
root="$RUNNER_TEMP/cf-root"
[[ ! -e "$root" ]] || { echo 'cf root already exists' >&2; exit 1; }
auth=()
if [[ -n "${GHCR_ACTOR:-}" && -n "${GHCR_TOKEN:-}" ]]; then
  auth=(--user "$GHCR_ACTOR:$GHCR_TOKEN")
fi
token="$(curl -fsS --max-time 30 "${auth[@]}" --get \
  --data-urlencode service=ghcr.io --data-urlencode "scope=repository:$repo:pull" \
  https://ghcr.io/token | jq -er '.token | strings | select(length > 0)')"
# Never echo the bearer token, and do not forward authentication to redirect hosts.
fetch_digest() {
  local kind="$1" digest="$2" file="$3" accept="$4"
  [[ "$digest" =~ ^sha256:[a-f0-9]{64}$ ]] || return 1
  curl -fsSL --max-time 180 --retry 2 -H "Authorization: Bearer $token" \
    -H "Accept: $accept" "https://ghcr.io/v2/$repo/$kind/$digest" -o "$file"
  printf '%s  %s\n' "${digest#sha256:}" "$file" | sha256sum --check --status
}
fetch_digest manifests "$index" "$work/index.json" application/vnd.oci.image.index.v1+json
manifest="$(jq -er '[.manifests[] | select(.platform.os == "linux" and .platform.architecture == "amd64" and (.platform["os.features"] | index("erofs")))] | if length == 1 then .[0].digest else error("expected one amd64 EROFS manifest") end' "$work/index.json")"
fetch_digest manifests "$manifest" "$work/manifest.json" application/vnd.oci.image.manifest.v1+json
layer="$(jq -er 'if (.layers | length) == 1 and .layers[0].mediaType == "application/vnd.erofs" then .layers[0].digest else error("expected one EROFS layer") end' "$work/manifest.json")"
size="$(jq -er '.layers[0].size | numbers' "$work/manifest.json")"
fetch_digest blobs "$layer" "$work/toolchain.erofs" application/octet-stream
[[ "$(wc -c < "$work/toolchain.erofs")" -eq "$size" ]]
unset token auth GHCR_TOKEN GHCR_ACTOR
mkdir -p "$root"
fsck.erofs --extract="$root" "$work/toolchain.erofs"
[[ -x "$root/bin/cf" ]]
mkdir "$work/home"
version="$(env -i PATH="$PATH" HOME="$work/home" CI=1 NO_COLOR=1 DO_NOT_TRACK=1 "$root/bin/cf" --version)"
[[ "$version" == *1.0.0-rc.2* ]] || { echo 'unexpected pinned cf version' >&2; exit 1; }
printf '%s\n' "$root/bin" >> "$GITHUB_PATH"
echo "Verified cf 1.0.0-rc.2 OCI index $index and native amd64 EROFS payload."
