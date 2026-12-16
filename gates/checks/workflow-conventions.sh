#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='workflow-conventions'
GATE_NAME='GitHub Actions workflow taxonomy and reference integrity'
GATE_COMMAND='node scripts/workflow-conventions.mjs self-test && node scripts/github-comment-command.mjs self-test && node scripts/github-comment-router.mjs self-test && node scripts/github-comment-case-request.mjs self-test && node scripts/workflow-conventions.mjs check && node scripts/scheduler-contract.mjs self-test && node scripts/scheduler-contract.mjs check && node scripts/ci-trigger-scope-selftest.mjs && node scripts/ci-trigger-inventory.mjs self-test && node scripts/staging-branch-convergence.mjs self-test && node scripts/staging-convergence-automerge.mjs self-test && node scripts/ci/protected-merge-audit.mjs self-test && node scripts/staging-branch-convergence.mjs discover && node scripts/staging-convergence-readiness.mjs self-test && node scripts/deployment-promotion-identity.mjs self-test && node scripts/staging-convergence-batch.mjs self-test && node scripts/staging-convergence-pr.mjs self-test && node scripts/staging-convergence-audit-attest.mjs self-test && node scripts/staging-convergence-agent.mjs self-test'
GATE_SUCCESS='workflow taxonomy, references, staging convergence policy and CI path-scope fixtures are all valid'
GATE_FAILURE='an unclassified workflow, unsafe staging convergence policy, incorrect domain, stale trigger/reference or telemetry source path was found'
GATE_REPAIR='follow nession-workflows; migrate all upstream names, file paths and telemetry provenance as one tested boundary'
GATE_OWNER='scripts/workflow-conventions.mjs'
GATE_MATCH_MODE='loose'
GATE_INPUTS=(
  'design/scripts/browser-design-catalog.mjs'
  'e2e/acceptance/contract/cases.mjs'
  'scripts/acceptance-plan.mjs'
  'scripts/agent-workflow-telemetry.mjs'
  'scripts/ci-trigger-inventory.mjs'
  'scripts/ci-trigger-scope-selftest.mjs'
  'scripts/ci/protected-merge-audit.mjs'
  'scripts/deployment-attestation-ingest.mjs'
  'scripts/deployment-identity-policy.mjs'
  'scripts/deployment-promotion-identity.mjs'
  'scripts/e2e-full-applicability.mjs'
  'scripts/github-comment-case-request.mjs'
  'scripts/github-comment-command.mjs'
  'scripts/github-comment-router.mjs'
  'scripts/issue-contract.mjs'
  'scripts/issue-e2e-contract.mjs'
  'scripts/issue-e2e-plan.mjs'
  'scripts/lib/agent/orchestration/bug-develop-comment.mjs'
  'scripts/lib/agent/providers/claude-code.mjs'
  'scripts/lib/agent/tasks/model-json.mjs'
  'scripts/lib/agent/telemetry/execution-trace.mjs'
  'scripts/lib/agent/telemetry/prompt.mjs'
  'scripts/lib/agent/telemetry/run-name.mjs'
  'scripts/lib/workflow-pr-paths.mjs'
  'scripts/requirement-acceptance.mjs'
  'scripts/run-record-index-contract.mjs'
  'scripts/scheduler-contract.mjs'
  'scripts/staging-branch-convergence.mjs'
  'scripts/staging-convergence-agent.mjs'
  'scripts/staging-convergence-audit-attest.mjs'
  'scripts/staging-convergence-automerge.mjs'
  'scripts/staging-convergence-batch.mjs'
  'scripts/staging-convergence-pr.mjs'
  'scripts/staging-convergence-readiness.mjs'
  'scripts/workflow-conventions.mjs'
  '.github/workflows/**'
  '.github/actions/**'
)
GATE_REQUIRES=('node')

gate_check() {
  gate_require_command node "Install Node.js to verify GitHub Actions workflow contracts." || return $?
  gate_run_invariant bash -c 'node scripts/workflow-conventions.mjs self-test && node scripts/github-comment-command.mjs self-test && node scripts/github-comment-router.mjs self-test && node scripts/github-comment-case-request.mjs self-test && node scripts/workflow-conventions.mjs check && node scripts/scheduler-contract.mjs self-test && node scripts/scheduler-contract.mjs check && node scripts/ci-trigger-scope-selftest.mjs && node scripts/ci-trigger-inventory.mjs self-test && node scripts/staging-branch-convergence.mjs self-test && node scripts/staging-convergence-automerge.mjs self-test && node scripts/ci/protected-merge-audit.mjs self-test && node scripts/staging-branch-convergence.mjs discover && node scripts/staging-convergence-readiness.mjs self-test && node scripts/deployment-promotion-identity.mjs self-test && node scripts/staging-convergence-batch.mjs self-test && node scripts/staging-convergence-pr.mjs self-test && node scripts/staging-convergence-audit-attest.mjs self-test && node scripts/staging-convergence-agent.mjs self-test'
}
gate_main "$@"
