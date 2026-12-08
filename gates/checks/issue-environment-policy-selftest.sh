#!/usr/bin/env bash
set -euo pipefail
GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"
GATE_ID='issue-environment-policy-selftest'
GATE_NAME='Issue environment lifecycle and deployment admission policy'
GATE_COMMAND='node --test scripts/issue-environment-lifecycle.test.mjs scripts/issue-environment-admission.test.mjs scripts/issue-environment-command.test.mjs scripts/issue-environment-developer.test.mjs scripts/issue-environment-writer.test.mjs scripts/issue-environment-proof.test.mjs scripts/issue-environment-cleanup-observe.test.mjs'
GATE_SUCCESS='slot changes are fenced by Issue, allocation and intent, and admission requires exact-head authenticated proof'
GATE_FAILURE='the Issue environment policy admitted a stale transition or invalid evidence, or rejected a valid fixture'
GATE_REPAIR='repair the lifecycle or evidence policy and preserve the exact-source negative fixtures'
GATE_OWNER='scripts/issue-environment-lifecycle.mjs + scripts/issue-environment-admission.mjs'
GATE_MATCH_MODE='loose'
GATE_INPUTS=(
  'scripts/issue-environment-*.mjs'
  'scripts/ci/snapshot-provenance.mjs'
  'scripts/ci/quality-scope.mjs'
  'scripts/deployment-attestation-ingest.mjs'
  'scripts/deployment-identity-policy.mjs'
  'scripts/development-environment-topology.mjs'
  'scripts/gitops-storage-contract.mjs'
  'scripts/requirement-acceptance.mjs'
  'gates/lib/impact.mjs'
)
GATE_REQUIRES=('git' 'node')
gate_check() {
  gate_require_command node "Install Node.js to verify Issue environment policy." || return $?
  gate_require_command git "Install Git to verify exact-head deployment applicability." || return $?
  gate_run_invariant node --test scripts/issue-environment-lifecycle.test.mjs scripts/issue-environment-admission.test.mjs scripts/issue-environment-command.test.mjs scripts/issue-environment-developer.test.mjs scripts/issue-environment-writer.test.mjs scripts/issue-environment-proof.test.mjs scripts/issue-environment-cleanup-observe.test.mjs
}
gate_main "$@"
