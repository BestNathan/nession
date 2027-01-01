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
  'crates/nession-agent/config.example.toml'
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
  if [ "${CI:-}" = "true" ] && [ -z "${CARGO_INCREMENTAL:-}" ]; then
    export CARGO_INCREMENTAL=0
  fi
  local scope_tsv scope_key scope_val scope_mode="full" scope_reason="no-scope" scope_empty="false" scope_digest="" scope_summary="full" pkg_csv=""
  scope_tsv="$(node "${GATE_DIR}/../lib/scope.mjs" resolve --gate "$GATE_ID" --repo-root "$PWD" --format=tsv)" || return $?
  while IFS=$'\t' read -r scope_key scope_val || [ -n "$scope_key" ]; do
    case "$scope_key" in
      mode) scope_mode="$scope_val" ;;
      reason) scope_reason="$scope_val" ;;
      empty) scope_empty="$scope_val" ;;
      scopeDigest) scope_digest="$scope_val" ;;
      summary) scope_summary="$scope_val" ;;
      package) [ -n "$scope_val" ] && pkg_csv="${pkg_csv:+${pkg_csv},}${scope_val}" ;;
    esac
  done <<< "$scope_tsv"
  export NESSION_HEALTH_EXECUTION_SCOPE="$scope_mode"
  export NESSION_HEALTH_SCOPE_DIGEST="$scope_digest"
  export NESSION_HEALTH_SCOPE_SUMMARY="$scope_summary"
  if [ "$scope_mode" = "scoped" ]; then
    if [ "$scope_empty" = "true" ]; then
      printf 'GATE_SCOPE_RECEIPT_V1 {"gateId":"%s","mode":"scoped","status":"scoped_empty","reason":"%s","scopeDigest":"%s"}\n' "$GATE_ID" "$scope_reason" "$scope_digest"
      repository_health_emit_empty "$GATE_ID"
      return 0
    fi
    printf 'GATE_SCOPE_RECEIPT_V1 {"gateId":"%s","mode":"scoped","status":"running","reason":"%s","scopeDigest":"%s","summary":"%s"}\n' "$GATE_ID" "$scope_reason" "$scope_digest" "$scope_summary"
    gate_run_invariant repository_health_run "$GATE_ID" ./scripts/filtered-test.sh --route unit --packages "$pkg_csv"
  else
    gate_run_invariant repository_health_run "$GATE_ID" ./scripts/filtered-test.sh --route unit
  fi
}

gate_main "$@"
