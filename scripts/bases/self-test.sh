#!/usr/bin/env bash
# #4254: deterministic Base catalog selector, credential stripping, and OCI Index unit self-test.
set -euo pipefail
root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf -- "$tmp"' EXIT

node "$root/catalog-plan.mjs" self-test
node "$root/catalog-candidate.mjs" self-test
bash "$root/cargo-v1.sh" test

mkdir -p "$tmp/catalog/ubuntu/24.04/minimal"
cat > "$tmp/catalog/ubuntu/24.04/minimal/build.sh" <<'SCRIPT'
#!/usr/bin/env bash
set -euo pipefail
[[ -z "${GH_TOKEN:-}" && -z "${GITHUB_TOKEN:-}" && -z "${GHCR_TOKEN:-}" ]] || exit 91
if [[ "${1:-}" == targets ]]; then printf 'linux/amd64\nlinux/arm64\n'; exit 0; fi
[[ $# -eq 7 && "$2" == --platform && "$4" == --arch && "$6" == --rootfs ]] || exit 2
if [[ "$1" == prepare ]]; then
  mkdir -p "$7/oci-layout"
  printf '{"imageLayoutVersion":"1.0.0"}' > "$7/oci-layout/oci-layout"
  printf '{"schemaVersion":2,"manifests":[]}' > "$7/oci-layout/index.json"
  printf '{"distro":"ubuntu","version":"24.04","profile":"minimal"}' > "$7/base-receipt.json"
fi
SCRIPT

must_fail() {
  if "$@" >/dev/null 2>&1; then
    echo "unexpected success: $*" >&2
    exit 1
  fi
}

GH_TOKEN=secret GITHUB_TOKEN=secret GHCR_TOKEN=secret \
  bash "$root/catalog-run.sh" prepare "$tmp/catalog" ubuntu 24.04 minimal linux amd64 "$tmp/out"
GH_TOKEN=secret GITHUB_TOKEN=secret GHCR_TOKEN=secret \
  bash "$root/catalog-run.sh" verify "$tmp/catalog" ubuntu 24.04 minimal linux amd64 "$tmp/out"

must_fail bash "$root/catalog-run.sh" prepare "$tmp/catalog" ubuntu 24.04 minimal linux amd64 "$tmp/out"
must_fail bash "$root/catalog-run.sh" prepare "$tmp/catalog" ../ubuntu 24.04 minimal linux amd64 "$tmp/other"
must_fail bash "$root/catalog-run.sh" prepare "$tmp/catalog" ubuntu latest minimal linux amd64 "$tmp/other"
must_fail bash "$root/catalog-run.sh" prepare "$tmp/catalog" ubuntu 24.04 minimal linux amd64 /

echo 'Bases catalog, negative fixtures, credential stripping and OCI Index unit checks: PASS'
