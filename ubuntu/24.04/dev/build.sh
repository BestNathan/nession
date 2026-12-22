#!/usr/bin/env bash
# Ubuntu 24.04 (Noble) dev Base Runtime recipe (#4245, #4254).
# Self-contained, upstream-OCI-digest and snapshot.ubuntu.com locked, uncredentialed prepare & native verify.
set -euo pipefail

readonly DISTRO="ubuntu"
readonly VERSION="24.04"
readonly PROFILE="dev"
readonly SOURCE_REPO="docker.io/library/ubuntu"
readonly SOURCE_INDEX_DIGEST="sha256:541f4bc68ba6724c7bbf055e3f8e9fd1be134f690a5521a22e7904249ed82f09"
readonly SOURCE_MANIFEST_AMD64="sha256:2cdbdced2e493da98397988c0b9d4da21e8d4e4294a9bda51ee17d2df95e246a"
readonly SOURCE_MANIFEST_ARM64="sha256:90aa95dc2dc1c90f4757324b71c82f19bcafc69e46b22ac44fa3aeef7541a563"
readonly APT_SNAPSHOT_ID="20261221T000000Z"
readonly APT_SNAPSHOT_URL="https://snapshot.ubuntu.com/ubuntu/${APT_SNAPSHOT_ID}"
readonly DEV_PACKAGES=(
  ca-certificates
  build-essential
  gcc
  g++
  make
  pkg-config
  git
  curl
  python3
  openssh-client
)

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

  command -v docker >/dev/null 2>&1 || { echo "docker is required for isolated uncredentialed dev prepare" >&2; exit 1; }
  command -v python3 >/dev/null 2>&1 || { echo "python3 is required to assemble OCI layout" >&2; exit 1; }

  work="$(mktemp -d)"
  cid="nession-base-dev-${arch}-$$-$(date +%s)"
  cleanup() {
    docker rm -f "$cid" >/dev/null 2>&1 || true
    rm -rf -- "$work"
  }
  trap cleanup EXIT

  docker pull --quiet --platform "linux/${arch}" "${SOURCE_REPO}@${manifest_digest}" >/dev/null

  pkg_list="${DEV_PACKAGES[*]}"
  docker run \
    --name "$cid" \
    --platform "linux/${arch}" \
    -e DEBIAN_FRONTEND=noninteractive \
    -e APT_SNAPSHOT_URL="$APT_SNAPSHOT_URL" \
    -e DEV_PKGS="$pkg_list" \
    "${SOURCE_REPO}@${manifest_digest}" \
    /bin/bash -euo pipefail -c '
      cat > /etc/apt/sources.list.d/ubuntu.sources <<SOURCES
