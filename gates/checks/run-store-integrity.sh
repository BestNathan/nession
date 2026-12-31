#!/usr/bin/env bash
set -euo pipefail
GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"
GATE_ID='run-store-integrity'
GATE_NAME='Run Store immutable Git history and staged delta integrity'
GATE_COMMAND='node scripts/run-store-governance-live.mjs self-test && node scripts/run-store-integrity-selftest.mjs && node scripts/audit-live-run-stores-selftest.mjs && node scripts/run-store-audit-runbook-selftest.mjs && node scripts/run-store-cas-push-selftest.mjs && node scripts/run-store-receipt-verify-selftest.mjs && node scripts/run-store-receipt-live-selftest.mjs && node scripts/run-store-agent-disposable-selftest.mjs && node scripts/run-store-fixture-evidence-selftest.mjs && node scripts/run-store-cas-matrix.mjs self-test && node scripts/run-store-integrity-drill.mjs self-test && node scripts/run-store-five-mode-evidence.mjs self-test && node scripts/run-store-sigstore-checkpoint.mjs self-test && node scripts/run-store-sigstore-audit.mjs self-test && node scripts/e2e-push-evidence-concurrency-selftest.mjs'
GATE_SUCCESS='Run Store CAS concurrency/replay/collision, immutable history, receipt binding and disposable agent-store fixtures pass'
GATE_FAILURE='a fast-forward rewrite, record deletion, unclassified change or anchor violation was accepted'
GATE_REPAIR='repair scripts/run-store-integrity.mjs without relaxing immutable Run Records'
GATE_OWNER='scripts/run-store-integrity.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/acceptance-postrun-waker-selftest.mjs'
  'scripts/audit-live-run-stores-selftest.mjs'
  'scripts/audit-live-run-stores.mjs'
  'scripts/e2e-push-evidence-concurrency-selftest.mjs'
  'scripts/lib/metrics-repository-contract.mjs'
  'scripts/repository-analytics/record.mjs'
  'scripts/run-store-agent-disposable-selftest.mjs'
  'scripts/run-store-audit-runbook-selftest.mjs'
  'scripts/run-store-cas-matrix.mjs'
  'scripts/run-store-cas-push-selftest.mjs'
  'scripts/run-store-cas-push.mjs'
  'scripts/run-store-five-mode-evidence.mjs'
  'scripts/run-store-fixture-evidence-selftest.mjs'
  'scripts/run-store-governance-live.mjs'
  'scripts/run-store-integrity-drill.mjs'
  'scripts/run-store-integrity-selftest.mjs'
  'scripts/run-store-integrity.mjs'
  'scripts/run-store-policy-observability-receipt.mjs'
  'scripts/run-store-policy.mjs'
  'scripts/run-store-receipt-live-selftest.mjs'
  'scripts/run-store-receipt-live.mjs'
  'scripts/run-store-receipt-verify-selftest.mjs'
  'scripts/run-store-receipt-verify.mjs'
  'scripts/run-store-sigstore-audit.mjs'
  'scripts/run-store-sigstore-checkpoint.mjs'
  'gates/lib/catalog.mjs'
  'gates/lib/impact.mjs'
  'scripts/collect-repo-health.mjs'
  'scripts/e2e-full-applicability.mjs'
  'scripts/generate-repo-metrics.mjs'
  'scripts/issue-e2e-closure-wake.mjs'
  'scripts/issue-e2e-contract.mjs'
  'scripts/issue-e2e-projection-receipt.mjs'
  'scripts/issue-e2e-reconcile.mjs'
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
  'scripts/repository-analytics/semantic-flow.mjs'
  'scripts/repository-analytics/semantic.mjs'
  'scripts/repository-analytics/series.mjs'
  'scripts/repository-analytics/snapshot.mjs'
  'scripts/repository-analytics/stock-engine.mjs'
  'scripts/repository-analytics/summary.mjs'
  'scripts/repository-analytics/tree-parser.mjs'
  'scripts/repository-health-applicability.mjs'
)
GATE_REQUIRES=('git' 'jq' 'node')
gate_check() {
  gate_require_command git "Install Git to validate Run Store ancestry." || return $?
  gate_require_command jq "Install jq for the Run Store post-run evidence fixtures." || return $?
  gate_require_command node "Install Node.js to run Git integrity fixtures." || return $?
  gate_run_invariant node scripts/run-store-governance-live.mjs self-test && node scripts/run-store-integrity-selftest.mjs && node scripts/audit-live-run-stores-selftest.mjs && node scripts/run-store-audit-runbook-selftest.mjs && node scripts/run-store-cas-push-selftest.mjs && node scripts/run-store-receipt-verify-selftest.mjs && node scripts/run-store-receipt-live-selftest.mjs && node scripts/run-store-agent-disposable-selftest.mjs && node scripts/run-store-fixture-evidence-selftest.mjs && node scripts/run-store-cas-matrix.mjs self-test && node scripts/run-store-integrity-drill.mjs self-test && node scripts/run-store-five-mode-evidence.mjs self-test && node scripts/run-store-sigstore-checkpoint.mjs self-test && node scripts/run-store-sigstore-audit.mjs self-test && node scripts/e2e-push-evidence-concurrency-selftest.mjs
}
gate_main "$@"
