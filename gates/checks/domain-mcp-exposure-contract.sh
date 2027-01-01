#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='domain-mcp-exposure-contract'
GATE_NAME='Server Domain-to-MCP exposure ledger'
GATE_COMMAND='node scripts/domain-mcp-exposure-gate.mjs'
GATE_SUCCESS='every Server protocol domain and extension owner is explicitly classified in domain-mcp-exposure.v1.json with zero dangling MCP tool names'
GATE_FAILURE='a Server domain is unregistered, an MCP tool name is dangling or unattributed, or an omitted/planned domain lacks rationale or tracking issue refs'
GATE_REPAIR='update crates/nession-mcp/catalog/domain-mcp-exposure.v1.json to match server_routes!, mcp-owner-contracts.v1.json, and mcp-canonical-catalog.v1.json with explicit rationale or #<issue> refs'
GATE_OWNER='scripts/domain-mcp-exposure-gate.mjs + crates/nession-mcp/catalog/domain-mcp-exposure.v1.json'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'crates/nession-mcp/catalog/domain-mcp-exposure.v1.json'
  'crates/nession-mcp/catalog/mcp-owner-contracts.v1.json'
  'crates/nession-mcp/catalog/mcp-canonical-catalog.v1.json'
  'crates/nession-server/src/server/handler/routes.rs'
  'crates/nession-server/src/server/handler/**'
  'scripts/domain-mcp-exposure-gate.mjs'
)
GATE_REQUIRES=('node')

gate_check() {
  gate_require_command node "Install Node.js and rerun the gate." || return $?
  gate_run_invariant node scripts/domain-mcp-exposure-gate.mjs
}

gate_main "$@"
