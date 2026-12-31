#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='controller-bug-dispatch-selftest'
GATE_NAME='Authenticated bug dispatch controller negative fixtures'
GATE_COMMAND='node scripts/lib/agent/orchestration/controller-bug-dispatch-selftest.mjs'
GATE_SUCCESS='authenticated bug dispatch negative fixtures passed'
GATE_FAILURE='controller bug dispatch contract failed'
GATE_REPAIR='repair bug dispatch verification in scripts/lib/agent/orchestration and rerun this gate'
GATE_OWNER='scripts/lib/agent/orchestration/controller-bug-dispatch-selftest.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  '.github/workflows/**'
  '.github/actions/**'
  'scripts/lib/agent/orchestration/**'
  'scripts/lib/agent/store/**'
  'gates/lib/catalog.mjs'
  'gates/lib/impact.mjs'
  'scripts/collect-repo-health.mjs'
  'scripts/e2e-full-applicability.mjs'
  'scripts/generate-repo-metrics.mjs'
  'scripts/lib/agent/harness/contract.mjs'
  'scripts/lib/agent/prompt/index.mjs'
  'scripts/lib/agent/providers/cursor-native-store.mjs'
  'scripts/lib/agent/providers/model-selection.mjs'
  'scripts/lib/agent/publisher/controlled-proposal.mjs'
  'scripts/lib/agent/publisher/patch-preflight.mjs'
  'scripts/lib/agent/publisher/publication-readback.mjs'
  'scripts/lib/agent/publisher/qwen-repair-intent.mjs'
  'scripts/lib/agent/publisher/qwen-repair-prewrite-failure.mjs'
  'scripts/lib/agent/publisher/store-intent.mjs'
  'scripts/lib/agent/reviewer/pr-admission.mjs'
  'scripts/lib/agent/reviewer/qwen-pr-admission.mjs'
  'scripts/lib/agent/tasks/model-json.mjs'
  'scripts/lib/agent/tasks/review.mjs'
  'scripts/lib/agent/workflow/contract.mjs'
  'scripts/repository-analytics/canonical.mjs'
  'scripts/repository-analytics/fact-resolver.mjs'
  'scripts/repository-analytics/fact-store.mjs'
  'scripts/repository-analytics/git-stats.mjs'
  'scripts/repository-analytics/history.mjs'
  'scripts/repository-analytics/inventory.mjs'
  'scripts/repository-analytics/line-map.mjs'
  'scripts/repository-analytics/parser-worker.mjs'
  'scripts/repository-analytics/pipeline.mjs'
  'scripts/repository-analytics/reconcile.mjs'
  'scripts/repository-analytics/record.mjs'
  'scripts/repository-analytics/semantic-flow.mjs'
  'scripts/repository-analytics/semantic.mjs'
  'scripts/repository-analytics/series.mjs'
  'scripts/repository-analytics/snapshot.mjs'
  'scripts/repository-analytics/stock-engine.mjs'
  'scripts/repository-analytics/summary.mjs'
  'scripts/repository-analytics/tree-parser.mjs'
  'scripts/repository-health-applicability.mjs'
  'scripts/run-store-cas-push.mjs'
  'scripts/run-store-integrity.mjs'
  'scripts/run-store-receipt-verify.mjs'
)
GATE_REQUIRES=('node')

gate_check() {
  gate_require_command node "Install Node.js and rerun the gate." || return $?
  gate_require_path "./scripts/lib/agent/orchestration/controller-bug-dispatch-selftest.mjs" \
    "Restore scripts/lib/agent/orchestration/controller-bug-dispatch-selftest.mjs." || return $?
  gate_run_invariant node scripts/lib/agent/orchestration/controller-bug-dispatch-selftest.mjs
}

gate_main "$@"
