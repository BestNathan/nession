#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='web-test-integration'
GATE_NAME='Web integration tests'
GATE_COMMAND='./scripts/filtered-web-test.sh --project integration'
GATE_SUCCESS='all Web integration tests pass'
GATE_FAILURE='a Web integration test failed'
GATE_REPAIR='fix the failing integration behavior/test and rerun this gate'
GATE_OWNER='scripts/filtered-web-test.sh + web/vite.config.ts'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/repository-health-gate.sh'
  'scripts/collect-repo-health.mjs'
  'web/src/**'
  'web/public/**'
  'web/package.json'
  'web/package-lock.json' 'web/pnpm-lock.yaml'
  'web/.npmrc'
  'package.json'
  'pnpm-lock.yaml'
  'pnpm-workspace.yaml'
  '.pnpmfile.cjs'
  '.npmrc'
  'web/tsconfig*.json'
  'web/vite.config.*'
  'web/.env*'
  'design/generated/**'
  'crates/nession-protocol/src/contracts/**'
  'scripts/filtered-web-test.sh'
)
GATE_REQUIRES=('node' 'npm' 'pnpm' 'web-deps')

gate_check() {
  gate_require_command pnpm "Install Node/pnpm tooling and rerun the gate." || return $?
  gate_require_path "./web/node_modules" "Run `pnpm --filter ./web --fail-if-no-match install --frozen-lockfile` before this gate." || return $?
  source "${GATE_DIR}/../../scripts/repository-health-gate.sh"
  gate_run_invariant repository_health_run "$GATE_ID" ./scripts/filtered-web-test.sh --project integration
}

gate_main "$@"
