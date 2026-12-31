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
GATE_MATCH_MODE='strict'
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
  '.github/workflows/agent-sc-acceptance.yml'
  '.github/workflows/ci-quality.yml'
  '.github/workflows/e2e-full-failure-ingest.yml'
  '.github/workflows/e2e-full-regression.yml'
  'design/scripts/browser-design-catalog.mjs'
  'e2e/acceptance/contract/cases.mjs'
  'e2e/acceptance/evaluator/native-manager-environment.mjs'
  'e2e/acceptance/evaluator/run-case.mjs'
  'e2e/runner/**'
  'pages/scripts/**'
  'scripts/acceptance-*'
  'scripts/agent-*'
  'scripts/ci/**'
  'scripts/collect-repo-health.mjs'
  'scripts/deployment-*'
  'scripts/development-environment-topology.mjs'
  'scripts/e2e-*'
  'scripts/evidence/**'
  'scripts/generate-repo-metrics.mjs'
  'scripts/github-comment-command.mjs'
  'scripts/issue-*'
  'scripts/lib/agent/**'
  'scripts/metrics-replay-denial-receipt.mjs'
  'scripts/mirror-container-images.sh'
  'scripts/protocol-gate.mjs'
  'scripts/repository-analytics-acceptance-evidence.mjs'
  'scripts/repository-analytics/**'
  'scripts/repository-health-applicability.mjs'
  'scripts/requirement-acceptance.mjs'
  'scripts/run-*'
  'scripts/staging-*'
  'scripts/verification-full-regression-evidence.mjs'
  'scripts/workflow-conventions.mjs'
)
GATE_REQUIRES=('node')

gate_check() {
  gate_require_command node "Install Node.js and rerun the gate." || return $?
  gate_run_invariant node scripts/issue-audit-agent.mjs self-test
  gate_run_invariant node scripts/lib/agent/selftest.mjs
}

gate_main "$@"
