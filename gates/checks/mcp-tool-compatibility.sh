#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='mcp-tool-compatibility'
GATE_NAME='MCP tool compatibility lifecycle'
GATE_COMMAND='node scripts/mcp-compat-gate.mjs'
GATE_SUCCESS='all live MCP tools satisfy the 2-release compatibility window, deprecation metadata, and non-business hints invariants'
GATE_FAILURE='an MCP tool was removed/retired early, lacks deprecation metadata/prefix, leaks hints into outputSchema, or violates snake_case naming'
GATE_REPAIR='update crates/nession-mcp/catalog/mcp-tool-lifecycle.v1.json and preserve deprecated aliases for 2 releases (or supply an approved security_exception reference)'
GATE_OWNER='scripts/mcp-compat-gate.mjs + crates/nession-mcp/catalog/mcp-tool-lifecycle.v1.json'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'Cargo.toml'
  'crates/nession-mcp/catalog/mcp-tool-lifecycle.v1.json'
  'crates/nession-mcp/catalog/mcp-owner-contracts.v1.json'
  'crates/nession-mcp/src/tools/**'
  'crates/nession-mcp/src/tool.rs'
  'crates/nession-protocol/src/kernel/hints.rs'
  'scripts/mcp-compat-gate.mjs'
)
GATE_REQUIRES=('node')

gate_check() {
  gate_require_command node "Install Node.js and rerun the gate." || return $?
  gate_run_invariant node scripts/mcp-compat-gate.mjs
}

gate_main "$@"
