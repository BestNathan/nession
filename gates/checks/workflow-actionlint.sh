#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='workflow-actionlint'
GATE_NAME='GitHub Actions YAML and expression lint (pinned actionlint)'
GATE_COMMAND='bash scripts/check-workflow-actionlint.sh'
GATE_SUCCESS='affected GitHub Actions workflow YAML files pass pinned actionlint'
GATE_FAILURE='actionlint reported a GitHub Actions workflow syntax or expression violation'
GATE_REPAIR='fix the reported workflow YAML/expression error and rerun this gate'
GATE_OWNER='scripts/check-workflow-actionlint.sh + .github/workflows'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  '.github/workflows/**'
  '.github/actions/**'
  'scripts/check-workflow-actionlint.sh'
)
GATE_REQUIRES=('actionlint' 'bash' 'git')

gate_check() {
  gate_require_command actionlint "Install pinned actionlint v1.7.12 on PATH and rerun the gate." || return $?
  gate_require_command git "Install git and rerun the gate." || return $?
  gate_require_path "./scripts/check-workflow-actionlint.sh" "Restore scripts/check-workflow-actionlint.sh." || return $?
  gate_run_invariant bash scripts/check-workflow-actionlint.sh
}

gate_main "$@"
