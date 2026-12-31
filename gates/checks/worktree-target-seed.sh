#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

# #5193 retires the legacy CoW target seed. The Gate ID stays in the protected
# catalog as the regression guard: worktree creation must remain Git-only, and
# none of the retired seed entrypoints may return.
GATE_ID='worktree-target-seed'
GATE_NAME='Legacy worktree seed retirement guard'
GATE_COMMAND='bash ./scripts/worktree-create-hook-selftest.sh'
GATE_SUCCESS='the legacy CoW target seed stays retired: fresh worktrees are Git-only with an empty private target, existing seeded/dirty worktrees are preserved, and no retired seed script or hook seed block can return'
GATE_FAILURE='a retired seed entrypoint or hook seed invocation returned, or Git-only worktree creation broke'
GATE_REPAIR='remove the reintroduced seed entrypoint and fix .claude/hooks/create-worktree.sh or scripts/worktree-create-hook-selftest.sh rather than restoring the retired mechanism'
GATE_OWNER='scripts/worktree-create-hook-selftest.sh + .claude/hooks/create-worktree.sh'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  '.claude/hooks/create-worktree.sh'
  'scripts/build-cache-status-selftest.sh'
  'scripts/build-cache-status.sh'
  'scripts/lib/local-build-cache.sh'
  'scripts/seed-worktree-base-selftest.sh'
  'scripts/seed-worktree-base.sh'
  'scripts/seed-worktree-target-selftest.sh'
  'scripts/seed-worktree-target.sh'
  'scripts/seed-worktree-*.sh'
  'scripts/worktree-create-hook-selftest.sh'
  'scripts/build-cache-*'
  '.cargo/**'
  'justfile'
)
GATE_REQUIRES=('git')

gate_check() {
  gate_require_path './scripts/worktree-create-hook-selftest.sh' 'Restore ./scripts/worktree-create-hook-selftest.sh.' || return $?
  gate_run_invariant bash ./scripts/worktree-create-hook-selftest.sh
}

gate_main "$@"
