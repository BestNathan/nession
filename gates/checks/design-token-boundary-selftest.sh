#!/usr/bin/env bash
set -euo pipefail
GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"
GATE_ID='design-token-boundary-selftest'
GATE_NAME='Capsule design token violation fixtures'
GATE_COMMAND='bash scripts/check-design-tokens-selftest.sh'
GATE_SUCCESS='known forbidden capsule metrics fail the canonical ESLint rule while clean baseline passes'
GATE_FAILURE='a forbidden capsule metric was accepted or a failing fixture was not correctly attributed'
GATE_REPAIR='repair the canonical no-capsule-magic-metrics rule and current capsule path; preserve negative fixtures'
GATE_OWNER='scripts/check-design-tokens-selftest.sh + web/eslint-plugin-nession/'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/check-design-tokens*.sh'
  'web/src/product/terminal/capsule/**'
  'web/**/*.js'
  'web/**/*.mjs'
  'web/**/*.cjs'
  'web/**/*.jsx'
  'web/**/*.ts'
  'web/**/*.tsx'
  'web/package.json'
  'web/package-lock.json' 'web/pnpm-lock.yaml'
  'package.json' 'pnpm-lock.yaml' 'pnpm-workspace.yaml' '.pnpmfile.cjs'
  'web/.npmrc'
  '.npmrc'
  'design/generated/**'
  'design/scripts/visual-token-drift.mjs'
  'design/scripts/local-css-variables.mjs'
  'design/scripts/recipe-style-owners.mjs'
  'design/contracts/visual-token-debt.json'
)
GATE_REQUIRES=('node' 'npm' 'pnpm' 'web-deps')
gate_check() {
  gate_require_command node "Install Node.js before running capsule design negative fixtures." || return $?
  gate_require_path "./web/node_modules" "Install Web dependencies before running this Gate." || return $?
  gate_run_invariant bash scripts/check-design-tokens-selftest.sh
}
gate_main "$@"
