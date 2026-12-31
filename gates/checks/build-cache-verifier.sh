#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='build-cache-verifier'
GATE_NAME='Build-cache verifier contract'
GATE_COMMAND='bash ./scripts/build-cache-verify-selftest.sh && bash ./scripts/build-cache-status-selftest.sh && bash ./scripts/session-start-hook-selftest.sh'
GATE_SUCCESS='the cache verifier still detects shared or aliased worktree targets and status reports the private cache state read-only'
GATE_FAILURE='the cache verifier no longer detects a known invalid cache topology, or status no longer reports the private cache state'
GATE_REPAIR='fix scripts/build-cache-verify.sh/selftest or scripts/build-cache-status.sh/selftest rather than weakening the expected behavior'
GATE_OWNER='scripts/build-cache-verify.sh + scripts/build-cache-verify-selftest.sh + scripts/build-cache-status.sh + scripts/build-cache-status-selftest.sh'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/build-cache-verify-selftest.sh'
  'scripts/build-cache-verify.sh'
  'scripts/build-cache-setup.sh'
  'scripts/build-cache-status.sh'
  'scripts/build-cache-status-selftest.sh'
  'scripts/lib/local-build-cache.sh'
  'scripts/build-cache-*'
  '.claude/hooks/create-worktree.sh'
  '.claude/hooks/session-start.sh'
  '.claude/settings.json'
  'scripts/session-start-hook-selftest.sh'
  '.cargo/**'
  'justfile'
  'scripts/rustc-wrapper.sh'
)
GATE_REQUIRES=('git' 'python3')

gate_check() {
  gate_require_command python3 'Install python3 to run build-cache-status Unix socket selftest fixtures.' || return $?
  gate_require_path './scripts/build-cache-verify-selftest.sh' 'Restore ./scripts/build-cache-verify-selftest.sh.' || return $?
  gate_require_path './scripts/build-cache-status-selftest.sh' 'Restore ./scripts/build-cache-status-selftest.sh.' || return $?
  gate_require_path './scripts/session-start-hook-selftest.sh' 'Restore ./scripts/session-start-hook-selftest.sh.' || return $?
  gate_run_invariant bash ./scripts/build-cache-verify-selftest.sh || return $?
  gate_run_invariant bash ./scripts/build-cache-status-selftest.sh || return $?
  gate_run_invariant bash ./scripts/session-start-hook-selftest.sh
}

gate_main "$@"
