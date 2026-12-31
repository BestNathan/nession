#!/usr/bin/env bash
set -euo pipefail
GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"
GATE_ID='e2e-test-run-ingest-selftest'
GATE_NAME='e2e test run ingest selftest'
GATE_COMMAND='node scripts/e2e-test-run-ingest.mjs self-test && node scripts/e2e-push-scope-artifact.mjs self-test'
GATE_SUCCESS='canonical e2e-test-run-ingest-selftest contract passes its checks'
GATE_FAILURE='canonical e2e-test-run-ingest-selftest invariant or fixture failed'
GATE_REPAIR='fix scripts/e2e-test-run-ingest.mjs and its fixtures; do not bypass the detection'
GATE_OWNER='scripts/e2e-test-run-ingest.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'e2e/runner/e2e-full-per-id-receipt.mjs'
  'scripts/e2e-push-scope-artifact.mjs'
  'scripts/e2e-selected-run-receipt.mjs'
  'scripts/e2e-test-run-ingest.mjs'
  'scripts/issue-e2e-attempt-artifact.mjs'
  'scripts/issue-e2e-collect.mjs'
  'scripts/issue-e2e-plan.mjs'
  'scripts/run-record-index-contract.mjs'
  '.github/workflows/e2e-test-ingest.yml'
  '.github/workflows/e2e-tests.yml'
  'e2e/runner/selected-report.mjs'
  'e2e/runner/test-catalog.cjs'
  'scripts/issue-e2e-contract.mjs'
)
GATE_REQUIRES=('node')
gate_check() {
  gate_require_command node "Install Node.js to evaluate this Gate." || return $?
  gate_require_path './scripts/e2e-test-run-ingest.mjs' "Restore scripts/e2e-test-run-ingest.mjs." || return $?
  gate_require_path './scripts/issue-e2e-attempt-artifact.mjs' "Restore trusted exact-Attempt Issue E2E artifact lookup." || return $?
  gate_run_invariant node scripts/e2e-test-run-ingest.mjs self-test || return $?
  gate_run_invariant node scripts/e2e-push-scope-artifact.mjs self-test || return $?
  gate_run_invariant node scripts/issue-e2e-attempt-artifact.mjs self-test
}
gate_main "$@"
