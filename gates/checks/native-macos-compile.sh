#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='native-macos-compile'
GATE_NAME='Native macOS ARM64 release compilation'
GATE_COMMAND='cargo build --release --bin nession --bin nession-agent --bin nession-server'
GATE_SUCCESS='native Darwin arm64 release binaries compile cleanly'
GATE_FAILURE='native Darwin arm64 release binary compilation failed'
GATE_REPAIR='fix the macOS compilation error in the native binary crate closure and rerun this gate on Darwin arm64'
GATE_OWNER='Cargo.toml + crates/nession-{cli,agent,server}'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'Cargo.toml'
  '**/Cargo.toml'
  'Cargo.lock'
  'rust-toolchain'
  'rust-toolchain.toml'
  '.cargo/**'
  'scripts/rustc-wrapper.sh'
  'crates/nession-agent/**'
  'crates/nession-agy/**'
  'crates/nession-claude-code/**'
  'crates/nession-cli/**'
  'crates/nession-client/**'
  'crates/nession-codex/**'
  'crates/nession-coding-agent/**'
  'crates/nession-common/**'
  'crates/nession-erofs/**'
  'crates/nession-git/**'
  'crates/nession-github/**'
  'crates/nession-mcp/**'
  'crates/nession-protocol/**'
  'crates/nession-runtime/**'
  'crates/nession-sandbox/**'
  'crates/nession-server/**'
  'crates/nession-tmux/**'
  'skills/nession/**'
  'plugins/product/nession/metadata.json'
  '.github/workflows/release-production.yml'
)
GATE_REQUIRES=('cargo' 'native-macos')

gate_check() {
  if [ "$(uname -sm)" != "Darwin arm64" ]; then
    gate_runtime_error "native-macos-compile requires Darwin arm64 (got $(uname -sm))" \
      "Run this gate on a Darwin arm64 host."
    return 2
  fi
  gate_require_command cargo "Install the repository Rust toolchain and rerun the gate." || return $?
  gate_run_invariant cargo build --release --bin nession --bin nession-agent --bin nession-server
}

gate_main "$@"
