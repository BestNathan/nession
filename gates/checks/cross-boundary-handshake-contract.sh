#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='cross-boundary-handshake-contract'
GATE_NAME='Cross-boundary handshake and capability-negotiation contract'
GATE_COMMAND='node scripts/cross-boundary-handshake-gate.mjs'
GATE_SUCCESS='Chrome extension, Chrome bridge, CLI, and MCP share single-source versions, reject 0.1.0 placeholders, fail closed on mismatch, and gate optional push frames on capabilities'
GATE_FAILURE='a cross-binary handshake drifted in version/protocol constants, reintroduced a 0.1.0 placeholder, failed open on mismatch, or pushed unnegotiated frames to legacy peers'
GATE_REPAIR='align versions with Cargo.toml/web/package.json, synchronize protocol constants, restore fail-closed upgrade_required/tool_contract_incompatible checks, and gate push frames behind explicit capabilities'
GATE_OWNER='scripts/cross-boundary-handshake-gate.mjs + extensions/chrome + crates/nession-chrome-bridge + crates/nession-cli + crates/nession-mcp'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'Cargo.toml'
  'web/package.json'
  'extensions/chrome/manifest.json'
  'extensions/chrome/package.json'
  'extensions/chrome/build.mjs'
  'extensions/chrome/src/messages.ts'
  'extensions/chrome/src/background.ts'
  'extensions/chrome/src/native.ts'
  'crates/nession-chrome/src/auth.rs'
  'crates/nession-chrome-bridge/src/endpoint.rs'
  'crates/nession-chrome-bridge/src/local.rs'
  'crates/nession-cli/src/args.rs'
  'crates/nession-cli/src/main.rs'
  'crates/nession-cli/src/commands/chrome/managed/mod.rs'
  'crates/nession-mcp/src/protocol.rs'
  'crates/nession-mcp/src/service.rs'
  'crates/nession-mcp/src/remote.rs'
  'crates/nession-mcp/catalog/mcp-canonical-catalog.v1.json'
  'scripts/cross-boundary-handshake-gate.mjs'
)
GATE_REQUIRES=('node')

gate_check() {
  gate_require_command node "Install Node.js and rerun the gate." || return $?
  gate_run_invariant node scripts/cross-boundary-handshake-gate.mjs
}

gate_main "$@"
