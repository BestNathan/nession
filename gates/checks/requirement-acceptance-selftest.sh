#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='requirement-acceptance-selftest'
GATE_NAME='Requirement acceptance validator contract'
GATE_COMMAND='node scripts/requirement-acceptance.mjs self-test && node scripts/issue-lifecycle-reconcile.mjs self-test && node scripts/select-merged-agents.mjs self-test && node scripts/agent-evidence-waker.mjs self-test'
GATE_SUCCESS='requirement acceptance parser/gate fixtures pass'
GATE_FAILURE='requirement acceptance validation failed its deterministic fixtures'
GATE_REPAIR='fix the validator/fixture without weakening Success Criteria or Acceptance Report semantics'
GATE_OWNER='scripts/requirement-acceptance.mjs; scripts/issue-lifecycle-reconcile.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/acceptance-convergence-writer-4137.mjs'
  'scripts/acceptance-executor.mjs'
  'scripts/acceptance-e2e-lineage.mjs'
  'scripts/acceptance-intake-predicates.mjs'
  'scripts/acceptance-plan.mjs'
  'scripts/acceptance-pr-web-quality-receipt.mjs'
  'scripts/acceptance-toolchain-4241-evidence.mjs'
  'scripts/agent-evidence-waker.mjs'
  'scripts/evidence/agent-proof-policy.mjs'
  'scripts/evidence/full-failure-intake.mjs'
  'scripts/github-comment-command.mjs'
  'scripts/issue-e2e-contract.mjs'
  'scripts/issue-e2e-gate.mjs'
  'scripts/issue-lifecycle-reconcile.mjs'
  'scripts/requirement-acceptance.mjs'
  'scripts/select-merged-agents.mjs'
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
  gate_run_invariant node scripts/requirement-acceptance.mjs self-test && gate_run_invariant node scripts/issue-lifecycle-reconcile.mjs self-test && node scripts/select-merged-agents.mjs self-test && node scripts/agent-evidence-waker.mjs self-test
}

gate_main "$@"
