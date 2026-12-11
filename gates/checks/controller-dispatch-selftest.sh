#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='controller-dispatch-selftest'
GATE_NAME='Trusted controller dispatch authority and key-separation negatives'
GATE_COMMAND='node scripts/lib/agent/orchestration/controller-dispatch-selftest.mjs'
GATE_SUCCESS='trusted controller dispatch authority negative fixtures passed'
GATE_FAILURE='controller dispatch authority or key-separation contract failed'
GATE_REPAIR='repair the controller dispatch authority invariant in scripts/lib/agent/orchestration and rerun this gate'
GATE_OWNER='scripts/lib/agent/orchestration/controller-dispatch-selftest.mjs'
GATE_MATCH_MODE='loose'
GATE_INPUTS=(
  '.github/workflows/**'
  '.github/actions/**'
  'scripts/lib/agent/orchestration/**'
  'scripts/lib/agent/store/**'
)
GATE_REQUIRES=('node')

gate_check() {
  gate_require_command node "Install Node.js and rerun the gate." || return $?
  gate_require_path "./scripts/lib/agent/orchestration/controller-dispatch-selftest.mjs" \
    "Restore scripts/lib/agent/orchestration/controller-dispatch-selftest.mjs." || return $?
  gate_run_invariant node scripts/lib/agent/orchestration/controller-dispatch-selftest.mjs
}

gate_main "$@"
