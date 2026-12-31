#!/usr/bin/env bash
set -euo pipefail
GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"
GATE_ID='e2e-browser-report-selftest'
GATE_NAME='e2e browser report selftest'
GATE_COMMAND='node e2e/runner/drivers/browser-report.mjs self-test'
GATE_SUCCESS='canonical e2e-browser-report-selftest contract passes its checks'
GATE_FAILURE='canonical e2e-browser-report-selftest invariant or fixture failed'
GATE_REPAIR='fix e2e/runner/drivers/browser-report.mjs and its fixtures; do not bypass the detection'
GATE_OWNER='e2e/runner/drivers/browser-report.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'e2e/runner/drivers/browser-report.mjs'
  'scripts/e2e-failure-admission-ingest.mjs'
  'scripts/e2e-failure-admission.mjs'
  'scripts/e2e-failure-intake-contract.mjs'
  'scripts/e2e-full-failure-ingest.mjs'
  'scripts/e2e-full-failure-manifest.mjs'
  'scripts/e2e-full-v2-controller.mjs'
  'scripts/e2e-full-v2-live.mjs'
  'scripts/e2e-regression-policy.mjs'
  'scripts/lib/agent/orchestration/e2e-failure-ledger.mjs'
  'scripts/lib/full-regression-v2/failure-intake.mjs'
  'scripts/lib/full-regression-v2/projection.mjs'
  'scripts/lib/full-regression-v2/reconcile.mjs'
  'scripts/lib/full-regression-v2/release.mjs'
  'scripts/lib/full-regression-v2/schedule.mjs'
  'scripts/lib/full-regression-v2/schema.mjs'
  'scripts/main-full-release-gate.mjs'
  '.github/workflows/e2e-full-failure-ingest.yml'
  '.github/workflows/e2e-full-regression.yml'
  'gates/lib/catalog.mjs'
  'gates/lib/impact.mjs'
  'scripts/ci/chrome-linux-runtime/contract.json'
  'scripts/collect-repo-health.mjs'
  'scripts/e2e-full-applicability.mjs'
  'scripts/evidence/chrome-native-contract.mjs'
  'scripts/evidence/chrome-native-receipt.mjs'
  'scripts/evidence/contract.mjs'
  'scripts/evidence/full-failure-intake.mjs'
  'scripts/evidence/projections.mjs'
  'scripts/evidence/providers/chrome-canary.mjs'
  'scripts/evidence/providers/provider-helpers.mjs'
  'scripts/evidence/reader.mjs'
  'scripts/generate-repo-metrics.mjs'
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
  'scripts/verification-full-regression-evidence.mjs'
)
GATE_REQUIRES=('node')
gate_check() {
  gate_require_command node "Install Node.js to evaluate this Gate." || return $?
  gate_require_path './e2e/runner/drivers/browser-report.mjs' "Restore e2e/runner/drivers/browser-report.mjs." || return $?
  gate_run_invariant node e2e/runner/drivers/browser-report.mjs self-test
  gate_run_invariant node scripts/e2e-full-failure-manifest.mjs self-test
  gate_require_path './scripts/main-full-release-gate.mjs' 'Restore Main Full release verification policy.' || return $?
  # Fail closed if a release cannot prove exact-Main-SHA Full / per-ID receipts.
  gate_run_invariant node scripts/main-full-release-gate.mjs self-test
  gate_run_invariant node scripts/e2e-failure-intake-contract.mjs self-test
  gate_run_invariant node scripts/e2e-full-failure-ingest.mjs self-test
  gate_run_invariant node scripts/lib/agent/orchestration/e2e-failure-ledger.mjs self-test
  gate_run_invariant node scripts/e2e-failure-admission-ingest.mjs self-test
  gate_run_invariant node scripts/e2e-full-v2-controller.mjs self-test
  gate_run_invariant node scripts/e2e-full-v2-live.mjs self-test
}
gate_main "$@"
