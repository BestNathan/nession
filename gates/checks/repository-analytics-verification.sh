#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='repository-analytics-verification'
GATE_NAME='Independent repository analytics LOC comparison (pinned cloc/scc)'
GATE_COMMAND='bash scripts/repository-analytics/check-verification.sh'
GATE_SUCCESS='repository analytics matches independent pinned cloc/scc comparison'
GATE_FAILURE='repository analytics independent LOC verification reported unresolved differences or failed'
GATE_REPAIR='inspect the unresolved LOC differences from scripts/repository-analytics/verify-real.mjs and fix the parser or rule owner'
GATE_OWNER='scripts/repository-analytics/verify-real.mjs + scripts/repository-analytics/check-verification.sh'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/repository-analytics/**'
  '.github/workflows/metrics-repository-analytics.yml'
)
GATE_REQUIRES=('analytics-deps' 'analytics-tools' 'bash' 'git' 'node')

gate_check() {
  gate_require_command git "Install git and rerun the gate." || return $?
  gate_require_command node "Install Node.js and rerun the gate." || return $?
  gate_require_command cloc "Install pinned cloc on PATH and rerun the gate." || return $?
  gate_require_command scc "Install pinned scc on PATH and rerun the gate." || return $?
  gate_require_path "./scripts/repository-analytics/parser-deps/node_modules" \
    "Run npm ci --ignore-scripts --prefix scripts/repository-analytics/parser-deps before this gate." || return $?
  gate_require_path "./scripts/repository-analytics/check-verification.sh" \
    "Restore scripts/repository-analytics/check-verification.sh." || return $?
  gate_run_invariant bash scripts/repository-analytics/check-verification.sh
}

gate_main "$@"
