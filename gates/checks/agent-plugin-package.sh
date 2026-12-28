#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='agent-plugin-package'
GATE_NAME='Product Agent Plugin distribution contract'
GATE_COMMAND='python3 -B scripts/agent-plugins/test_packages.py'
GATE_SUCCESS='verified repeatable product packages and append-only Git distribution'
GATE_FAILURE='product plugin package, parity or publication contract failed'
GATE_REPAIR='repair the approved Skill owner, product manifest or publisher and rerun the Gate'
GATE_OWNER='scripts/agent-plugins'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'crates/nession-agy/skills/**' 'crates/nession-agy/src/skill_assets.rs'
  'crates/nession-chrome/skills/**' 'crates/nession-chrome/src/skill_assets.rs'
  'crates/nession-coding-agent/skills/**' 'crates/nession-coding-agent/src/skill_assets.rs'
  'scripts/agent-plugins/**'
  'plugins/product/nession/**'
  'skills/nession/**'
  'crates/nession-claude-code/**'
  'crates/nession-mcp/**'
  'crates/nession-protocol/src/contracts/mcp/**'
  'Cargo.toml' 'Cargo.lock' 'web/package.json' 'web/package-lock.json' 'web/pnpm-lock.yaml'
  'package.json' 'pnpm-lock.yaml' 'pnpm-workspace.yaml' '.pnpmfile.cjs'
  'rust-toolchain.toml' '.cargo/**'
  '.github/workflows/release-production.yml'
  '.github/workflows/release-agent-plugins.yml'
)
GATE_REQUIRES=('cargo' 'git' 'node' 'python3')

gate_check() {
  gate_require_command cargo "Install the repository Rust toolchain." || return $?
  gate_require_command python3 "Install Python 3 and rerun the Gate." || return $?
  gate_run_invariant python3 -B scripts/agent-plugins/test_packages.py
}

gate_main "$@"
