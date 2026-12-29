#!/usr/bin/env bash
# Executes only in the credential-free build job. Branch build hooks run in
# containers without the Actions runtime environment, cache service or socket.
set -euo pipefail
source_dir="$1"
output="$2"
arch="$3"
[[ "$SOURCE_SHA" =~ ^[a-f0-9]{40}$ && "$(git -C "$source_dir" rev-parse HEAD)" == "$SOURCE_SHA" ]]
case "$arch" in
  amd64|arm64) ;;
  *) exit 1 ;;
esac

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$output" "$work/web-dist" "$work/mcp-apps" "$work/server-bin" "$work/agent-bin" "$work/mcp-bin"
isolate=(--rm --user "$(id -u):$(id -g)" --cap-drop=ALL --security-opt=no-new-privileges --pids-limit=4096 -e HOME=/tmp)
docker run "${isolate[@]}" \
  -v "$source_dir:/source:ro" -v "$work/web-dist:/out" -v "$work/mcp-apps:/mcp-apps" \
  -e VITE_NESSION_TERMINAL_COLS="$TERMINAL_COLS" -e VITE_NESSION_TERMINAL_WEB_FONT_SIZE="$TERMINAL_FONT" \
  node:24.16.0-bookworm@sha256:40ad9f3064e67d6860b4bc3fe1880b2953934fd6320ada990e45fe0efa6badd7 bash -eo pipefail -uc 'cp -R /source /tmp/build; mkdir -p /tmp/pnpm-bin; corepack enable pnpm --install-directory /tmp/pnpm-bin; export PATH="/tmp/pnpm-bin:$PATH"; cd /tmp/build/web; pnpm --dir .. --filter nession-web --fail-if-no-match install --frozen-lockfile; pnpm run build; pnpm run build:mcp; cp -a dist/. /out/; cp -a dist-mcp/. /mcp-apps/'

docker run "${isolate[@]}" \
  -v "$source_dir:/source:ro" -v "$work/mcp-apps:/mcp-apps:ro" -v "$work/server-bin:/out/server-bin" \
  -v "$work/agent-bin:/out/agent-bin" -v "$work/mcp-bin:/out/mcp-bin" \
  -v "$PWD/scripts/ci/build-prebuilt-binaries.sh:/recipe.sh:ro" \
  -e NESSION_MCP_APPS_DIR=/mcp-apps -e NESSION_MCP_APPS_SOURCE_SHA="$SOURCE_SHA" -e IMAGE_TAG="$SOURCE_SHA" -e BUILD_TIME -e RUSTC_WRAPPER= -e CARGO_HOME=/tmp/cargo-home \
  rust:1.96.0-bullseye@sha256:7069898d5edfc11b0ba498ecefbcc5438f6390b3ce0be11a9750cf39cab7e02f \
  bash -eo pipefail -uc '
    case "$(uname -m)" in
      x86_64) zig=zig-linux-x86_64-0.14.0 ;;
      aarch64) zig=zig-linux-aarch64-0.14.0 ;;
      *) exit 1 ;;
    esac
    curl -fsSL "https://ziglang.org/download/0.14.0/$zig.tar.xz" | tar -xJ -C /tmp
    export PATH="/tmp/$zig:$CARGO_HOME/bin:$PATH"
    cp -R "$RUSTUP_HOME" /tmp/rustup
    export RUSTUP_HOME=/tmp/rustup
    cargo install cargo-zigbuild --locked --version 0.22.1
    cp -R /source /tmp/build
    cd /tmp/build
    bash /recipe.sh "$1" /out
  ' _ "$arch"

if [[ -n "$(find "$work" ! -type d ! -type f -print -quit)" ]]; then
  echo "build output contains a link or special file" >&2
  exit 1
fi

for role in agent server ui mcp; do
  args=()
  case "$role" in
    agent|server) args+=(--build-arg "NESSION_TERMINAL_COLS=$TERMINAL_COLS") ;;
  esac
  case "$role" in
    server) args+=(--build-arg "NESSION_TERMINAL_WEB_FONT_SIZE=$TERMINAL_FONT") ;;
    ui|mcp) args+=(--build-arg "NESSION_SOURCE_REVISION=$SOURCE_SHA") ;;
  esac
  if [[ "$role" != mcp ]]; then args+=(--build-context "web-dist=$work/web-dist"); fi
  if [[ "$role" != ui ]]; then args+=(--build-context "$role-bin=$work/$role-bin"); fi
  docker buildx build --platform "linux/$arch" --provenance=false --sbom=false \
    --output "type=oci,dest=$output/$role-$arch.tar" \
    --file "$source_dir/Dockerfile.$role.prebuilt" "${args[@]}" "$source_dir"
done
