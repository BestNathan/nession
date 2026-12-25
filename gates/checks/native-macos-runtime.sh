#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='native-macos-runtime'
GATE_NAME='Native macOS ARM64 release-mode CLI/Agent/Server/tmux runtime fixture'
GATE_COMMAND='bash scripts/native-macos-runtime-gate.sh'
GATE_SUCCESS='all three isolated Darwin arm64 release runtime scenarios passed'
GATE_FAILURE='native macOS release-mode runtime fixture failed'
GATE_REPAIR='inspect /tmp/nession-native-* logs and crash reports, fix the runtime defect and rerun on Darwin arm64'
GATE_OWNER='scripts/native-macos-runtime-gate.sh + scripts/native-macos-runtime-check.sh'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'Cargo.toml'
  '**/Cargo.toml'
  'Cargo.lock'
  'rust-toolchain'
  'rust-toolchain.toml'
  '.cargo/**'
  'scripts/rustc-wrapper.sh'
  'scripts/native-macos-runtime-gate.sh'
  'scripts/native-macos-runtime-check.sh'
  'scripts/lib/native-macos-runtime-driver.mjs'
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
GATE_REQUIRES=('bash' 'cargo' 'native-macos' 'node' 'tmux')

gate_check() {
  if [ "$(uname -sm)" != "Darwin arm64" ]; then
    gate_runtime_error "native-macos-runtime requires Darwin arm64 (got $(uname -sm))" \
      "Run this gate on a Darwin arm64 host."
    return 2
  fi
  gate_require_command cargo "Install the repository Rust toolchain and rerun the gate." || return $?
  gate_require_command node "Install Node.js >= 22 and rerun the gate." || return $?
  gate_require_command tmux "Install tmux and rerun the gate." || return $?
  gate_require_path "./scripts/native-macos-runtime-gate.sh" "Restore scripts/native-macos-runtime-gate.sh." || return $?
  gate_require_path "./scripts/native-macos-runtime-check.sh" "Restore scripts/native-macos-runtime-check.sh." || return $?
  gate_require_path "./scripts/lib/native-macos-runtime-driver.mjs" "Restore scripts/lib/native-macos-runtime-driver.mjs." || return $?
  gate_run_invariant bash scripts/native-macos-runtime-gate.sh
}

gate_main "$@"
