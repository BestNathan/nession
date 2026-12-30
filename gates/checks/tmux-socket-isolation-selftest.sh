#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='tmux-socket-isolation-selftest'
GATE_NAME='tmux socket checker contract'
GATE_COMMAND='./scripts/check-tmux-socket-selftest.sh'
GATE_SUCCESS='the tmux socket checker detects every known unsafe spawn form'
GATE_FAILURE='the tmux socket checker stopped catching a violation it claims to prevent'
GATE_REPAIR='fix the checker/fixture; do not loosen the explicit-socket invariant'
GATE_OWNER='scripts/check-tmux-socket.sh + scripts/check-tmux-socket.mjs + scripts/check-tmux-socket-selftest.sh'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'crates/**/*.rs'
  'justfile'
  'scripts/**/*.ts'
  'scripts/**/*.js'
  'scripts/**/*.sh'
  'scripts/**/*.yml'
  'scripts/**/*.yaml'
  'e2e/**/*.ts'
  'e2e/**/*.js'
  'e2e/**/*.sh'
  'e2e/**/*.yml'
  'e2e/**/*.yaml'
  'deploy/**/*.ts'
  'deploy/**/*.js'
  'deploy/**/*.sh'
  'deploy/**/*.yml'
  'deploy/**/*.yaml'
  'scripts/check-tmux-socket.mjs'
)
GATE_REQUIRES=('bash' 'node')

gate_check() {
  gate_require_command node "Install Node.js to run ./scripts/check-tmux-socket-selftest.sh." || return $?
  gate_require_path './scripts/check-tmux-socket.sh' 'Restore ./scripts/check-tmux-socket.sh.' || return $?
  gate_require_path './scripts/check-tmux-socket.mjs' 'Restore ./scripts/check-tmux-socket.mjs.' || return $?
  gate_require_path './scripts/check-tmux-socket-selftest.sh' 'Restore ./scripts/check-tmux-socket-selftest.sh.' || return $?
  gate_run_invariant ./scripts/check-tmux-socket-selftest.sh
}

gate_main "$@"
