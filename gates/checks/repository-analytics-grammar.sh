#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='repository-analytics-grammar'
GATE_NAME='Locked native repository analytics tree-sitter grammar checks'
GATE_COMMAND='node --test scripts/repository-analytics/native-parser-check.mjs'
GATE_SUCCESS='locked native repository analytics grammars parse all fixtures'
GATE_FAILURE='native repository analytics grammar check failed'
GATE_REPAIR='install locked parser-deps via npm ci --ignore-scripts --prefix scripts/repository-analytics/parser-deps and fix grammar/parser mismatches'
GATE_OWNER='scripts/repository-analytics/native-parser-check.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/repository-analytics/**'
  '.github/workflows/metrics-repository-analytics.yml'
)
GATE_REQUIRES=('analytics-deps' 'node')

gate_check() {
  gate_require_command node "Install Node.js and rerun the gate." || return $?
  gate_require_path "./scripts/repository-analytics/parser-deps/node_modules" \
    "Run npm ci --ignore-scripts --prefix scripts/repository-analytics/parser-deps before this gate." || return $?
  gate_require_path "./scripts/repository-analytics/native-parser-check.mjs" \
    "Restore scripts/repository-analytics/native-parser-check.mjs." || return $?
  gate_run_invariant node --test scripts/repository-analytics/native-parser-check.mjs
}

gate_main "$@"
