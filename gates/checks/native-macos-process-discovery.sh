#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='native-macos-process-discovery'
GATE_NAME='Native macOS ARM64 process-discovery regression (release)'
GATE_COMMAND='cargo test --release -p nession-agent --lib session::process_discovery:: -- --test-threads=1'
GATE_SUCCESS='native Darwin arm64 release process-discovery tests pass'
GATE_FAILURE='a native macOS release process-discovery test failed'
GATE_REPAIR='fix the macOS process-discovery implementation or test in crates/nession-agent and rerun this gate on Darwin arm64'
GATE_OWNER='crates/nession-agent/src/session/process_discovery.rs'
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
)
GATE_REQUIRES=('cargo' 'native-macos' 'tmux')

gate_check() {
  if [ "$(uname -sm)" != "Darwin arm64" ]; then
    gate_runtime_error "native-macos-process-discovery requires Darwin arm64 (got $(uname -sm))" \
      "Run this gate on a Darwin arm64 host."
    return 2
  fi
  gate_require_command cargo "Install the repository Rust toolchain and rerun the gate." || return $?
  gate_require_command tmux "Install tmux and rerun the gate." || return $?
  gate_run_invariant cargo test --release -p nession-agent --lib session::process_discovery:: -- --test-threads=1
}

gate_main "$@"
