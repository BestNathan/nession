#!/usr/bin/env bash
set -euo pipefail
GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='merge-conflict-resolution-probe'
GATE_NAME='Source-pinned source repair and two-parent integration Git fixtures'
GATE_COMMAND='node scripts/merge-conflict-resolution-probe.mjs self-test && node scripts/merge-conflict-probe-agent.mjs self-test && node scripts/staging-convergence-repair-runner.mjs self-test && node scripts/staging-convergence-conflict-publisher.mjs self-test'
GATE_SUCCESS='Git repair strategies, bounded real large-blob model context and Publisher negative fixtures pass'
GATE_FAILURE='a stale source, unresolved merge, unrelated edit or invalid candidate was accepted'
GATE_REPAIR='fix scripts/merge-conflict-resolution-probe.mjs while preserving immutable source-pair verification'
GATE_OWNER='scripts/merge-conflict-resolution-probe.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/agent-workflow-telemetry.mjs'
  'scripts/lib/agent/providers/claude-code.mjs'
  'scripts/lib/agent/telemetry/execution-trace.mjs'
  'scripts/lib/agent/telemetry/prompt.mjs'
  'scripts/lib/agent/telemetry/run-name.mjs'
  'scripts/merge-conflict-file-policy.mjs'
  'scripts/merge-conflict-probe-agent.mjs'
  'scripts/merge-conflict-resolution-probe.mjs'
  'scripts/staging-convergence-conflict-publisher.mjs'
  'scripts/staging-convergence-repair-runner.mjs'
  'scripts/lib/agent/telemetry/execution-event.mjs'
)
GATE_REQUIRES=('git' 'node')

gate_check() {
  gate_require_command node 'Install Node.js for conflict probe fixtures.' || return $?
  gate_require_command git 'Install Git for real merge-tree/commit-tree fixtures.' || return $?
  gate_run_invariant node scripts/merge-conflict-resolution-probe.mjs self-test || return $?
  gate_run_invariant node scripts/merge-conflict-probe-agent.mjs self-test || return $?
  gate_run_invariant node scripts/staging-convergence-repair-runner.mjs self-test || return $?
  gate_run_invariant node scripts/staging-convergence-conflict-publisher.mjs self-test
}

gate_main "$@"
