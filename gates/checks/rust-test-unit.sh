#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='rust-test-unit'
GATE_NAME='Rust unit tests'
GATE_COMMAND='./scripts/filtered-test.sh --route unit'
GATE_SUCCESS='all Rust lib/bin unit tests in every workspace crate pass'
GATE_FAILURE='a Rust unit test failed'
GATE_REPAIR='fix the failing unit behavior/test and rerun this gate'
GATE_OWNER='scripts/rust-test-route.mjs + scripts/filtered-test.sh + Rust tests'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/repository-health-gate.sh'
  'scripts/collect-repo-health.mjs'
  'scripts/repository-health-applicability.mjs'
  'Cargo.toml'
  'Cargo.lock'
  'rust-toolchain'
  'rust-toolchain.toml'
  '.cargo/**'
  'crates/*/Cargo.toml'
  'scripts/rustc-wrapper.sh'
  'crates/**/*.rs'
  'crates/**/fixtures/**'
  'crates/*/assets/**'
  'crates/*/skills/**'
  'crates/*/catalog/**'
  'skills/nession/**'
  'plugins/product/nession/metadata.json'
  'scripts/check-coverage.sh'
  'scripts/filtered-test.sh'
  'scripts/rust-test-route.mjs'
  'scripts/rust-test-target-runner.sh'
  'scripts/test-runtime.sh'
  'scripts/tmux-run-socket.sh'
)
GATE_REQUIRES=('cargo' 'git' 'node' 'tmux')

gate_check() {
  gate_require_command cargo "Install the repository Rust toolchain and rerun the gate." || return $?
  gate_require_command node "Install Node.js; the canonical test route selects targets from workspace metadata." || return $?
  gate_require_command tmux "Install tmux; the test harness requires isolated tmux sessions." || return $?
  gate_require_path "./scripts/rust-test-route.mjs" "Restore scripts/rust-test-route.mjs." || return $?
  gate_require_path "./scripts/filtered-test.sh" "Restore scripts/filtered-test.sh." || return $?
  source "${GATE_DIR}/../../scripts/repository-health-gate.sh"
  export CARGO_INCREMENTAL="${CARGO_INCREMENTAL:-0}"
  gate_run_invariant repository_health_run "$GATE_ID" ./scripts/filtered-test.sh --route unit
}

gate_main "$@"
