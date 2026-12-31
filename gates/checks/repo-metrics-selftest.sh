#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='repo-metrics-selftest'
GATE_NAME='Repository metrics generator contract'
GATE_COMMAND='node scripts/generate-repo-metrics.mjs --self-test && node --test scripts/repository-analytics/*.test.mjs'
GATE_SUCCESS='repository metrics generator self-tests pass'
GATE_FAILURE='repository metrics generation no longer satisfies its self-test contract'
GATE_REPAIR='fix the generator/fixture before publishing repository metrics'
GATE_OWNER='scripts/generate-repo-metrics.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/generate-repo-metrics.mjs'
  'scripts/collect-repo-health.mjs'
  'scripts/repository-health-applicability.mjs'
  'scripts/repository-analytics/**'
  'pages/scripts/**'
  'gates/lib/**'
  'scripts/repository-analytics/*.test.mjs'
  'scripts/e2e-full-applicability.mjs'
  'scripts/run-store-cas-push.mjs'
  'scripts/run-store-integrity.mjs'
  'scripts/run-store-receipt-verify.mjs'
)
GATE_REQUIRES=('git' 'node')

gate_check() {
  gate_require_command node "Install Node.js and rerun the gate." || return $?
  gate_require_command git "Install Git and rerun the gate." || return $?
  gate_run_invariant node scripts/generate-repo-metrics.mjs --self-test || return $?
  gate_run_invariant node --test scripts/repository-analytics/*.test.mjs
}

gate_main "$@"
