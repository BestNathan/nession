#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='dispatch-intent-selftest'
GATE_NAME='Write-ahead Outbox dispatch intent and Store CAS recovery negatives'
GATE_COMMAND='node scripts/lib/agent/orchestration/dispatch-intent-selftest.mjs'
GATE_SUCCESS='Outbox dispatch intent and Store CAS recovery negative fixtures passed'
GATE_FAILURE='Outbox dispatch intent or Store CAS recovery contract failed'
GATE_REPAIR='repair the dispatch intent/Store CAS contract in scripts/lib/agent/orchestration and rerun this gate'
GATE_OWNER='scripts/lib/agent/orchestration/dispatch-intent-selftest.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  '.github/workflows/**'
  '.github/actions/**'
  'automation/agents/registry.json'
  'scripts/lib/agent/orchestration/**'
  'scripts/lib/agent/store/**'
  'scripts/run-store-cas-push.mjs'
  'scripts/collect-repo-health.mjs'
  'scripts/e2e-full-applicability.mjs'
  'scripts/generate-repo-metrics.mjs'
  'scripts/lib/agent/**'
  'scripts/protocol-gate.mjs'
  'scripts/repository-analytics/**'
  'scripts/repository-health-applicability.mjs'
  'scripts/run-store-integrity.mjs'
  'scripts/run-store-receipt-verify.mjs'
)
GATE_REQUIRES=('git' 'node')

gate_check() {
  gate_require_command git "Install git and rerun the gate." || return $?
  gate_require_command node "Install Node.js and rerun the gate." || return $?
  gate_require_path "./scripts/lib/agent/orchestration/dispatch-intent-selftest.mjs" \
    "Restore scripts/lib/agent/orchestration/dispatch-intent-selftest.mjs." || return $?
  gate_run_invariant node scripts/lib/agent/orchestration/dispatch-intent-selftest.mjs
}

gate_main "$@"
