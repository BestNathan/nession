#!/usr/bin/env bash
set -euo pipefail
GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"
GATE_ID='run-store-inventory'
GATE_NAME='Trusted orphan Store writer and source dependency inventory'
GATE_COMMAND='node scripts/metrics-replay-source.mjs self-test && node scripts/metrics-replay-denial-receipt.mjs && node scripts/run-store-inventory.mjs self-test && node scripts/run-store-inventory.mjs check && node scripts/run-store-policy.mjs self-test && node scripts/run-store-policy-observability-receipt.mjs && node scripts/run-store-policy.mjs verify-baseline && node scripts/run-store-governance-live.mjs self-test'
GATE_SUCCESS='all Store refs, privileged writers, sources, token origins and dependencies classified'
GATE_FAILURE='unclassified orphan writer/ref/source or unsupported live enforcement assertion'
GATE_REPAIR='update the canonical scripts/run-store-inventory.json and verified producer workflow contract'
GATE_OWNER='scripts/run-store-inventory.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/audit-live-run-stores.mjs'
  'scripts/lib/metrics-repository-contract.mjs'
  'scripts/metrics-replay-denial-receipt.mjs'
  'scripts/metrics-replay-source.mjs'
  'scripts/run-store-governance-live.mjs'
  'scripts/run-store-integrity.mjs'
  'scripts/run-store-inventory.json'
  'scripts/run-store-inventory.mjs'
  'scripts/run-store-policy-observability-receipt.mjs'
  'scripts/run-store-policy.mjs'
  '.github/workflows/**'
  'scripts/run-store-migration-baseline.json'
  'scripts/repository-analytics/canonical.mjs'
  'scripts/repository-analytics/git-stats.mjs'
  'scripts/repository-analytics/history.mjs'
  'scripts/repository-analytics/inventory.mjs'
  'scripts/repository-analytics/line-map.mjs'
  'scripts/repository-analytics/record.mjs'
  'scripts/repository-analytics/semantic.mjs'
  'scripts/repository-analytics/series.mjs'
  'scripts/repository-analytics/snapshot.mjs'
  'scripts/repository-analytics/tree-parser.mjs'
)
GATE_REQUIRES=('node')
gate_check() {
  gate_require_command node "Install Node.js and rerun orphan Store Inventory Gate." || return $?
  gate_run_invariant node scripts/metrics-replay-source.mjs self-test &&
  # GATE_COMMAND declared this receipt self-test but never ran it; the declared
  # command and the executed one must not drift apart.
  gate_run_invariant node scripts/metrics-replay-denial-receipt.mjs &&
    gate_run_invariant node scripts/run-store-inventory.mjs self-test &&
    gate_run_invariant node scripts/run-store-inventory.mjs check &&
    gate_run_invariant node scripts/run-store-policy.mjs self-test &&
    gate_run_invariant node scripts/run-store-policy-observability-receipt.mjs &&
    gate_run_invariant node scripts/run-store-policy.mjs verify-baseline &&
    gate_run_invariant node scripts/run-store-governance-live.mjs self-test
}
gate_main "$@"
