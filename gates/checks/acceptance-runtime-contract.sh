#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='acceptance-runtime-contract'
GATE_NAME='Acceptance full-stack runtime contract'
GATE_COMMAND='./e2e/run --validate && node e2e/runner/acceptance-batch-selftest.mjs && node e2e/runner/acceptance-batch-receipt.mjs'
GATE_SUCCESS='E2E runtime/Case discovery and CLI contracts validate'
GATE_FAILURE='the Acceptance full-stack runtime contract is inconsistent'
GATE_REPAIR='repair e2e/runner or the canonical CLI rather than skipping its validation'
GATE_OWNER='e2e/run + e2e/runner'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'e2e/run'
  'e2e/acceptance/**'
  'e2e/runner/**'
  '.github/workflows/agent-sc-acceptance.yml'
  '.github/workflows/ci-quality.yml'
  '.github/workflows/e2e-full-failure-ingest.yml'
  '.github/workflows/e2e-full-regression.yml'
  'design/scripts/browser-design-catalog.mjs'
  'e2e/scenarios/**'
  'e2e/tests/**'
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
  'scripts/verification-tier-policy.mjs'
  'scripts/workflow-conventions.mjs'
)
GATE_REQUIRES=('node')

gate_check() {
  gate_require_command node "Install Node.js and rerun the gate." || return $?
  gate_require_path './e2e/run' 'Restore e2e/run.' || return $?
  gate_run_invariant ./e2e/run --validate &&
    gate_run_invariant node e2e/runner/acceptance-batch-selftest.mjs &&
    gate_run_invariant node e2e/runner/acceptance-batch-receipt.mjs
}

gate_main "$@"
