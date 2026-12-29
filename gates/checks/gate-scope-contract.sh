#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='gate-scope-contract'
GATE_NAME='Gate execution scope contract'
GATE_COMMAND='node --test gates/lib/scope-selftest.mjs'
GATE_SUCCESS='unified execution scope planning, verification, Web static graph and Rust closure invariants hold'
GATE_FAILURE='execution scope planning, fail-closed verification, or domain scoping failed a deterministic invariant'
GATE_REPAIR='fix the scope planner/verifier in gates/lib/scope*.mjs without weakening fail-closed fallbacks'
GATE_OWNER='gates/lib/scope.mjs + gates/lib/scope-web.mjs + gates/lib/scope-rust.mjs + gates/lib/scope-e2e.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'gates/lib/scope.mjs'
  'gates/lib/scope-web.mjs'
  'gates/lib/scope-rust.mjs'
  'gates/lib/scope-e2e.mjs'
  'gates/lib/scope-selftest.mjs'
  'scripts/e2e-full-applicability.mjs'
  'e2e/runner/test-catalog.cjs'
  'scripts/rust-test-route.mjs'
  'scripts/check-coverage.sh'
  'web/vite.config.ts'
  'web/tsconfig.json'
)
GATE_REQUIRES=('git' 'node')

gate_check() {
  gate_require_command node "Install Node.js to execute execution scope contract tests." || return $?
  gate_require_command git "Install Git to execute execution scope contract tests." || return $?
  gate_run_invariant node --test gates/lib/scope-selftest.mjs
}

gate_main "$@"
