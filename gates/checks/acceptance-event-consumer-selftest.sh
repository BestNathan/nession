#!/usr/bin/env bash
set -euo pipefail
GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"
GATE_ID='acceptance-event-consumer-selftest'
GATE_NAME='Trusted source-attested Acceptance event consumer'
GATE_COMMAND='node scripts/acceptance-event-consumer-selftest.mjs'
GATE_SUCCESS='forged or stale sources and plan mismatches never execute Agent; canonical updater reused'
GATE_FAILURE='untrusted external task can invoke privileged Acceptance evaluator'
GATE_REPAIR='repair scripts/acceptance-event-consumer.mjs and main-owned workflow without weakening exact-source checks'
GATE_OWNER='scripts/acceptance-event-consumer.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/acceptance-event-consumer-selftest.mjs'
  'scripts/acceptance-event-consumer.mjs'
  'scripts/acceptance-event-relay-core.mjs'
  'scripts/acceptance-event-relay.mjs'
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
  'scripts/requirement-acceptance.mjs'
  'scripts/run-*'
  'scripts/staging-*'
  'scripts/verification-full-regression-evidence.mjs'
  'scripts/verification-tier-policy.mjs'
  'scripts/workflow-conventions.mjs'
)
GATE_REQUIRES=('node')
gate_check() {
  gate_require_command node "Install Node.js 24 or newer." || return $?
  gate_require_path './scripts/acceptance-event-consumer-selftest.mjs' "Restore consumer fixtures." || return $?
  gate_run_invariant node scripts/acceptance-event-consumer-selftest.mjs
}
gate_main "$@"
