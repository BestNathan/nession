#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='design-system-fast'
GATE_NAME='Design system (fast)'
GATE_COMMAND='node design/scripts/design-gate.mjs --profile fast'
GATE_SUCCESS='the canonical design-system fast profile passes'
GATE_FAILURE='one or more canonical design-system fast profile rules failed'
GATE_REPAIR='follow the design gate owner/repair diagnostics; fix the canonical design source or consumer instead of bypassing the rule'
GATE_OWNER='design/scripts/design-gate.mjs + canonical design sources'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'design/**'
  'docs/design/**'
  'web/**'
  '.claude/skills/nession-web-design/**'
  'scripts/check-design-tokens*.sh'
  'justfile'
  'e2e/tests/browser/**'
)
GATE_REQUIRES=('node' 'npm' 'pnpm' 'web-deps')

gate_check() {
  gate_require_command node "Install Node.js and rerun the gate." || return $?
  gate_run_invariant node design/scripts/design-gate.mjs --profile fast
}

gate_main "$@"
