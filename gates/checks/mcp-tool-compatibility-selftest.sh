#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='mcp-tool-compatibility-selftest'
GATE_NAME='MCP tool compatibility checker contract'
GATE_COMMAND='node scripts/mcp-compat-gate-selftest.mjs'
GATE_SUCCESS='the MCP compatibility checker passes compliant fixtures and rejects every known violation fixture'
GATE_FAILURE='the MCP compatibility checker stopped catching a lifecycle or hints separation violation'
GATE_REPAIR='fix scripts/mcp-compat-gate.mjs or scripts/mcp-compat-gate-selftest.mjs without weakening the invariant'
GATE_OWNER='scripts/mcp-compat-gate.mjs + scripts/mcp-compat-gate-selftest.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/mcp-compat-gate.mjs'
  'scripts/mcp-compat-gate-selftest.mjs'
)
GATE_REQUIRES=('node')

gate_check() {
  gate_require_command node "Install Node.js and rerun the gate." || return $?
  gate_run_invariant node scripts/mcp-compat-gate-selftest.mjs
}

gate_main "$@"
