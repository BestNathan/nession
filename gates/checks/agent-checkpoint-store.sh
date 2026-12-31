#!/usr/bin/env bash
set -euo pipefail
GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"
GATE_ID='agent-checkpoint-store'
GATE_NAME='Encrypted Agent checkpoint Store integrity'
GATE_COMMAND='node scripts/lib/agent/store/ingest-selftest.mjs && node scripts/lib/agent/store/remote-selftest.mjs && node scripts/lib/agent/providers/claude-store-remote-selftest.mjs'
GATE_SUCCESS='encrypted checkpoint provenance, append-only CAS and restore fixtures pass'
GATE_FAILURE='checkpoint authentication, provenance, CAS or restoration invariant failed'
GATE_REPAIR='fix checkpoint Store contract without bypassing ciphertext authentication or concurrency'
GATE_OWNER='scripts/lib/agent/store/ingest.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/lib/agent/harness/contract.mjs'
  'scripts/lib/agent/orchestration/outbox.mjs'
  'scripts/lib/agent/providers/claude-native-store.mjs'
  'scripts/lib/agent/providers/claude-store-bridge.mjs'
  'scripts/lib/agent/providers/claude-store-remote-selftest.mjs'
  'scripts/lib/agent/store/checkpoint.mjs'
  'scripts/lib/agent/store/ingest-selftest.mjs'
  'scripts/lib/agent/store/ingest.mjs'
  'scripts/lib/agent/store/remote-selftest.mjs'
  'scripts/lib/agent/store/remote.mjs'
  'scripts/collect-repo-health.mjs'
  'scripts/e2e-full-applicability.mjs'
  'scripts/generate-repo-metrics.mjs'
  'scripts/lib/agent/**'
  'scripts/protocol-gate.mjs'
  'scripts/repository-analytics/**'
  'scripts/repository-health-applicability.mjs'
  'scripts/run-store-cas-push.mjs'
  'scripts/run-store-integrity.mjs'
  'scripts/run-store-receipt-verify.mjs'
)
GATE_REQUIRES=('git' 'node')
gate_check() {
  gate_require_command node "Install Node.js to run provider contract fixtures." || return $?
  gate_run_invariant node scripts/lib/agent/store/ingest-selftest.mjs && node scripts/lib/agent/store/remote-selftest.mjs && node scripts/lib/agent/providers/claude-store-remote-selftest.mjs
}
gate_main "$@"
