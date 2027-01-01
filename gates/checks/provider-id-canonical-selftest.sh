#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='provider-id-canonical-selftest'
GATE_NAME='canonical provider ID checker contract'
GATE_COMMAND='node scripts/check-provider-id-canonical-selftest.mjs'
GATE_SUCCESS='the provider-id-canonical checker passes compliant fixtures and rejects every known drift violation'
GATE_FAILURE='the provider-id-canonical checker stopped catching a known claude-code literal or competing enum violation'
GATE_REPAIR='fix scripts/check-provider-id-canonical.mjs or scripts/check-provider-id-canonical-selftest.mjs without weakening the invariant'
GATE_OWNER='scripts/check-provider-id-canonical.mjs + scripts/check-provider-id-canonical-selftest.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/check-provider-id-canonical.mjs'
  'scripts/check-provider-id-canonical-selftest.mjs'
)
GATE_REQUIRES=('node')

gate_check() {
  gate_require_command node "Install Node.js to run scripts/check-provider-id-canonical-selftest.mjs." || return $?
  gate_require_path './scripts/check-provider-id-canonical.mjs' 'Restore ./scripts/check-provider-id-canonical.mjs.' || return $?
  gate_require_path './scripts/check-provider-id-canonical-selftest.mjs' 'Restore ./scripts/check-provider-id-canonical-selftest.mjs.' || return $?
  gate_run_invariant node scripts/check-provider-id-canonical-selftest.mjs
}

gate_main "$@"
