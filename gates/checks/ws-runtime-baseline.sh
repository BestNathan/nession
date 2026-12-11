#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='ws-runtime-baseline'
GATE_NAME='WebSocket runtime baseline regression and JSON report contract'
GATE_COMMAND='bash scripts/check-ws-runtime-baseline.sh'
GATE_SUCCESS='nession-runtime WebSocket baseline test passed and emitted valid JSON report'
GATE_FAILURE='WebSocket runtime baseline test failed or omitted target/ws-runtime-baseline.json'
GATE_REPAIR='fix the regression in crates/nession-runtime and rerun this gate'
GATE_OWNER='crates/nession-runtime/tests/ws_runtime_baseline.rs + scripts/check-ws-runtime-baseline.sh'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'Cargo.toml'
  '**/Cargo.toml'
  'Cargo.lock'
  'rust-toolchain'
  'rust-toolchain.toml'
  '.cargo/**'
  'scripts/rustc-wrapper.sh'
  'scripts/check-ws-runtime-baseline.sh'
  'crates/nession-runtime/**'
)
GATE_REQUIRES=('bash' 'cargo' 'node')

gate_check() {
  gate_require_command cargo "Install the repository Rust toolchain and rerun the gate." || return $?
  gate_require_command node "Install Node.js and rerun the gate." || return $?
  gate_require_path "./scripts/check-ws-runtime-baseline.sh" "Restore scripts/check-ws-runtime-baseline.sh." || return $?
  gate_run_invariant bash scripts/check-ws-runtime-baseline.sh
}

gate_main "$@"
