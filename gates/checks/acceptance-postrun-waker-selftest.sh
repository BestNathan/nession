#!/usr/bin/env bash
set -euo pipefail
GATE_DIR="$(cd "$(dirname "$0")" && pwd -P)"
source "$GATE_DIR/../lib/common.sh"
GATE_ID='acceptance-postrun-waker-selftest'
GATE_NAME='Post-run E2E wake source authentication and replay contract'
GATE_COMMAND='node scripts/acceptance-postrun-waker-selftest.mjs'
GATE_SUCCESS='canonical Waker jq identity/auth, negative events, git ancestry, and shared Agent updater fixtures pass'
GATE_FAILURE='post-run E2E completion wake trusts an unverified source or breaks existing trigger invariants'
GATE_REPAIR='repair the exact production Waker auth policy and its fixtures without weakening SHA/run/attempt/ancestry checks'
GATE_OWNER='scripts/acceptance-postrun-waker-selftest.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  '.github/workflows/acceptance-postrun-waker.yml'
  'scripts/acceptance-dependency-state.mjs'
  'scripts/acceptance-postrun-waker-selftest.mjs'
  'scripts/issue-e2e-closure-wake.mjs'
  'scripts/run-store-receipt-live.mjs'
  'scripts/issue-e2e-contract.mjs'
  'scripts/issue-e2e-projection-receipt.mjs'
  'scripts/issue-e2e-reconcile.mjs'
  'scripts/repository-analytics/canonical.mjs'
  'scripts/repository-analytics/git-stats.mjs'
  'scripts/repository-analytics/history.mjs'
  'scripts/repository-analytics/inventory.mjs'
  'scripts/repository-analytics/line-map.mjs'
  'scripts/repository-analytics/record.mjs'
  'scripts/repository-analytics/semantic.mjs'
  'scripts/repository-analytics/series.mjs'
  'scripts/repository-analytics/snapshot.mjs'
  'scripts/repository-analytics/tree-parser.mjs'
  'scripts/run-store-integrity.mjs'
  'scripts/run-store-receipt-verify.mjs'
)
GATE_REQUIRES=('git' 'jq' 'node')
gate_check() {
  gate_require_command node "Install Node.js to verify Acceptance Waker." || return $?
  gate_require_command git "Install Git to verify SHA ancestry." || return $?
  gate_require_command jq "Install jq to execute the production Waker policy." || return $?
  gate_require_path './scripts/acceptance-postrun-waker-selftest.mjs' "Restore the Waker selftest." || return $?
  gate_require_path './.github/workflows/acceptance-postrun-waker.yml' "Restore the trusted Waker workflow." || return $?
  gate_run_invariant node scripts/acceptance-postrun-waker-selftest.mjs || return $?
  gate_run_invariant node scripts/acceptance-dependency-state.mjs self-test
}
gate_main "$@"
