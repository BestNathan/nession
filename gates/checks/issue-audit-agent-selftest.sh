#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='issue-audit-agent-selftest'
GATE_NAME='Issue audit agent contract'
GATE_COMMAND='node scripts/issue-audit-agent.mjs self-test && node scripts/lib/agent/selftest.mjs'
GATE_SUCCESS='issue audit agent self-tests pass'
GATE_FAILURE='the issue audit agent harness failed its deterministic self-test'
GATE_REPAIR='fix the audit harness/provider-independent behavior before enabling issue audit'
GATE_OWNER='scripts/issue-audit-agent.mjs'
GATE_MATCH_MODE='loose'
GATE_INPUTS=(
  'scripts/agent-workflow-telemetry.mjs'
  'scripts/issue-audit-agent.mjs'
  'scripts/issue-audit-check-mcp.mjs'
  'scripts/issue-contract.mjs'
  'scripts/lib/agent/issue-audit-tree.mjs'
  'scripts/lib/agent/prompt/index.mjs'
  'scripts/lib/agent/provider-smoke.mjs'
  'scripts/lib/agent/providers/claude-code.mjs'
  'scripts/lib/agent/providers/cursor.mjs'
  'scripts/lib/agent/providers/model-selection.mjs'
  'scripts/lib/agent/selftest.mjs'
  'scripts/lib/agent/tasks/acceptance.mjs'
  'scripts/lib/agent/tasks/e2e-failure-analysis.mjs'
  'scripts/lib/agent/tasks/issue-audit.mjs'
  'scripts/lib/agent/telemetry/prompt.mjs'
  'scripts/lib/agent/tools/gh/issue/*'
  'scripts/staging-convergence-audit-attest.mjs'
  'scripts/staging-convergence-batch.mjs'
  'scripts/verification-tier-policy.mjs'
)
GATE_REQUIRES=('node')

gate_check() {
  gate_require_command node "Install Node.js and rerun the gate." || return $?
  gate_run_invariant node scripts/issue-audit-agent.mjs self-test
  gate_run_invariant node scripts/lib/agent/selftest.mjs
}

gate_main "$@"
