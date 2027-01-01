#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='cross-boundary-handshake-contract-selftest'
GATE_NAME='Cross-boundary handshake contract checker selftest'
GATE_COMMAND='node scripts/cross-boundary-handshake-gate-selftest.mjs'
GATE_SUCCESS='the cross-boundary handshake checker passes compliant fixtures and rejects every known violation fixture'
GATE_FAILURE='the cross-boundary handshake checker stopped catching a version placeholder, protocol drift, fail-open mismatch, or ungated push frame violation'
GATE_REPAIR='fix scripts/cross-boundary-handshake-gate.mjs or scripts/cross-boundary-handshake-gate-selftest.mjs without weakening the invariant'
GATE_OWNER='scripts/cross-boundary-handshake-gate.mjs + scripts/cross-boundary-handshake-gate-selftest.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/cross-boundary-handshake-gate.mjs'
  'scripts/cross-boundary-handshake-gate-selftest.mjs'
)
GATE_REQUIRES=('node')

gate_check() {
  gate_require_command node "Install Node.js and rerun the gate." || return $?
  gate_run_invariant node scripts/cross-boundary-handshake-gate-selftest.mjs
}

gate_main "$@"
