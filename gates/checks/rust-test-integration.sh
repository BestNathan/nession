#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='rust-test-integration'
GATE_NAME='Rust integration tests'
GATE_COMMAND='./scripts/filtered-test.sh --route integration'
GATE_SUCCESS='all Rust integration test targets in every workspace crate pass'
GATE_FAILURE='a Rust integration test failed'
GATE_REPAIR='fix the failing integration behavior/test and rerun this gate'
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
  'README.md'
  'scripts/install.sh'
  'deploy/entrypoint-agent.sh'
)
GATE_REQUIRES=('cargo' 'curl' 'git' 'node' 'python3' 'tmux')

gate_check() {
  gate_require_command cargo "Install the repository Rust toolchain and rerun the gate." || return $?
  gate_require_command curl "Install curl for the installer integration tests." || return $?
  gate_require_command node "Install Node.js; the canonical test route selects targets from workspace metadata." || return $?
  gate_require_command python3 "Install python3 for the tmux env transport integration tests." || return $?
  gate_require_command tmux "Install tmux; the test harness requires isolated tmux sessions." || return $?
  gate_require_path "./scripts/rust-test-route.mjs" "Restore scripts/rust-test-route.mjs." || return $?
  gate_require_path "./scripts/filtered-test.sh" "Restore scripts/filtered-test.sh." || return $?
  source "${GATE_DIR}/../../scripts/repository-health-gate.sh"
  export CARGO_INCREMENTAL="${CARGO_INCREMENTAL:-0}"
  local scope_json scope_meta scope_mode scope_reason scope_empty scope_digest scope_summary pkg_csv target_csv
  scope_json="$(node "${GATE_DIR}/../lib/scope.mjs" resolve --gate "$GATE_ID" --repo-root "$PWD")" || return $?
  scope_meta="$(node -e 'const s=JSON.parse(process.argv[1]); console.log([s.mode,s.reason,String(!!s.empty),s.scopeDigest||"",s.summary||"",(s.packages||[]).join(","),(s.targets||[]).join(",")].join("\t"));' "$scope_json")" || return $?
  IFS=$'\t' read -r scope_mode scope_reason scope_empty scope_digest scope_summary pkg_csv target_csv <<< "$scope_meta"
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
    if [ -n "$target_csv" ]; then
      gate_run_invariant repository_health_run "$GATE_ID" ./scripts/filtered-test.sh --route integration --targets "$target_csv"
    else
      gate_run_invariant repository_health_run "$GATE_ID" ./scripts/filtered-test.sh --route integration --packages "$pkg_csv"
    fi
  else
    gate_run_invariant repository_health_run "$GATE_ID" ./scripts/filtered-test.sh --route integration
  fi
}

gate_main "$@"
