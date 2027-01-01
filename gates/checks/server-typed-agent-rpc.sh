#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='server-typed-agent-rpc'
GATE_NAME='Server typed Agent RPC ratchet'
GATE_COMMAND='node scripts/server-typed-agent-rpc.mjs'
GATE_SUCCESS='no new untyped agent_command_with_timeout call sites exist and the shrink-only baseline matches'
GATE_FAILURE='a new raw agent_command_with_timeout call site was added or the baseline is stale/corrupt'
GATE_REPAIR='migrate the call to ConnectionHandler::call_agent_typed<Spec> (or run node scripts/server-typed-agent-rpc.mjs --ratchet when removing legacy calls)'
GATE_OWNER='scripts/server-typed-agent-rpc.mjs + gates/baselines/server-typed-agent-rpc-baseline.json + crates/nession-server/src/server/agent_rpc.rs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'crates/nession-server/src/**'
  'scripts/server-typed-agent-rpc.mjs'
  'gates/baselines/server-typed-agent-rpc-baseline.json'
)
GATE_REQUIRES=('node')

gate_check() {
  gate_require_command node "Install Node.js and rerun the gate." || return $?
  gate_run_invariant node scripts/server-typed-agent-rpc.mjs
}

gate_main "$@"
