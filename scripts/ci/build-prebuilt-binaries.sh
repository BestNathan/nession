#!/usr/bin/env bash
# Compile the runtime inputs used by the role-specific .prebuilt Dockerfiles.
set -euo pipefail
case "$1" in
  amd64) target=x86_64-unknown-linux-gnu ;;
  arm64) target=aarch64-unknown-linux-gnu ;;
  *) echo "unsupported prebuilt architecture" >&2; exit 1 ;;
esac
output="$2"
cargo zigbuild --release --target "$target.2.31" --bin nession-server --bin nession-agent --bin nession-mcp
for role in server agent mcp; do
  mkdir -p "$output/$role-bin"
  cp "target/$target/release/nession-$role" "$output/$role-bin/"
done
