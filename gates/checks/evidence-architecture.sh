#!/usr/bin/env bash
set -euo pipefail
GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"
GATE_ID='evidence-architecture'
GATE_NAME='Unified Evidence source/provider architecture and migration ledger'
GATE_COMMAND='node scripts/evidence/architecture-selftest.mjs && node scripts/repository-analytics-acceptance-evidence.mjs self-test && node scripts/evidence/selftest.mjs'
GATE_SUCCESS='collection is source/type oriented; Issue scope only selects historical data bindings, and no retired envelope/collector path remains'
GATE_FAILURE='a dedicated Issue-specific collection path (direct or wrapped), retired envelope/CLI route, or incomplete migration ledger was found'
GATE_REPAIR='move collection into a generic provider or a data-only SOURCE_BINDINGS row with a codec; do not wrap the retired collector, route by Issue ID, or restore a workflow allowlist'
GATE_OWNER='scripts/evidence/architecture-rules.mjs + scripts/evidence/architecture-selftest.mjs + scripts/evidence/selftest.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/acceptance-4117-pr-evidence.mjs'
  'scripts/acceptance-ci-evidence.mjs'
  'scripts/acceptance-executor.mjs'
  'scripts/acceptance-pr-ci-triad.mjs'
  'scripts/acceptance-pr-pages-migration-evidence.mjs'
  'scripts/acceptance-pr-web-quality-receipt.mjs'
  'scripts/acceptance-quality-policy-readback.mjs'
  'scripts/acceptance-staging-batch-pr-evidence.mjs'
  'scripts/lib/agent/tasks/acceptance.mjs'
  'scripts/repository-analytics-acceptance-evidence.mjs'
  'scripts/evidence/**'
  '.github/workflows/agent-sc-acceptance.yml'
  '.github/workflows/**'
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
  'scripts/generate-repo-metrics.mjs'
  'scripts/github-comment-command.mjs'
  'scripts/issue-*'
  'scripts/lib/agent/**'
  'scripts/metrics-replay-denial-receipt.mjs'
  'scripts/mirror-container-images.sh'
  'scripts/protocol-gate.mjs'
  'scripts/repository-analytics/**'
  'scripts/repository-health-applicability.mjs'
  'scripts/requirement-acceptance.mjs'
  'scripts/run-*'
  'scripts/staging-*'
  'scripts/verification-full-regression-evidence.mjs'
  'scripts/verification-tier-policy.mjs'
  'scripts/workflow-conventions.mjs'
)
GATE_REQUIRES=('git' 'node')
gate_check() {
  gate_require_command node "Install Node.js to verify evidence architecture." || return $?
  gate_require_path './scripts/evidence/architecture-selftest.mjs' "Restore the evidence architecture selftest." || return $?
  gate_require_path './scripts/evidence/architecture-rules.mjs' "Restore the canonical evidence architecture detector." || return $?
  gate_require_path './scripts/evidence/selftest.mjs' "Restore the canonical evidence infrastructure selftest." || return $?
  gate_require_path './scripts/repository-analytics-acceptance-evidence.mjs' "Restore the Repository Analytics acceptance evidence collector." || return $?
  gate_run_invariant node scripts/evidence/architecture-selftest.mjs || return $?
  gate_run_invariant node scripts/repository-analytics-acceptance-evidence.mjs self-test || return $?
  gate_run_invariant node scripts/evidence/selftest.mjs || return $?
}
gate_main "$@"
