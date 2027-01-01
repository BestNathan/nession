#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='provider-id-canonical'
GATE_NAME='canonical coding-agent provider ID owner'
GATE_COMMAND='node scripts/check-provider-id-canonical.mjs'
GATE_SUCCESS='all governed production crates consume CodingAgentProviderId without hardcoded claude-code routing literals or competing provider enums'
GATE_FAILURE='a hardcoded claude-code routing literal, competing provider enum, or broken canonical CodingAgentProviderId owner was detected'
GATE_REPAIR='use CodingAgentProviderId from crates/nession-protocol/src/contracts/coding_agent/provider_id.rs instead of hardcoding claude-code or defining local provider enums'
GATE_OWNER='scripts/check-provider-id-canonical.mjs + crates/nession-protocol/src/contracts/coding_agent/provider_id.rs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/check-provider-id-canonical.mjs'
  'crates/nession-protocol/src/**/*.rs'
  'crates/nession-coding-agent/src/**/*.rs'
  'crates/nession-agent/src/**/*.rs'
  'crates/nession-server/src/**/*.rs'
  'crates/nession-claude-code/src/**/*.rs'
  'crates/nession-codex/src/**/*.rs'
  'crates/nession-agy/src/**/*.rs'
  'crates/nession-client/src/**/*.rs'
)
GATE_REQUIRES=('node')

gate_check() {
  gate_require_command node "Install Node.js to run scripts/check-provider-id-canonical.mjs." || return $?
  gate_require_path './scripts/check-provider-id-canonical.mjs' 'Restore ./scripts/check-provider-id-canonical.mjs.' || return $?
  gate_run_invariant node scripts/check-provider-id-canonical.mjs
}

gate_main "$@"
