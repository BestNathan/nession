#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='mcp-tool-compatibility'
GATE_NAME='MCP tool compatibility lifecycle'
GATE_COMMAND='node scripts/mcp-compat-gate.mjs'
GATE_SUCCESS='all 64 live MCP tools satisfy SSOT catalog parity, strict connector schema compatibility, complete parameter documentation, 2-release deprecation lifecycle, non-business hints separation, and Skills zero-drift alignment'
GATE_FAILURE='an MCP tool was removed/retired early, is overdue for removal, drifts from mcp-canonical-catalog.v1.json, violates strict connector schema rules, has undocumented properties, leaks hints into outputSchema, violates snake_case naming, or drifts from Skills'
GATE_REPAIR='regenerate crates/nession-mcp/catalog/mcp-owner-contracts.v1.json and mcp-canonical-catalog.v1.json via nession-mcp-inventory / nession-mcp-schema, update mcp-tool-lifecycle.v1.json, and align Skills without weakening invariants'
GATE_OWNER='scripts/mcp-compat-gate.mjs + crates/nession-mcp/catalog/mcp-tool-lifecycle.v1.json + crates/nession-mcp/catalog/mcp-canonical-catalog.v1.json'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'Cargo.toml'
  'crates/nession-mcp/catalog/mcp-tool-lifecycle.v1.json'
  'crates/nession-mcp/catalog/mcp-owner-contracts.v1.json'
  'crates/nession-mcp/catalog/mcp-canonical-catalog.v1.json'
  'crates/nession-mcp/src/schema_normalize.rs'
  'crates/nession-mcp/src/contract_metadata.rs'
  'crates/nession-mcp/src/tools/**'
  'crates/nession-mcp/src/tool.rs'
  'crates/nession-protocol/src/kernel/hints.rs'
  'skills/nession/**'
  'crates/nession-agy/skills/**'
  'crates/nession-chrome/skills/**'
  'crates/nession-claude-code/skills/**'
  'crates/nession-coding-agent/skills/**'
  'scripts/mcp-compat-gate.mjs'
)
GATE_REQUIRES=('node')

gate_check() {
  gate_require_command node "Install Node.js and rerun the gate." || return $?
  gate_run_invariant node scripts/mcp-compat-gate.mjs
}

gate_main "$@"