Types: deb
URIs: ${APT_SNAPSHOT_URL}
Suites: noble noble-updates noble-security
Components: main universe
Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg
SOURCES
      rm -f /etc/apt/sources.list
      # Bootstrap ca-certificates from the GPG-signed pinned snapshot first (minimal Ubuntu lacks CA roots).
      apt-get update -qq -o Acquire::Check-Valid-Until=false -o Acquire::https::Verify-Peer=false
      apt-get install -y -qq --no-install-recommends -o Acquire::Check-Valid-Until=false -o Acquire::https::Verify-Peer=false ca-certificates
      # Now verify both TLS and Canonical GPG signatures against the pinned snapshot for all dev packages.
      apt-get update -qq -o Acquire::Check-Valid-Until=false
      # shellcheck disable=SC2086
      apt-get install -y -qq --no-install-recommends -o Acquire::Check-Valid-Until=false $DEV_PKGS
      dpkg-query -W -f="\${Package}\t\${Version}\t\${Architecture}\n" | LC_ALL=C sort > /etc/nession-base-packages.tsv
      apt-get clean
      rm -rf /var/lib/apt/lists/* /var/cache/apt/archives/*.deb /var/cache/apt/archives/partial/* /tmp/* /var/tmp/* /root/.cache /root/.bash_history
    '

  docker cp "${cid}:/etc/nession-base-packages.tsv" "$work/packages.tsv"

  # Export flattened rootfs tar preserving exact UID/GID, modes, hardlinks, usrmerge symlinks.
  docker export "$cid" > "$work/layer.tar"
  diff_id="sha256:$(sha256sum "$work/layer.tar" | awk '{print $1}')"
  gzip -n -c "$work/layer.tar" > "$work/layer.tar.gz"
  rm -f "$work/layer.tar"
  layer_hex="$(sha256sum "$work/layer.tar.gz" | awk '{print $1}')"
  layer_digest="sha256:${layer_hex}"
  layer_size="$(stat -c '%s' "$work/layer.tar.gz")"

  layout_dir="$rootfs/oci-layout"
  mkdir -p "$layout_dir/blobs/sha256"
  mv "$work/layer.tar.gz" "$layout_dir/blobs/sha256/${layer_hex}"

  python3 - "$layout_dir" "$rootfs/base-receipt.json" "$work/packages.tsv" \
    "$DISTRO" "$VERSION" "$PROFILE" "$arch" "$SOURCE_REPO" \
    "$SOURCE_INDEX_DIGEST" "$manifest_digest" "$APT_SNAPSHOT_ID" "$APT_SNAPSHOT_URL" \
    "$diff_id" "$layer_digest" "$layer_size" <<'PY'
import hashlib, json, os, sys

(
    layout_dir, receipt_path, pkg_tsv,
    distro, version, profile, arch, source_repo,
    source_index, source_manifest, snapshot_id, snapshot_url,
    diff_id, layer_digest, layer_size_s,
) = sys.argv[1:]
layer_size = int(layer_size_s)

def write_blob(obj):
    raw = json.dumps(obj, separators=(",", ":"), sort_keys=True).encode("utf-8")
    h = hashlib.sha256(raw).hexdigest()
    with open(os.path.join(layout_dir, "blobs", "sha256", h), "wb") as f:
        f.write(raw)
    return f"sha256:{h}", len(raw)

config = {
    "architecture": arch,
    "os": "linux",
    "config": {
        "Env": ["PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"],
    },
    "rootfs": {
        "type": "layers",
        "diff_ids": [diff_id],
    },
}
cfg_digest, cfg_size = write_blob(config)

manifest = {
    "schemaVersion": 2,
    "mediaType": "application/vnd.oci.image.manifest.v1+json",
    "config": {
        "mediaType": "application/vnd.oci.image.config.v1+json",
        "digest": cfg_digest,
        "size": cfg_size,
    },
    "layers": [
        {
            "mediaType": "application/vnd.oci.image.layer.v1.tar+gzip",
            "digest": layer_digest,
            "size": layer_size,
        }
    ],
}
man_digest, man_size = write_blob(manifest)

with open(os.path.join(layout_dir, "oci-layout"), "wb") as f:
    f.write(b'{"imageLayoutVersion":"1.0.0"}')

index = {
    "schemaVersion": 2,
    "mediaType": "application/vnd.oci.image.index.v1+json",
    "manifests": [
        {
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "digest": man_digest,
            "size": man_size,
            "platform": {"os": "linux", "architecture": arch},
        }
    ],
}
with open(os.path.join(layout_dir, "index.json"), "wb") as f:
    f.write(json.dumps(index, separators=(",", ":")).encode("utf-8"))

packages = []
with open(pkg_tsv, "r", encoding="utf-8") as f:
    for line in f:
        line = line.strip()
        if not line:
            continue
        parts = line.split("\t")
        if len(parts) == 3:
            packages.append({"name": parts[0], "version": parts[1], "arch": parts[2]})

receipt = {
    "distro": distro,
    "version": version,
    "profile": profile,
    "platform": f"linux/{arch}",
    "source_repository": source_repo,
    "source_index_digest": source_index,
    "source_manifest_digest": source_manifest,
    "derived_manifest_digest": man_digest,
    "snapshot_id": snapshot_id,
    "snapshot_url": snapshot_url,
    "package_count": len(packages),
    "packages": packages,
}
with open(receipt_path, "w", encoding="utf-8") as f:
    json.dump(receipt, f, indent=2)
    f.write("\n")
PY
  exit 0
fi

# mode == verify: run on extracted standalone EROFS rootfs on native target runner
[[ -d "$rootfs" ]] || { echo "extracted rootfs missing: $rootfs" >&2; exit 2; }
[[ -L "$rootfs/bin" && "$(readlink "$rootfs/bin")" == "usr/bin" ]] || { echo "missing usrmerge /bin -> usr/bin" >&2; exit 1; }
[[ -L "$rootfs/lib" && "$(readlink "$rootfs/lib")" == "usr/lib" ]] || { echo "missing usrmerge /lib -> usr/lib" >&2; exit 1; }
[[ -f "$rootfs/etc/os-release" ]] || { echo "missing /etc/os-release" >&2; exit 1; }
grep -q 'Ubuntu' "$rootfs/etc/os-release" && grep -q '24.04' "$rootfs/etc/os-release" || { echo "unexpected /etc/os-release" >&2; exit 1; }
[[ -f "$rootfs/var/lib/dpkg/status" ]] || { echo "missing /var/lib/dpkg/status" >&2; exit 1; }
[[ -f "$rootfs/etc/ssl/certs/ca-certificates.crt" ]] || { echo "missing CA bundle" >&2; exit 1; }
[[ -f "$rootfs/etc/nession-base-packages.tsv" ]] || { echo "missing package provenance inventory" >&2; exit 1; }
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
    /usr/bin/gcc --version | head -n 1
    /usr/bin/g++ --version | head -n 1
    /usr/bin/make --version | head -n 1
    /usr/bin/pkg-config --version
    /usr/bin/git --version
    /usr/bin/curl --version | head -n 1
    /usr/bin/python3 --version
    /usr/bin/ssh -V 2>&1
  '
