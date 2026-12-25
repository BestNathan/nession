#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='agent-plugin-install-smoke'
GATE_NAME='Product Agent Plugin native installation'
GATE_COMMAND='bash gates/checks/agent-plugin-install-smoke.sh'
GATE_SUCCESS='native clients install the product plugin and discover its Skills'
GATE_FAILURE='native plugin installation or Skill discovery failed'
GATE_REPAIR='inspect the client version and package validation output'
GATE_OWNER='scripts/agent-plugins/native_smoke.py'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'crates/nession-agy/skills/**' 'crates/nession-agy/src/skill_assets.rs'
  'crates/nession-chrome/skills/**' 'crates/nession-chrome/src/skill_assets.rs'
  'crates/nession-coding-agent/skills/**' 'crates/nession-coding-agent/src/skill_assets.rs'
  'scripts/agent-plugins/**' 'plugins/product/nession/**' 'skills/nession/**'
  'crates/nession-claude-code/skills/**' 'crates/nession-claude-code/src/skill_assets.rs'
  'crates/nession-mcp/src/skill_assets.rs' 'crates/nession-mcp/src/skills.rs'
  'crates/nession-cli/src/skills/**' 'crates/nession-cli/src/commands/skills/**'
)
GATE_REQUIRES=('bash' 'cargo' 'curl' 'git' 'jq' 'node' 'npm' 'python3')

gate_check() {
  gate_run_invariant bash scripts/agent-plugins/run_native_ci.sh
}

gate_main "$@"
