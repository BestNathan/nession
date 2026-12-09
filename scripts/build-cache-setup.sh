#!/usr/bin/env bash
# Install/check the pinned sccache used by the local Rust compiler cache (#5192).
#
# This is the only command that downloads the tool. Normal builds never install
# or upgrade anything, never use a PATH sccache, and never start the global
# daemon. Usage:
#   bash scripts/build-cache-setup.sh            # idempotent install
#   bash scripts/build-cache-setup.sh --check    # read-only version check
#   bash scripts/build-cache-setup.sh --print-tool
set -euo pipefail

script_dir=$( cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P )
# shellcheck source=lib/local-build-cache.sh
. "$script_dir/lib/local-build-cache.sh"

mode=install
case ${1:-} in
  '') ;;
  --check) mode=check ;;
  --print-tool) mode=print-tool ;;
  -h|--help)
    sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//'
    exit 0
    ;;
  *)
    echo "build-cache-setup: unknown option: $1" >&2
    echo "  Usage: bash scripts/build-cache-setup.sh [--check|--print-tool]" >&2
    exit 2
    ;;
esac

base=$( ns_cache_base ) || {
  echo "build-cache-setup: NSESSION_BUILD_CACHE_HOME must be an absolute path" >&2
  exit 2
}
tool=$( ns_cache_tool "$base" ) || {
  echo "build-cache-setup: NSESSION_BUILD_CACHE_TOOL must be an absolute path" >&2
  exit 2
}
provenance="$(dirname "$tool")/$NSESSION_BUILD_CACHE_PROVENANCE_NAME"
expected="sccache $NSESSION_BUILD_CACHE_VERSION"

tool_version() {
  "$1" --version 2>/dev/null | head -1 || true
}

installed_version=''
if [ -x "$tool" ]; then
  installed_version=$( tool_version "$tool" )
fi

print_tool() {
  if [ -x "$tool" ]; then
    printf '%s\n' "$tool"
    return 0
  fi
  return 1
}

check_installed() {
  if [ ! -x "$tool" ]; then
    echo "build-cache-setup: pinned sccache is not installed at $tool" >&2
    echo "  Fix: bash scripts/build-cache-setup.sh" >&2
    return 1
  fi
  if [ "$installed_version" != "$expected" ]; then
    echo "build-cache-setup: $tool reports '$installed_version', expected '$expected'" >&2
    echo "  Fix: bash scripts/build-cache-setup.sh   (repairs the pinned binary)" >&2
    return 1
  fi
  if [ ! -f "$provenance" ]; then
    echo "build-cache-setup: $tool is present but its provenance file is missing" >&2
    echo "  Fix: bash scripts/build-cache-setup.sh   (reinstall with verified provenance)" >&2
    return 1
  fi
  echo "pinned sccache: $tool"
  echo "version: $installed_version"
  echo "provenance: $provenance"
  return 0
}

case $mode in
  check)
    check_installed
    exit $?
    ;;
  print-tool)
    check_installed >/dev/null || exit 1
    print_tool
    exit 0
    ;;
esac

if check_installed >/dev/null 2>&1; then
  echo "build-cache-setup: already installed ($expected at $tool)"
  exit 0
fi

uname_s=$( uname -s 2>/dev/null || true )
uname_m=$( uname -m 2>/dev/null || true )
case "$uname_s:$uname_m" in
  Darwin:arm64) platform=aarch64-apple-darwin ;;
  Darwin:x86_64) platform=x86_64-apple-darwin ;;
  Linux:x86_64) platform=x86_64-unknown-linux-musl ;;
  Linux:aarch64|Linux:arm64) platform=aarch64-unknown-linux-musl ;;
  *)
    echo "build-cache-setup: unsupported host $uname_s/$uname_m" >&2
    echo "  The pinned release provides macOS arm64/x86_64 and Linux x86_64/aarch64." >&2
    echo "  Local builds continue with plain rustc when the pinned tool is absent." >&2
    exit 1
    ;;
esac

