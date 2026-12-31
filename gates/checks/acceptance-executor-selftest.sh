#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='acceptance-executor-selftest'
GATE_NAME='Acceptance executor contract'
GATE_COMMAND='node scripts/acceptance-plan.mjs self-test && node scripts/acceptance-sources.mjs self-test && node scripts/acceptance-executor.mjs self-test'
GATE_SUCCESS='Acceptance executor normalization/update fixtures pass'
GATE_FAILURE='Acceptance executor failed its deterministic self-test'
GATE_REPAIR='fix the executor/fixture before applying Acceptance Results'
GATE_OWNER='scripts/acceptance-executor.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'e2e/acceptance/evaluator/run-case.mjs'
  'scripts/acceptance-4342-downstream-evidence.mjs'
  'scripts/acceptance-4342-historical-evidence.mjs'
  'scripts/acceptance-4342-metrics-evidence.mjs'
  'scripts/acceptance-ci-evidence.mjs'
  'scripts/acceptance-convergence-writer-4137.mjs'
  'scripts/acceptance-executor.mjs'
  'scripts/acceptance-intake-predicates.mjs'
  'scripts/acceptance-issue-audit-readback.mjs'
  'scripts/acceptance-main-full-failure-bug-evidence.mjs'
  'scripts/acceptance-plan.mjs'
  'scripts/acceptance-pr-ci-triad.mjs'
  'scripts/acceptance-pr-web-quality-receipt.mjs'
  'scripts/acceptance-result-contract.mjs'
  'scripts/acceptance-sources.mjs'
  'scripts/evidence/agent-proof-policy.mjs'
  'scripts/evidence/full-failure-intake.mjs'
  'scripts/evidence/index.mjs'
  'scripts/issue-lifecycle-reconcile.mjs'
  'scripts/lib/agent/tasks/acceptance.mjs'
  'scripts/requirement-acceptance.mjs'
  '.github/workflows/agent-sc-acceptance.yml'
  '.github/workflows/ci-quality.yml'
  '.github/workflows/e2e-full-failure-ingest.yml'
  '.github/workflows/e2e-full-regression.yml'
  'design/scripts/browser-design-catalog.mjs'
  'e2e/acceptance/contract/cases.mjs'
  'e2e/acceptance/evaluator/native-manager-environment.mjs'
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
  gate_run_invariant bash -c 'node scripts/acceptance-plan.mjs self-test && node scripts/acceptance-sources.mjs self-test && node scripts/acceptance-executor.mjs self-test'
}

gate_main "$@"
