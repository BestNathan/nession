#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='server-typed-agent-rpc-selftest'
GATE_NAME='Server typed Agent RPC ratchet detector mutations'
GATE_COMMAND='node scripts/server-typed-agent-rpc.mjs --self-test'
GATE_SUCCESS='the typed Agent RPC ratchet checker rejects new raw calls, count growth, stale baselines, and bridge bypasses'
GATE_FAILURE='the typed Agent RPC ratchet checker stopped catching a declared violation'
GATE_REPAIR='repair scripts/server-typed-agent-rpc.mjs and its deterministic fixtures; do not weaken or skip mutations'
GATE_OWNER='scripts/server-typed-agent-rpc.mjs + gates/baselines/server-typed-agent-rpc-baseline.json'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'crates/nession-server/src/**'
  'scripts/server-typed-agent-rpc.mjs'
  'gates/baselines/server-typed-agent-rpc-baseline.json'
)
GATE_REQUIRES=('node')

gate_check() {
  gate_require_command node "Install Node.js and rerun the typed RPC selftest." || return $?
  gate_run_invariant node scripts/server-typed-agent-rpc.mjs --self-test
}

gate_main "$@"
