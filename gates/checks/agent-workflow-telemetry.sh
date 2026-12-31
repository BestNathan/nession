#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='agent-workflow-telemetry'
GATE_NAME='Agent workflow telemetry contract'
GATE_COMMAND='node scripts/agent-workflow-telemetry.mjs self-test && node scripts/agent-workflow-telemetry-contract.mjs self-test && node scripts/agent-workflow-telemetry-contract.mjs check && node scripts/agent-telemetry-ingest.mjs self-test && node scripts/agent-telemetry-reconcile.mjs self-test && node scripts/agent-telemetry-reconcile-race-selftest.mjs && node scripts/agent-experiment-report.mjs self-test'
GATE_SUCCESS='Agent workflows emit canonical telemetry and are covered by metrics ingest'
GATE_FAILURE='an Agent workflow is missing canonical telemetry, stable identity, or metrics-ingest coverage'
GATE_REPAIR='load nession-agent-workflow-metrics, emit an agent-telemetry artifact, and register the top-level workflow with Metrics Ingest'
GATE_OWNER='scripts/agent-workflow-telemetry-contract.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/agent-experiment-report.mjs'
  'scripts/agent-telemetry-ingest.mjs'
  'scripts/agent-telemetry-reconcile-race-selftest.mjs'
  'scripts/agent-telemetry-reconcile.mjs'
  'scripts/agent-workflow-telemetry-contract.mjs'
  'scripts/agent-workflow-telemetry.mjs'
  'scripts/lib/agent/telemetry/execution-trace.mjs'
  'scripts/lib/agent/telemetry/experiment-report-selftest.mjs'
  'scripts/lib/agent/telemetry/experiment-report.mjs'
  'scripts/run-store-integrity.mjs'
  'scripts/workflow-conventions.mjs'
  '.github/workflows/**'
  'scripts/lib/agent/telemetry/execution-event.mjs'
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
  gate_require_command node "Install Node.js and rerun the gate." || return $?
  gate_run_invariant bash -c 'node scripts/agent-workflow-telemetry.mjs self-test && node scripts/agent-workflow-telemetry-contract.mjs self-test && node scripts/agent-workflow-telemetry-contract.mjs check && node scripts/agent-telemetry-ingest.mjs self-test && node scripts/agent-telemetry-reconcile.mjs self-test && node scripts/agent-telemetry-reconcile-race-selftest.mjs && node scripts/agent-experiment-report.mjs self-test'
}

gate_main "$@"
