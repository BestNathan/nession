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
GATE_MATCH_MODE='strict'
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
  'scripts/run-*'
  'scripts/staging-*'
  'scripts/verification-full-regression-evidence.mjs'
  'scripts/verification-tier-policy.mjs'
  'scripts/workflow-conventions.mjs'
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
