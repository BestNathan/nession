#!/usr/bin/env bash
set -euo pipefail
GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"
GATE_ID='e2e-run-ingest-selftest'
GATE_NAME='e2e run ingest selftest'
GATE_COMMAND='node scripts/e2e-run-ingest.mjs self-test'
GATE_SUCCESS='canonical e2e-run-ingest-selftest contract passes its checks'
GATE_FAILURE='canonical e2e-run-ingest-selftest invariant or fixture failed'
GATE_REPAIR='fix scripts/e2e-run-ingest.mjs and its fixtures; do not bypass the detection'
GATE_OWNER='scripts/e2e-run-ingest.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/e2e-run-ingest.mjs'
  'scripts/run-record-artifact-evidence.mjs'
  'scripts/run-record-index-contract.mjs'
  '.github/workflows/e2e-scenario-ingest.yml'
  '.github/workflows/e2e-scenario-smoke.yml'
)
GATE_REQUIRES=('node')
gate_check() {
  gate_require_command node "Install Node.js to evaluate this Gate." || return $?
  gate_require_path './scripts/e2e-run-ingest.mjs' "Restore scripts/e2e-run-ingest.mjs." || return $?
  gate_run_invariant node scripts/e2e-run-ingest.mjs self-test
}
gate_main "$@"
