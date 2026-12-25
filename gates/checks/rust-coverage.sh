#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='rust-coverage'
GATE_NAME='Rust coverage thresholds'
GATE_COMMAND='./scripts/check-coverage.sh'
GATE_SUCCESS='all configured Rust crates meet their line coverage thresholds'
GATE_FAILURE='one or more Rust crates are below the repository coverage threshold'
GATE_REPAIR='add tests for uncovered behavior; use `cargo llvm-cov -p <crate> --html` to inspect gaps'
GATE_OWNER='scripts/check-coverage.sh'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/repository-health-gate.sh'
  'scripts/collect-repo-health.mjs'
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
  'scripts/test-runtime.sh'
  'scripts/tmux-run-socket.sh'
  'scripts/check-coverage.sh'
  'README.md'
  'scripts/install.sh'
  'deploy/entrypoint-agent.sh'
)
GATE_REQUIRES=('cargo' 'cargo-llvm-cov' 'curl' 'git' 'jq' 'node' 'tmux')

gate_check() {
  gate_require_command cargo "Install the repository Rust toolchain and rerun the gate." || return $?
  gate_require_command curl "Install curl for the installer tests run during coverage." || return $?
  gate_require_command jq "Install jq and rerun the gate." || return $?
  gate_require_command cargo-llvm-cov "Install with `cargo install cargo-llvm-cov` and add llvm-tools-preview." || return $?
  gate_require_command tmux "Install tmux; coverage executes the Rust tests." || return $?
  source "${GATE_DIR}/../../scripts/repository-health-gate.sh"
  export CARGO_INCREMENTAL="${CARGO_INCREMENTAL:-0}"
  gate_run_invariant repository_health_run "$GATE_ID" ./scripts/check-coverage.sh
}

gate_main "$@"
