#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='acceptance-agent-selftest'
GATE_NAME='Acceptance Agent contract'
GATE_COMMAND='node scripts/acceptance-agent.mjs self-test && node scripts/acceptance-reuse.mjs self-test && node scripts/acceptance-development-readback-selftest.mjs && node scripts/acceptance-native-v2-readback-selftest.mjs'
GATE_SUCCESS='Acceptance Agent and authenticated-result reuse fixtures pass'
GATE_FAILURE='Acceptance Agent or trusted reuse failed deterministic self-test'
GATE_REPAIR='fix the agent harness contract before running model-backed acceptance'
GATE_OWNER='scripts/acceptance-agent.mjs'
GATE_MATCH_MODE='loose'
GATE_INPUTS=(
  'scripts/acceptance-agent.mjs'
  'scripts/acceptance-development-readback-selftest.mjs'
  'scripts/acceptance-development-readback.mjs'
  'scripts/acceptance-native-v2-readback-selftest.mjs'
  'scripts/acceptance-pr-web-quality-receipt.mjs'
  'scripts/acceptance-result-contract.mjs'
  'scripts/acceptance-reuse.mjs'
  'scripts/agent-workflow-telemetry.mjs'
  'scripts/lib/agent/orchestration/development-ingest.mjs'
  'scripts/lib/agent/orchestration/outbox.mjs'
  'scripts/lib/agent/providers/claude-code.mjs'
  'scripts/lib/agent/providers/cursor.mjs'
  'scripts/lib/agent/providers/model-selection.mjs'
  'scripts/lib/agent/tasks/acceptance.mjs'
  'scripts/lib/agent/tasks/model-json.mjs'
  'scripts/lib/agent/telemetry/execution-trace.mjs'
  'scripts/lib/agent/telemetry/prompt.mjs'
  'scripts/lib/agent/telemetry/run-name.mjs'
  'scripts/requirement-acceptance.mjs'
)
GATE_REQUIRES=('node')

gate_check() {
  gate_require_command node "Install Node.js and rerun the gate." || return $?
  gate_run_invariant node scripts/acceptance-agent.mjs self-test || return $?
  gate_run_invariant node scripts/acceptance-reuse.mjs self-test || return $?
  gate_run_invariant node scripts/acceptance-development-readback-selftest.mjs || return $?
  gate_run_invariant node scripts/acceptance-native-v2-readback-selftest.mjs
}

gate_main "$@"
