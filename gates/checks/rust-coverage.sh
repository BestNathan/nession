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
  local scope_mode="full" scope_reason="no-scope" scope_empty="false" scope_digest="" scope_summary="full"
  local -a cov_crates=()
  if command -v node >/dev/null 2>&1; then
    local scope_json scope_meta
    scope_json="$(node "${GATE_DIR}/../lib/scope.mjs" resolve --gate "$GATE_ID" --repo-root "$PWD")" || return $?
    scope_meta="$(node -e 'const s=JSON.parse(process.argv[1]); console.log([s.mode,s.reason,String(!!s.empty),s.scopeDigest||"",s.summary||""].join("\t"));' "$scope_json")" || return $?
    IFS=$'\t' read -r scope_mode scope_reason scope_empty scope_digest scope_summary <<< "$scope_meta"
    if [ "$scope_mode" = "scoped" ] && [ "$scope_empty" != "true" ]; then
      local crate
      while IFS= read -r crate; do
        [ -n "$crate" ] && cov_crates[${#cov_crates[@]}]="$crate"
      done < <(node -e 'const s=JSON.parse(process.argv[1]); for (const c of s.packages||[]) console.log(c);' "$scope_json")
    fi
  fi
  export NESSION_HEALTH_EXECUTION_SCOPE="$scope_mode"
  export NESSION_HEALTH_SCOPE_DIGEST="$scope_digest"
  export NESSION_HEALTH_SCOPE_SUMMARY="$scope_summary"
  if [ "$scope_mode" = "scoped" ]; then
    if [ "$scope_empty" = "true" ] || [ "${#cov_crates[@]}" -eq 0 ]; then
      printf 'GATE_SCOPE_RECEIPT_V1 {"gateId":"%s","mode":"scoped","status":"scoped_no_threshold_crates","reason":"%s","scopeDigest":"%s"}\n' "$GATE_ID" "$scope_reason" "$scope_digest"
      repository_health_emit_empty "$GATE_ID"
      return 0
    fi
    printf 'GATE_SCOPE_RECEIPT_V1 {"gateId":"%s","mode":"scoped","status":"running","reason":"%s","scopeDigest":"%s","summary":"%s"}\n' "$GATE_ID" "$scope_reason" "$scope_digest" "$scope_summary"
    gate_run_invariant repository_health_run "$GATE_ID" ./scripts/check-coverage.sh "${cov_crates[@]}"
  else
    gate_run_invariant repository_health_run "$GATE_ID" ./scripts/check-coverage.sh
  fi
}

gate_main "$@"
