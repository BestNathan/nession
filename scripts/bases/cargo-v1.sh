#!/usr/bin/env bash
# #4254: transient native adapter over the canonical nession-erofs crate for Base Runtime release.
set -euo pipefail
[[ $# -eq 1 && "$1" =~ ^(probe|local|publish|readback|test)$ ]] || { echo "usage: cargo-v1.sh probe|local|publish|readback|test" >&2; exit 2; }
root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$root"
example="crates/nession-erofs/examples/base_release_v1.rs"
[[ ! -e "$example" ]] || { echo "refusing to overwrite $example" >&2; exit 2; }
mkdir -p -- "$(dirname -- "$example")"
trap 'rm -f -- "$example"' EXIT
cp -- scripts/bases/oci-publish-v1.rs "$example"
if [[ "$1" == test ]]; then
  cargo test --locked --quiet -p nession-erofs --example base_release_v1
else
  cargo run --locked --quiet -p nession-erofs --example base_release_v1 -- "$1"
fi
