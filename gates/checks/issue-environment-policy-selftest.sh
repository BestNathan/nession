#!/usr/bin/env bash
set -euo pipefail
GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"
GATE_ID='issue-environment-policy-selftest'
GATE_NAME='Issue environment lifecycle and deployment admission policy'
GATE_COMMAND='node --test scripts/issue-environment-*.test.mjs'
GATE_SUCCESS='slot changes are fenced by Issue, allocation and intent, and admission requires exact-head authenticated proof'
GATE_FAILURE='the Issue environment policy admitted a stale transition or invalid evidence, or rejected a valid fixture'
GATE_REPAIR='repair the lifecycle or evidence policy and preserve the exact-source negative fixtures'
GATE_OWNER='scripts/issue-environment-lifecycle.mjs + scripts/issue-environment-admission.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/issue-environment-*.mjs'
  'scripts/ci/snapshot-provenance.mjs'
  'scripts/ci/quality-scope.mjs'
  'scripts/deployment-attestation-ingest.mjs'
  'scripts/deployment-identity-policy.mjs'
  'scripts/development-environment-topology.mjs'
  'scripts/gitops-storage-contract.mjs'
  'scripts/requirement-acceptance.mjs'
  'gates/lib/impact.mjs'
  '.github/workflows/agent-sc-acceptance.yml'
  '.github/workflows/ci-quality.yml'
  '.github/workflows/e2e-full-failure-ingest.yml'
  '.github/workflows/e2e-full-regression.yml'
  'automation/agents/registry.json'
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
GATE_REQUIRES=('git' 'node')
gate_check() {
  gate_require_command node "Install Node.js to verify Issue environment policy." || return $?
  gate_require_command git "Install Git to verify exact-head deployment applicability." || return $?
  gate_run_invariant node --test scripts/issue-environment-*.test.mjs
}
gate_main "$@"
