#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='controller-bug-dispatch-selftest'
GATE_NAME='Authenticated bug dispatch controller negative fixtures'
GATE_COMMAND='node scripts/lib/agent/orchestration/controller-bug-dispatch-selftest.mjs'
GATE_SUCCESS='authenticated bug dispatch negative fixtures passed'
GATE_FAILURE='controller bug dispatch contract failed'
GATE_REPAIR='repair bug dispatch verification in scripts/lib/agent/orchestration and rerun this gate'
GATE_OWNER='scripts/lib/agent/orchestration/controller-bug-dispatch-selftest.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  '.github/workflows/**'
  '.github/actions/**'
  'scripts/lib/agent/orchestration/**'
  'scripts/lib/agent/store/**'
  'scripts/collect-repo-health.mjs'
  'scripts/e2e-full-applicability.mjs'
  'scripts/generate-repo-metrics.mjs'
  'scripts/lib/agent/**'
  'scripts/protocol-gate.mjs'
  'scripts/repository-analytics/**'
  'scripts/repository-health-applicability.mjs'
  'scripts/run-store-cas-push.mjs'
  'scripts/run-store-integrity.mjs'
  'scripts/run-store-receipt-verify.mjs'
)
GATE_REQUIRES=('node')

gate_check() {
  gate_require_command node "Install Node.js and rerun the gate." || return $?
  gate_require_path "./scripts/lib/agent/orchestration/controller-bug-dispatch-selftest.mjs" \
    "Restore scripts/lib/agent/orchestration/controller-bug-dispatch-selftest.mjs." || return $?
  gate_run_invariant node scripts/lib/agent/orchestration/controller-bug-dispatch-selftest.mjs
}

gate_main "$@"
