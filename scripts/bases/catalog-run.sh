#!/usr/bin/env bash
# #4254: uncredentialed wrapper for bases catalog prepare/verify. Publisher never calls this wrapper.
set -euo pipefail
[[ $# -eq 8 ]] || { echo 'usage: catalog-run.sh prepare|verify CATALOG DISTRO VERSION PROFILE PLATFORM ARCH ROOTFS' >&2; exit 2; }
mode="$1"; root="$2"; distro="$3"; version="$4"; profile="$5"; platform="$6"; arch="$7"; dest="$8"
[[ "$mode" == prepare || "$mode" == verify ]] || exit 2
for sel in "$distro" "$version" "$profile"; do
  [[ "$sel" =~ ^[a-zA-Z0-9][a-zA-Z0-9._-]*$ && "$sel" != *..* && "$sel" != latest ]] || { echo "unsafe selector: $sel" >&2; exit 2; }
done
[[ "$root" == /* && "$dest" == /* && "$dest" != / && "$dest" != */.. && "$dest" != *'/../'* && "$dest" != */. && "$dest" != *'/./'* ]] || { echo 'unsafe directory' >&2; exit 2; }
script="$root/$distro/$version/$profile/build.sh"
[[ -f "$script" && ! -L "$script" ]] || { echo 'missing build.sh' >&2; exit 2; }
if [[ "$mode" == prepare ]]; then
  [[ ! -e "$dest" && ! -L "$dest" ]] || { echo 'rootfs output dir must not preexist' >&2; exit 2; }
  mkdir -p -- "$dest"
else
  [[ -d "$dest" && ! -L "$dest" ]] || { echo 'extracted rootfs dir missing' >&2; exit 2; }
fi
env -u GH_TOKEN -u GITHUB_TOKEN -u GHCR_TOKEN -u GHCR_ACTOR -u NESSION_MCP_INBOUND_TOKEN \
  bash "$script" "$mode" --platform "$platform" --arch "$arch" --rootfs "$dest"
if [[ "$mode" == prepare ]]; then
  [[ -f "$dest/oci-layout/oci-layout" && -f "$dest/oci-layout/index.json" ]] || { echo 'missing oci-layout output' >&2; exit 1; }
  [[ -f "$dest/base-receipt.json" ]] || { echo 'missing base-receipt.json' >&2; exit 1; }
fi
