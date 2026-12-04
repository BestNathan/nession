#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='protocol-integrity'
GATE_NAME='Protocol integrity'
GATE_COMMAND='node scripts/protocol-gate.mjs'
GATE_SUCCESS='all referenced protocol wires have valid producers/consumers, advertised units have callers, and Nession-owned transport fields are snake_case'
GATE_FAILURE='a protocol wire/unit is malformed, unowned, unanswered, unsent, or a Nession-owned transport field is not snake_case'
GATE_REPAIR='fix the canonical protocol owner/call site; do not suppress or shadow the finding'
GATE_OWNER='scripts/protocol-gate.mjs + crates/nession-protocol + protocol consumers'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'crates/**/*.rs'
  'crates/**/*.ts'
  'crates/**/*.tsx'
  'web/src/**'
  'scripts/protocol-gate.mjs'
)
GATE_REQUIRES=('node')

gate_check() {
  gate_require_command node "Install Node.js and rerun the gate." || return $?
  gate_run_invariant node scripts/protocol-gate.mjs
}

gate_main "$@"
