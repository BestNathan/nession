#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='e2e-tests-catalog'
GATE_NAME='Canonical file-ID E2E Tests catalog'
GATE_COMMAND='node e2e/runner/test-catalog-selftest.cjs && ./e2e/run test --list'
GATE_SUCCESS='E2E regression file IDs are unique, deterministic and discoverable'
GATE_FAILURE='E2E file IDs conflict, are unsafe or the tests catalog is empty'
GATE_REPAIR='repair e2e/tests file naming and the canonical e2e/runner/test-catalog.cjs owner'
GATE_OWNER='e2e/runner/test-catalog.cjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'e2e/run'
  'e2e/runner/test-catalog-selftest.cjs'
  'e2e/runner/test-catalog.cjs'
  '.github/workflows/agent-sc-acceptance.yml'
  '.github/workflows/ci-quality.yml'
  '.github/workflows/e2e-full-failure-ingest.yml'
  '.github/workflows/e2e-full-regression.yml'
  'design/scripts/browser-design-catalog.mjs'
  'e2e/acceptance/contract/cases.mjs'
  'e2e/acceptance/evaluator/native-manager-environment.mjs'
  'e2e/acceptance/evaluator/run-case.mjs'
  'e2e/runner/**'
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
  gate_require_command node "Install Node.js and rerun the catalog Gate." || return $?
  gate_run_invariant bash -c 'node e2e/runner/test-catalog-selftest.cjs && ./e2e/run test --list >/dev/null'
}

gate_main "$@"
