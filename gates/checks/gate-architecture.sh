#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='gate-architecture'
GATE_NAME='Canonical Gate execution boundaries'
GATE_COMMAND='node --test scripts/ci/gate-architecture.test.mjs && node scripts/ci/gate-architecture.mjs'
GATE_SUCCESS='canonical execution routes have known selectors and the reviewed Chrome route remains intact'
GATE_FAILURE='an execution route, Gate selector, or reviewed Chrome exception violates its contract'
GATE_REPAIR='register reusable checks with gates/run, resolve static routes, and preserve the reviewed #5411 exception'
GATE_OWNER='scripts/ci/gate-architecture.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  '.github/workflows/**'
  '.github/actions/**'
  '.githooks/**'
  'justfile'
  '**/*.sh'
  'scripts/workflow-conventions.mjs'
  'scripts/ci/chrome-linux-canary/**'
  'scripts/ci/gate-execution-routes.mjs'
  'scripts/ci/gate-architecture.mjs'
  'scripts/ci/gate-architecture.test.mjs'
  'scripts/ci/quality-plan-bundle.mjs'
)
GATE_REQUIRES=('git' 'node')

gate_check() {
  gate_require_command node "Install Node.js to verify Gate execution boundaries." || return $?
  gate_require_command git "Install Git to enumerate repository execution entrypoints." || return $?
  gate_run_invariant node --test scripts/ci/gate-architecture.test.mjs || return $?
  gate_run_invariant node scripts/ci/gate-architecture.mjs
}

gate_main "$@"
