#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='gate-runtime-contract'
GATE_NAME='Gate runtime contract'
GATE_COMMAND='bash gates/lib/common-selftest.sh && bash gates/run-selftest.sh && node --test gates/lib/catalog-selftest.mjs gates/lib/dependency-selftest.mjs gates/lib/impact-selftest.mjs gates/lib/impact-source-selftest.mjs && ./gates/run --validate'
GATE_SUCCESS='the Gate runtime, runner, catalog and suite contracts are internally consistent'
GATE_FAILURE='the Gate runtime/runner/catalog no longer satisfies its deterministic contract'
GATE_REPAIR='fix the Gate runtime or catalog definition; do not bypass catalog validation'
GATE_OWNER='gates/'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'gates/**'
  '.githooks/**'
  'scripts/gate-router-selftest.mjs'
  'Cargo.toml'
  'crates/*/Cargo.toml'
  'web/eslint*'
  'web/eslint-plugin-nession/**'
  'web/package*.json'
  'web/pnpm-lock.yaml'
  'web/tsconfig*.json'
  'web/vite.config.ts'
  'package.json'
  'pnpm-lock.yaml'
  'pnpm-workspace.yaml'
  'design/**'
  'skills/**'
  'scripts/check-codegen-drift.sh'
  'scripts/filtered-test.sh'
  'scripts/filtered-web-test.sh'
  'scripts/check-coverage.sh'
  'scripts/protocol-gate-selftest.sh'
  'scripts/check-design-tokens-selftest.sh'
  'scripts/ci/quality-impact*.mjs'
)
GATE_REQUIRES=('bash' 'git' 'node')

gate_check() {
  gate_require_command node "Install Node.js to validate the static catalog." || return $?
  gate_require_command bash "Install bash and rerun the gate." || return $?
  if bash gates/lib/common-selftest.sh && bash gates/run-selftest.sh && node --test gates/lib/catalog-selftest.mjs gates/lib/dependency-selftest.mjs gates/lib/impact-selftest.mjs gates/lib/impact-source-selftest.mjs && ./gates/run --validate; then
    return 0
  fi
  gate_invariant_failure "$GATE_FAILURE" "$GATE_REPAIR"
}

gate_main "$@"
