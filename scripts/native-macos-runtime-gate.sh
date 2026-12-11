#!/usr/bin/env bash
# #4584 / #5230: Native macOS ARM64 release-mode runtime qualification gate.
# Ensures exact-source release binaries exist (reusing only when an exact-source
# stamp matches HEAD, clean tree, arch and toolchain; otherwise building fresh)
# before running scripts/native-macos-runtime-check.sh.
set -euo pipefail

if [ "$(uname -sm)" != "Darwin arm64" ]; then
  echo "native-macos-runtime-gate: requires Darwin arm64 (got $(uname -sm))" >&2
  exit 2
fi
command -v cargo >/dev/null 2>&1 || { echo "native-macos-runtime-gate: cargo is required" >&2; exit 2; }
command -v node >/dev/null 2>&1 || { echo "native-macos-runtime-gate: node is required" >&2; exit 2; }
command -v tmux >/dev/null 2>&1 || { echo "native-macos-runtime-gate: tmux is required" >&2; exit 2; }

echo "uname: $(uname -srm)"
echo "rustc: $(rustc --version)"

BIN_DIR="${NESSION_NATIVE_RELEASE_BIN_DIR:-target/release}"
STAMP_FILE="${BIN_DIR}/.nession-native-build-stamp"

can_reuse_exact_build() {
  local head_sha expected_stamp actual_stamp bin
  [ -f "$STAMP_FILE" ] || return 1
  for bin in nession nession-agent nession-server; do
    [ -x "${BIN_DIR}/${bin}" ] || return 1
  done
  head_sha="$(git rev-parse HEAD 2>/dev/null || true)"
  [ -n "$head_sha" ] || return 1
  [ -z "$(git status --porcelain --untracked-files=no 2>/dev/null || true)" ] || return 1
  expected_stamp="${head_sha}|$(uname -sm)|$(rustc --version)|release|nession,nession-agent,nession-server"
  actual_stamp="$(cat "$STAMP_FILE" 2>/dev/null || true)"
  [ "$actual_stamp" = "$expected_stamp" ]
}

if ! can_reuse_exact_build; then
  cargo build --release --bin nession --bin nession-agent --bin nession-server
  BIN_DIR="target/release"
  if head_sha="$(git rev-parse HEAD 2>/dev/null)" && [ -z "$(git status --porcelain --untracked-files=no 2>/dev/null || true)" ]; then
    printf '%s|%s|%s|release|nession,nession-agent,nession-server\n' \
      "$head_sha" "$(uname -sm)" "$(rustc --version)" > "${BIN_DIR}/.nession-native-build-stamp"
  fi
fi

exec ./scripts/native-macos-runtime-check.sh "$BIN_DIR"