command -v curl >/dev/null 2>&1 || {
  echo "build-cache-setup: curl is required to download the pinned release" >&2
  echo "  Manual fallback: install sccache $NSESSION_BUILD_CACHE_VERSION at $tool" >&2
  exit 1
}
command -v tar >/dev/null 2>&1 || {
  echo "build-cache-setup: tar is required to unpack the pinned release" >&2
  exit 1
}

sha256_file() {
  if command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print $1}'
  elif command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    echo "build-cache-setup: no SHA-256 tool found (shasum or sha256sum)" >&2
    return 1
  fi
}

asset="sccache-v$NSESSION_BUILD_CACHE_VERSION-$platform.tar.gz"
url="https://github.com/mozilla/sccache/releases/download/v$NSESSION_BUILD_CACHE_VERSION/$asset"

tool_dir=$(dirname "$tool")
mkdir -p "$tool_dir" || {
  echo "build-cache-setup: cannot create $tool_dir" >&2
  exit 1
}
chmod 700 "$tool_dir" 2>/dev/null || true

work=$( mktemp -d "${TMPDIR:-/tmp}/nession-build-cache-setup.XXXXXX" )
cleanup() { rm -rf "$work"; }
trap cleanup EXIT INT TERM

echo "build-cache-setup: downloading $asset"
curl --fail --location --silent --show-error --proto '=https' --tlsv1.2 \
  "$url" -o "$work/$asset" || {
  echo "build-cache-setup: download failed: $url" >&2
  echo "  Check network access, then retry. Builds keep working with plain rustc." >&2
  exit 1
}
curl --fail --location --silent --show-error --proto '=https' --tlsv1.2 \
  "$url.sha256" -o "$work/$asset.sha256" || {
  echo "build-cache-setup: checksum download failed: $url.sha256" >&2
  exit 1
}

expected_sha=$( awk '{print $1}' "$work/$asset.sha256" )
case $expected_sha in
  ''|*[!0-9a-f]*) echo "build-cache-setup: malformed checksum in $url.sha256" >&2; exit 1 ;;
esac
[ "${#expected_sha}" -eq 64 ] || {
  echo "build-cache-setup: checksum is not 64 hex characters" >&2
  exit 1
}
actual_sha=$( sha256_file "$work/$asset" )
if [ "$actual_sha" != "$expected_sha" ]; then
  echo "build-cache-setup: SHA-256 mismatch" >&2
  echo "  expected: $expected_sha" >&2
  echo "  actual:   $actual_sha" >&2
  exit 1
fi

mkdir -p "$work/unpack"
tar -xzf "$work/$asset" -C "$work/unpack" || {
  echo "build-cache-setup: cannot unpack $asset" >&2
  exit 1
}
candidate=$( find "$work/unpack" -type f -name sccache -perm -u+x -print | head -1 )
[ -n "$candidate" ] || {
  echo "build-cache-setup: unpacked archive contains no executable sccache" >&2
  exit 1
}
candidate_version=$( tool_version "$candidate" )
if [ "$candidate_version" != "$expected" ]; then
  echo "build-cache-setup: downloaded binary reports '$candidate_version', expected '$expected'" >&2
  exit 1
fi

# Keep a replaced binary rather than deleting machine-local state. The pinned
# name is never a PATH lookup, so a stale replacement cannot be picked up.
if [ -e "$tool" ]; then
  backup="$tool.replaced.$(date -u +%Y%m%dT%H%M%SZ)"
  mv -f "$tool" "$backup"
  echo "build-cache-setup: previous $tool kept at $backup"
fi
chmod 700 "$candidate"
mv -f "$candidate" "$tool"

{
  printf 'version=%s\n' "$NSESSION_BUILD_CACHE_VERSION"
  printf 'platform=%s\n' "$platform"
  printf 'asset_url=%s\n' "$url"
  printf 'sha256=%s\n' "$actual_sha"
  printf 'installed_at=%s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  printf 'uname=%s/%s\n' "$uname_s" "$uname_m"
} > "$provenance"
chmod 600 "$provenance" 2>/dev/null || true

echo "build-cache-setup: installed $candidate_version"
echo "  tool: $tool"
echo "  sha256: $actual_sha"
echo "  provenance: $provenance"
echo "  The next local build lazily starts the private daemon; CI stays bypassed."
