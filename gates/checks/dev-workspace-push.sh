#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='dev-workspace-push'
GATE_NAME='Development workspace push policy'
GATE_COMMAND='./scripts/check-dev-workspace.sh push'
GATE_SUCCESS='push is running from a clean linked development worktree matching HEAD'
GATE_FAILURE='the current checkout violates the repository push workspace or clean-worktree policy'
GATE_REPAIR='push from a clean linked feature worktree with no staged, unstaged, untracked, or unauthorized ignored files'
GATE_OWNER='scripts/check-dev-workspace.sh'
GATE_MATCH_MODE='always'
GATE_INPUTS=('scripts/check-dev-workspace.sh')
GATE_REQUIRES=('git')

gate_check() {
  gate_require_command git "Install git and rerun the gate." || return $?
  gate_require_path "./scripts/check-dev-workspace.sh" "Restore scripts/check-dev-workspace.sh." || return $?
  gate_run_invariant ./scripts/check-dev-workspace.sh push
}

gate_main "$@"
