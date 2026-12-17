#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='gate-architecture'
GATE_NAME='Canonical Gate execution boundaries'
GATE_COMMAND='node --test scripts/ci/gate-architecture.test.mjs && node scripts/ci/gate-architecture.mjs'
GATE_SUCCESS='the reviewed legacy Chrome execution route is exact and confined to its entrypoint'
GATE_FAILURE='the legacy Chrome execution route changed, expired, or gained an additional consumer'
GATE_REPAIR='retain the reviewed #5411 route until a canonical Gate provides equivalent evidence under #5451'
GATE_OWNER='scripts/ci/gate-architecture.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  '.github/workflows/**'
  '.github/actions/**'
  '.githooks/**'
  'justfile'
  'scripts/ci/chrome-linux-canary/**'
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
