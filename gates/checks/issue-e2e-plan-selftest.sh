#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='issue-e2e-plan-selftest'
GATE_NAME='Issue E2E selection plan contract'
GATE_COMMAND='node scripts/issue-e2e-plan.mjs self-test && node scripts/issue-e2e-selection-entry.mjs self-test && node scripts/issue-e2e-merge-selection.mjs self-test && import-safety fixture'
GATE_SUCCESS='the deterministic E2E contract and negative fixtures pass'
GATE_FAILURE='the selected E2E contract has invalid or falsely accepted inputs'
GATE_REPAIR='repair the canonical source script; do not bypass negative fixtures'
GATE_OWNER='scripts/issue-e2e-plan.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/issue-e2e-contract.mjs'
  'scripts/issue-e2e-merge-selection.mjs'
  'scripts/issue-e2e-plan.mjs'
  'scripts/issue-e2e-selection-entry.mjs'
  'scripts/requirement-acceptance.mjs'
  'scripts/staging-convergence-pr.mjs'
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
  'scripts/run-*'
  'scripts/staging-*'
  'scripts/verification-full-regression-evidence.mjs'
  'scripts/workflow-conventions.mjs'
)
GATE_REQUIRES=('node')

gate_check() {
  gate_require_command node "Install Node.js and rerun the E2E contract Gate." || return $?
  gate_run_invariant bash -c 'node scripts/issue-e2e-plan.mjs self-test &&
    node scripts/issue-e2e-selection-entry.mjs self-test &&
    node scripts/issue-e2e-merge-selection.mjs self-test &&
    node --input-type=module -e "\
      process.argv = [process.execPath, \"scripts/issue-e2e-selection-entry.mjs\", \"plan\", \"four-args\"]; \
      await import(\"./scripts/issue-e2e-plan.mjs\"); \
      console.log(\"Issue E2E planner: import is side-effect free\");"'
}

gate_main "$@"
