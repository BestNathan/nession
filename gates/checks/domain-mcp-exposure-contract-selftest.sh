#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='domain-mcp-exposure-contract-selftest'
GATE_NAME='Server Domain-to-MCP exposure ledger checker contract'
GATE_COMMAND='node scripts/domain-mcp-exposure-gate-selftest.mjs'
GATE_SUCCESS='the domain-to-MCP exposure checker passes compliant fixtures and rejects every known violation fixture'
GATE_FAILURE='the domain-to-MCP exposure checker stopped catching an unregistered domain, dangling tool, or missing rationale/issue reference'
GATE_REPAIR='fix scripts/domain-mcp-exposure-gate.mjs or scripts/domain-mcp-exposure-gate-selftest.mjs without weakening the invariant'
GATE_OWNER='scripts/domain-mcp-exposure-gate.mjs + scripts/domain-mcp-exposure-gate-selftest.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/domain-mcp-exposure-gate.mjs'
  'scripts/domain-mcp-exposure-gate-selftest.mjs'
)
GATE_REQUIRES=('node')

gate_check() {
  gate_require_command node "Install Node.js and rerun the gate." || return $?
  gate_run_invariant node scripts/domain-mcp-exposure-gate-selftest.mjs
}

gate_main "$@"
