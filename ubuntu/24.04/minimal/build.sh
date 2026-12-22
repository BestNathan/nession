#!/usr/bin/env bash
# Ubuntu 24.04 (Noble) minimal Base Runtime recipe (#4245, #4254).
# Self-contained, source-digest-pinned, uncredentialed prepare & native verify.
set -euo pipefail

readonly DISTRO="ubuntu"
readonly VERSION="24.04"
readonly PROFILE="minimal"
readonly SOURCE_REPO="docker.io/library/ubuntu"
readonly SOURCE_INDEX_DIGEST="sha256:541f4bc68ba6724c7bbf055e3f8e9fd1be134f690a5521a22e7904249ed82f09"
readonly SOURCE_MANIFEST_AMD64="sha256:2cdbdced2e493da98397988c0b9d4da21e8d4e4294a9bda51ee17d2df95e246a"
readonly SOURCE_MANIFEST_ARM64="sha256:90aa95dc2dc1c90f4757324b71c82f19bcafc69e46b22ac44fa3aeef7541a563"

usage() {
  echo "usage: build.sh targets | prepare|verify --platform linux --arch amd64|arm64 --rootfs ABS_DIR" >&2
  exit 2
}

manifest_for_arch() {
  case "$1" in
    amd64) printf '%s\n' "$SOURCE_MANIFEST_AMD64" ;;
    arm64) printf '%s\n' "$SOURCE_MANIFEST_ARM64" ;;
    *) echo "unsupported arch: $1" >&2; exit 2 ;;
  esac
}

mode="${1:-}"
shift || true

if [[ "$mode" == "targets" ]]; then
  printf 'linux/amd64\nlinux/arm64\n'
  exit 0
fi

[[ "$mode" == "prepare" || "$mode" == "verify" ]] || usage

platform=""
arch=""
rootfs=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --platform) platform="${2:-}"; shift 2 ;;
    --arch) arch="${2:-}"; shift 2 ;;
    --rootfs) rootfs="${2:-}"; shift 2 ;;
    *) usage ;;
  esac
done

[[ "$platform" == "linux" ]] || { echo "unsupported platform: $platform" >&2; exit 2; }
manifest_digest="$(manifest_for_arch "$arch")"
[[ "$rootfs" == /* && "$rootfs" != "/" ]] || { echo "rootfs must be an absolute non-root path" >&2; exit 2; }

if [[ "$mode" == "prepare" ]]; then
  [[ -d "$rootfs" ]] || { echo "rootfs dir must exist: $rootfs" >&2; exit 2; }
  [[ -z "$(ls -A "$rootfs")" ]] || { echo "rootfs dir must be empty: $rootfs" >&2; exit 2; }

  command -v skopeo >/dev/null 2>&1 || { echo "skopeo is required for base prepare" >&2; exit 1; }
  layout_dir="$rootfs/oci-layout"
  skopeo copy \
    --override-os linux \
    --override-arch "$arch" \
    "docker://${SOURCE_REPO}@${manifest_digest}" \
    "oci:${layout_dir}"

  # Verify exact pinned manifest digest in layout
  hex="${manifest_digest#sha256:}"
  manifest_blob="$layout_dir/blobs/sha256/$hex"
  [[ -f "$manifest_blob" ]] || { echo "missing pinned manifest blob $manifest_digest" >&2; exit 1; }
  actual_hex="$(sha256sum "$manifest_blob" | awk '{print $1}')"
  [[ "$actual_hex" == "$hex" ]] || { echo "manifest digest mismatch: expected $hex got $actual_hex" >&2; exit 1; }

  cat > "$rootfs/base-receipt.json" <<EOF
{
  "distro": "${DISTRO}",
  "version": "${VERSION}",
  "profile": "${PROFILE}",
  "platform": "linux/${arch}",
  "source_repository": "${SOURCE_REPO}",
  "source_index_digest": "${SOURCE_INDEX_DIGEST}",
  "source_manifest_digest": "${manifest_digest}",
  "derived_manifest_digest": "${manifest_digest}",
  "snapshot_id": "upstream-oci-only",
  "packages": []
}
EOF
  exit 0
fi

# mode == verify: run on extracted standalone EROFS rootfs on native target runner
[[ -d "$rootfs" ]] || { echo "extracted rootfs missing: $rootfs" >&2; exit 2; }
[[ -L "$rootfs/bin" && "$(readlink "$rootfs/bin")" == "usr/bin" ]] || { echo "missing usrmerge /bin -> usr/bin" >&2; exit 1; }
[[ -L "$rootfs/lib" && "$(readlink "$rootfs/lib")" == "usr/lib" ]] || { echo "missing usrmerge /lib -> usr/lib" >&2; exit 1; }
[[ -f "$rootfs/etc/os-release" ]] || { echo "missing /etc/os-release" >&2; exit 1; }
grep -q 'Ubuntu' "$rootfs/etc/os-release" && grep -q '24.04' "$rootfs/etc/os-release" || { echo "unexpected /etc/os-release" >&2; exit 1; }
[[ -f "$rootfs/var/lib/dpkg/status" ]] || { echo "missing /var/lib/dpkg/status" >&2; exit 1; }
for mp in dev proc sys run tmp; do
  [[ -d "$rootfs/$mp" ]] || { echo "missing mountpoint /$mp" >&2; exit 1; }
done

command -v bwrap >/dev/null 2>&1 || { echo "bwrap is required for native isolated verify" >&2; exit 1; }

run_isolated() {
  if bwrap \
    --ro-bind "$rootfs" / \
    --proc /proc \
    --dev /dev \
    --tmpfs /tmp \
    --tmpfs /run \
    --clearenv \
    --setenv PATH /usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
    --unshare-user \
    --unshare-pid \
    --unshare-ipc \
    --unshare-uts \
    "$@" 2>/dev/null; then
    return 0
  fi
  sudo -n bwrap \
    --ro-bind "$rootfs" / \
    --proc /proc \
    --dev /dev \
    --tmpfs /tmp \
    --tmpfs /run \
    --clearenv \
    --setenv PATH /usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
    --unshare-pid \
    --unshare-ipc \
    --unshare-uts \
    --unshare-net \
    --cap-drop ALL \
    "$@"
}

run_isolated \
  /bin/sh -eu -c '
    uname -m
    grep -E "^(NAME|VERSION_ID)=" /etc/os-release
    /usr/bin/dpkg --version | head -n 1
    /usr/bin/apt --version | head -n 1
    /usr/bin/dpkg-query -W -f="\${Package}=\${Version}\n" base-files bash dash dpkg apt libc6
  '
