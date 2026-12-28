#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='web-eslint'
GATE_NAME='Web ESLint'
GATE_COMMAND='cd web && pnpm exec eslint . --report-unused-disable-directives --max-warnings 0'
GATE_SUCCESS='all Web source passes ESLint with zero warnings'
GATE_FAILURE='ESLint reported a Web source violation'
GATE_REPAIR='fix the reported source/configuration issue; do not suppress a rule just to make the gate green'
GATE_OWNER='web/eslint.config.js + web/eslint-plugin-nession/'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'web/**/*.js'
  'web/**/*.mjs'
  'web/**/*.cjs'
  'web/**/*.jsx'
  'web/**/*.ts'
  'web/**/*.tsx'
  'web/package.json'
  'web/package-lock.json' 'web/pnpm-lock.yaml'
  'web/.npmrc'
  'package.json'
  'pnpm-lock.yaml'
  'pnpm-workspace.yaml'
  '.pnpmfile.cjs'
  '.npmrc'
  'design/generated/**'
  'design/scripts/visual-token-drift.mjs'
  'design/scripts/local-css-variables.mjs'
  'design/scripts/recipe-style-owners.mjs'
  'design/contracts/visual-token-debt.json'
)
GATE_REQUIRES=('node' 'npm' 'pnpm' 'web-deps')

gate_check() {
  gate_require_command pnpm "Install Node/pnpm tooling and rerun the gate." || return $?
  gate_require_path "./web/node_modules" 'Run `pnpm --filter ./web --fail-if-no-match install --frozen-lockfile` before this gate.' || return $?
  if (cd web && pnpm exec eslint . --report-unused-disable-directives --max-warnings 0); then
    return 0
  fi
  gate_invariant_failure "$GATE_FAILURE" "$GATE_REPAIR"
}

gate_main "$@"
