#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='controller-request-selftest'
GATE_NAME='Controller command, artifact and Store request negative fixtures'
GATE_COMMAND='node scripts/lib/agent/orchestration/controller-request-selftest.mjs'
GATE_SUCCESS='controller command and artifact request negative fixtures passed'
GATE_FAILURE='controller request verification contract failed'
GATE_REPAIR='repair controller request validation in scripts/lib/agent/orchestration and rerun this gate'
GATE_OWNER='scripts/lib/agent/orchestration/controller-request-selftest.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  '.github/workflows/**'
  '.github/actions/**'
  'automation/agents/registry.json'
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
GATE_REQUIRES=('node' 'python3')

gate_check() {
  gate_require_command node "Install Node.js and rerun the gate." || return $?
  gate_require_command python3 "Install python3 and rerun the gate." || return $?
  gate_require_path "./scripts/lib/agent/orchestration/controller-request-selftest.mjs" \
    "Restore scripts/lib/agent/orchestration/controller-request-selftest.mjs." || return $?
  gate_run_invariant node scripts/lib/agent/orchestration/controller-request-selftest.mjs
}

gate_main "$@"
