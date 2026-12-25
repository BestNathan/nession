#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='native-macos-process-stress'
GATE_NAME='Native macOS ARM64 process-discovery first-attempt repeat (30x)'
GATE_COMMAND='bash scripts/native-macos-process-stress.sh'
GATE_SUCCESS='all 30 independent first-attempt Darwin arm64 process-discovery runs passed'
GATE_FAILURE='a first-attempt macOS process-discovery run failed during the 30x stress proof'
GATE_REPAIR='diagnose the failing isolated process-discovery run in crates/nession-agent without adding retries and rerun on Darwin arm64'
GATE_OWNER='scripts/native-macos-process-stress.sh + crates/nession-agent/src/session/process_discovery.rs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'Cargo.toml'
  '**/Cargo.toml'
  'Cargo.lock'
  'rust-toolchain'
  'rust-toolchain.toml'
  '.cargo/**'
  'scripts/rustc-wrapper.sh'
  'scripts/native-macos-process-stress.sh'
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
GATE_REQUIRES=('bash' 'cargo' 'native-macos' 'tmux')

gate_check() {
  if [ "$(uname -sm)" != "Darwin arm64" ]; then
    gate_runtime_error "native-macos-process-stress requires Darwin arm64 (got $(uname -sm))" \
      "Run this gate on a Darwin arm64 host."
    return 2
  fi
  gate_require_command cargo "Install the repository Rust toolchain and rerun the gate." || return $?
  gate_require_command tmux "Install tmux and rerun the gate." || return $?
  gate_require_path "./scripts/native-macos-process-stress.sh" "Restore scripts/native-macos-process-stress.sh." || return $?
  gate_run_invariant bash scripts/native-macos-process-stress.sh
}

gate_main "$@"
