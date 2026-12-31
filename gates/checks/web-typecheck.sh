#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='web-typecheck'
GATE_NAME='Web TypeScript'
GATE_COMMAND='cd web && pnpm exec tsc --noEmit'
GATE_SUCCESS='the Web TypeScript program type-checks with zero errors'
GATE_FAILURE='TypeScript reported one or more type errors'
GATE_REPAIR='fix the type/contract at its owner and rerun the gate'
GATE_OWNER='web/tsconfig.json + Web TypeScript source'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'web/src/**'
  'web/packages/**'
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
)
GATE_REQUIRES=('node' 'npm' 'pnpm' 'web-deps')

gate_check() {
  gate_require_command pnpm "Install Node/pnpm tooling and rerun the gate." || return $?
  gate_require_path "./web/node_modules" 'Run `pnpm --filter ./web --fail-if-no-match install --frozen-lockfile` before this gate.' || return $?
  if (cd web && pnpm exec tsc --noEmit); then
    return 0
  fi
  gate_invariant_failure "$GATE_FAILURE" "$GATE_REPAIR"
}

gate_main "$@"
