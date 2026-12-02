#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='e2e-failure-analysis-selftest'
GATE_NAME='E2E failure diagnosis contract, dispatch outbox and read-only runner'
GATE_COMMAND='node scripts/lib/agent/selftest.mjs && node scripts/e2e-failure-analysis-agent.mjs self-test && node scripts/lib/agent/orchestration/e2e-failure-dispatch.mjs self-test && node scripts/e2e-failure-analysis-run-inventory.mjs self-test && node scripts/lib/agent/orchestration/e2e-failure-ledger.mjs self-test && node scripts/e2e-failure-analysis-dispatch.mjs self-test && node scripts/e2e-failure-analysis-outbox.mjs self-test && node scripts/lib/agent/publisher/e2e-failure-bug.mjs self-test && node scripts/e2e-failure-analysis-publish.mjs self-test'
GATE_SUCCESS='the bounded diagnosis contract binds host identity and the outbox never proves absence from an incomplete inventory'
GATE_FAILURE='the diagnosis contract, durable dispatch ledger, complete-inventory proof or the read-only analysis runner accepted or emitted an invalid outcome'
GATE_REPAIR='fix the diagnosis contract/outbox/inventory/runner; never weaken the schema, lease fence, host identity binding or completeness proof'
GATE_OWNER='scripts/lib/agent/tasks/e2e-failure-analysis.mjs'

gate_check() {
  gate_require_command node "Install Node.js and rerun the diagnosis self-tests." || return $?
  gate_run_invariant bash -c 'node scripts/lib/agent/selftest.mjs && node scripts/e2e-failure-analysis-agent.mjs self-test && node scripts/lib/agent/orchestration/e2e-failure-dispatch.mjs self-test && node scripts/e2e-failure-analysis-run-inventory.mjs self-test && node scripts/lib/agent/orchestration/e2e-failure-ledger.mjs self-test && node scripts/e2e-failure-analysis-dispatch.mjs self-test && node scripts/e2e-failure-analysis-outbox.mjs self-test && node scripts/lib/agent/publisher/e2e-failure-bug.mjs self-test && node scripts/e2e-failure-analysis-publish.mjs self-test'
}

gate_main "$@"
