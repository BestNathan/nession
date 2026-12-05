#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='e2e-failure-analysis-selftest'
GATE_NAME='E2E failure diagnosis contract, dispatch outbox and read-only runner'
GATE_COMMAND='node scripts/lib/agent/selftest.mjs && node scripts/e2e-failure-analysis-agent.mjs self-test && node scripts/lib/agent/orchestration/e2e-failure-dispatch.mjs self-test && node scripts/e2e-failure-analysis-run-inventory.mjs self-test && node scripts/lib/agent/orchestration/e2e-failure-ledger.mjs self-test && node scripts/e2e-failure-analysis-dispatch.mjs self-test && node scripts/e2e-failure-analysis-outbox.mjs self-test && node scripts/lib/agent/publisher/e2e-failure-bug.mjs self-test && node scripts/e2e-failure-analysis-publish.mjs self-test && node scripts/e2e-failure-migration-audit.mjs self-test && node scripts/e2e-failure-replay-consume.mjs self-test && node scripts/e2e-failure-incident.mjs self-test'
GATE_SUCCESS='the bounded diagnosis contract binds host identity and the outbox never proves absence from an incomplete inventory'
GATE_FAILURE='the diagnosis contract, durable dispatch ledger, complete-inventory proof or the read-only analysis runner accepted or emitted an invalid outcome'
GATE_REPAIR='fix the diagnosis contract/outbox/inventory/runner; never weaken the schema, lease fence, host identity binding or completeness proof'
GATE_OWNER='scripts/lib/agent/tasks/e2e-failure-analysis.mjs'
GATE_MATCH_MODE='loose'
GATE_INPUTS=(
  'scripts/agent-workflow-telemetry.mjs'
  'scripts/e2e-failure-admission.mjs'
  'scripts/e2e-failure-analysis-agent.mjs'
  'scripts/e2e-failure-analysis-dispatch.mjs'
  'scripts/e2e-failure-analysis-outbox.mjs'
  'scripts/e2e-failure-analysis-publish.mjs'
  'scripts/e2e-failure-migration-audit.mjs'
  'scripts/e2e-failure-replay-consume.mjs'
  'scripts/e2e-failure-incident.mjs'
  'scripts/e2e-failure-replay.mjs'
  'scripts/e2e-failure-replay-profile.mjs'
  'scripts/e2e-failure-analysis-run-inventory.mjs'
  'scripts/e2e-regression-policy.mjs'
  'scripts/issue-contract.mjs'
  'scripts/lib/agent/issue-audit-tree.mjs'
  'scripts/lib/agent/orchestration/e2e-failure-dispatch.mjs'
  'scripts/lib/agent/orchestration/e2e-failure-ledger.mjs'
  'scripts/lib/agent/prompt/index.mjs'
  'scripts/lib/agent/provider-smoke.mjs'
  'scripts/lib/agent/providers/claude-code.mjs'
  'scripts/lib/agent/providers/cursor.mjs'
  'scripts/lib/agent/publisher/e2e-failure-bug.mjs'
  'scripts/lib/agent/selftest.mjs'
  'scripts/lib/agent/tasks/acceptance.mjs'
  'scripts/lib/agent/tasks/e2e-failure-analysis.mjs'
  'scripts/lib/agent/tasks/issue-audit.mjs'
  'scripts/lib/agent/tasks/model-json.mjs'
  'scripts/lib/agent/telemetry/execution-trace.mjs'
  'scripts/lib/agent/telemetry/prompt.mjs'
  'scripts/lib/agent/telemetry/run-name.mjs'
  'scripts/lib/agent/tools/gh/issue/comment.mjs'
  'scripts/lib/agent/tools/gh/issue/read.mjs'
  'scripts/lib/agent/tools/gh/issue/selftest.mjs'
  'scripts/lib/agent/tools/gh/issue/update.mjs'
  'scripts/run-store-cas-push.mjs'
  'scripts/staging-convergence-audit-attest.mjs'
  'scripts/staging-convergence-batch.mjs'
)
GATE_REQUIRES=('node')

gate_check() {
  gate_require_command node "Install Node.js and rerun the diagnosis self-tests." || return $?
  gate_run_invariant bash -c 'node scripts/lib/agent/selftest.mjs && node scripts/e2e-failure-analysis-agent.mjs self-test && node scripts/lib/agent/orchestration/e2e-failure-dispatch.mjs self-test && node scripts/e2e-failure-analysis-run-inventory.mjs self-test && node scripts/lib/agent/orchestration/e2e-failure-ledger.mjs self-test && node scripts/e2e-failure-analysis-dispatch.mjs self-test && node scripts/e2e-failure-analysis-outbox.mjs self-test && node scripts/lib/agent/publisher/e2e-failure-bug.mjs self-test && node scripts/e2e-failure-analysis-publish.mjs self-test && node scripts/e2e-failure-migration-audit.mjs self-test && node scripts/e2e-failure-replay-consume.mjs self-test && node scripts/e2e-failure-incident.mjs self-test'
}

gate_main "$@"
