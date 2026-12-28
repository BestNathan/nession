#!/usr/bin/env bash
set -euo pipefail
GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"
GATE_ID='pages-native-offline'
GATE_NAME='Pages native projection and publication boundaries'
GATE_COMMAND='node --test pages/tests/project.test.mjs pages/tests/publish-prototypes.test.mjs pages/tests/mcp-export-gate.test.mjs'
GATE_SUCCESS='Native Pages checks execute without a package loader or installation'
GATE_FAILURE='Pages projection or publication boundary failed'
GATE_REPAIR='restore native Node projection, security and prototype publication invariants'
GATE_OWNER='pages/scripts/ + pages/tests/'
GATE_MATCH_MODE='strict'
GATE_INPUTS=('pages/**' 'package.json' 'pnpm-workspace.yaml' 'pnpm-lock.yaml' '.pnpmfile.cjs')
GATE_REQUIRES=('node')
gate_check() {
  gate_require_command node "Install Node 24 for Pages." || return $?
  gate_run_invariant node --test pages/tests/project.test.mjs pages/tests/publish-prototypes.test.mjs pages/tests/mcp-export-gate.test.mjs
}
gate_main "$@"
