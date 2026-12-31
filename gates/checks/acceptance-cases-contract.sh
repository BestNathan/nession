#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='acceptance-cases-contract'
GATE_NAME='Acceptance Cases tooling contract'
GATE_COMMAND='node scripts/acceptance-cases-selftest.mjs && node scripts/select-acceptance-cases.mjs self-test && node scripts/acceptance-executor.mjs self-test && node scripts/acceptance-case-ingest.mjs self-test'
GATE_SUCCESS='Case discovery/schema, executor, and trusted ingestion fixtures pass'
GATE_FAILURE='the canonical Acceptance Case contract failed its deterministic fixtures'
GATE_REPAIR='fix source-aligned Case discovery, executor, or trusted ingest; do not bypass negative fixtures'
GATE_OWNER='scripts/acceptance-cases-selftest.mjs + scripts/acceptance-executor.mjs + scripts/acceptance-case-ingest.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/acceptance-4342-downstream-evidence.mjs'
  'scripts/acceptance-4342-historical-evidence.mjs'
  'scripts/acceptance-4342-metrics-evidence.mjs'
  'scripts/acceptance-case-ingest.mjs'
  'scripts/acceptance-case-selection-contract.mjs'
  'scripts/acceptance-cases-selftest.mjs'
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
  'scripts/deployment-attestation-ingest.mjs'
  'scripts/deployment-identity-policy.mjs'
  'scripts/evidence/full-failure-intake.mjs'
  'scripts/evidence/index.mjs'
  'scripts/issue-lifecycle-reconcile.mjs'
  'scripts/lib/agent/tasks/acceptance.mjs'
  'scripts/requirement-acceptance.mjs'
  'scripts/run-record-artifact-evidence.mjs'
  'scripts/run-record-index-contract.mjs'
  'scripts/select-acceptance-cases.mjs'
  'e2e/acceptance/**'
  '.github/workflows/**'
  'design/scripts/browser-design-catalog.mjs'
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
  
  gate_run_invariant bash -c 'node scripts/acceptance-cases-selftest.mjs && node scripts/select-acceptance-cases.mjs self-test && node scripts/acceptance-executor.mjs self-test && node scripts/acceptance-case-ingest.mjs self-test'
}

gate_main "$@"
