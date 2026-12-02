#!/usr/bin/env bash
# Pinned official Antigravity CLI (agy) 1.5.22 native executable; upstream Google Cloud Storage release asset SHA256 & SHA512.
# Refs #4873. No auth material, user HOME or machine-local configuration is bundled.
set -euo pipefail
if [[ "${1:-}" == targets && "$#" -eq 1 ]]; then printf 'linux/amd64\nlinux/arm64\n'; exit 0; fi
[[ "$#" -eq 7 && ( "$1" == prepare || "$1" == verify ) && "$2" == --platform && "$4" == --arch && "$6" == --rootfs ]] || { echo 'usage: build.sh targets | prepare|verify --platform linux --arch amd64|arm64 --rootfs ABSOLUTE_DIR' >&2; exit 2; }
mode="$1"; os="$3"; arch="$5"; rootfs="$7"
[[ "$os/$arch" == linux/amd64 || "$os/$arch" == linux/arm64 ]] || { echo "unsupported target: $os/$arch" >&2; exit 2; }
[[ "$rootfs" == /* && "$rootfs" != / && "$rootfs" != *"/../"* && "$rootfs" != */.. && "$rootfs" != *"/./"* && "$rootfs" != */. && -d "$rootfs" && ! -L "$rootfs" ]] || { echo 'unsafe rootfs' >&2; exit 2; }
version=1.5.22
release_id="1.5.22-5241614164164608"
case "$arch" in
  amd64)
    upstream_dir="linux-x64"
    archive="cli_linux_x64.tar.gz"
    sha256="20bb40340b92eaa59adac40b4b7afa02da0d10eed87faeac46d89bea009c648b"
    sha512="eeaee801572073a8fa8c1b9faaac62fd2d7e9b76e8b9bd27d5f14707cfa5c64ee8661e08e57ebba8a25efe0714c5fe9d029a29e0412c352eb6714c9699d1fb35"
    ;;
  arm64)
    upstream_dir="linux-arm"
    archive="cli_linux_arm64.tar.gz"
    sha256="e30a9c3967d83cbd133db82270f2f594cecf2d69b015d233687c0b9554478df1"
    sha512="c42f8dbf045f4041634155bcc42ad8297cbe34bf6c3e08da87cb31d9b857556496dc6bb06c57ada81e6010457c750008bacd7a4d6d599b3c951870681a857f2b"
    ;;
esac
tmp=""
probe_home=""
trap 'rm -rf -- "${tmp:-}" "${probe_home:-}"' EXIT
if [[ "$mode" == prepare ]]; then
  [[ -z "$(find "$rootfs" -mindepth 1 -print -quit)" ]] || { echo 'rootfs must be empty' >&2; exit 2; }
  tmp="$(mktemp -d)"
  curl -fLSs --retry 3 --max-time 600 "https://storage.googleapis.com/antigravity-public/antigravity-cli/${release_id}/${upstream_dir}/${archive}" -o "$tmp/archive.tar.gz"
  printf '%s  %s\n' "$sha256" "$tmp/archive.tar.gz" | sha256sum --check --status || { echo 'agy official archive SHA256 mismatch' >&2; exit 1; }
  printf '%s  %s\n' "$sha512" "$tmp/archive.tar.gz" | sha512sum --check --status || { echo 'agy official archive SHA512 mismatch' >&2; exit 1; }
  mapfile -t entries < <(tar -tzf "$tmp/archive.tar.gz" | grep -E '(^|/)(antigravity|agy)$' || true)
  [[ "${#entries[@]}" -eq 1 ]] || { echo 'expected exactly one agy native executable in official archive' >&2; exit 1; }
  tar -xOzf "$tmp/archive.tar.gz" "${entries[0]}" > "$tmp/agy"
  [[ -s "$tmp/agy" ]] || { echo 'missing agy payload' >&2; exit 1; }
  mkdir -p "$rootfs/bin"
  install -m 0755 "$tmp/agy" "$rootfs/bin/agy"
fi
[[ -x "$rootfs/bin/agy" && ! -L "$rootfs/bin/agy" ]] || { echo 'missing native agy executable' >&2; exit 1; }
probe_home="$(mktemp -d)"
version_output="$(env -u GOOGLE_API_KEY -u GEMINI_API_KEY -u GOOGLE_APPLICATION_CREDENTIALS HOME="$probe_home" "$rootfs/bin/agy" --version | sed -n '1p')"
[[ "$version_output" == *"1.5.22"* ]] || { echo "wrong agy version: $version_output" >&2; exit 1; }
env -u GOOGLE_API_KEY -u GEMINI_API_KEY -u GOOGLE_APPLICATION_CREDENTIALS HOME="$probe_home" "$rootfs/bin/agy" --help >/dev/null || { echo 'agy help smoke failed' >&2; exit 1; }
