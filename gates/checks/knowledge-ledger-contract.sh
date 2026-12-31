#!/usr/bin/env bash
set -euo pipefail
GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"
GATE_ID='knowledge-ledger-contract'
GATE_NAME='Knowledge ledger schema and immutable-history detector'
GATE_COMMAND='node scripts/knowledge-ledger-contract.mjs self-test && node scripts/knowledge-ledger-publish.mjs self-test && node scripts/knowledge-publisher-request.mjs self-test && node scripts/knowledge-proposal-cleanup.mjs self-test && node scripts/knowledge-publisher-policy.mjs self-test && node scripts/knowledge-canary-probe.mjs self-test'
GATE_SUCCESS='frontmatter, topic/category index, global changelog and safe Git publication pass fixtures'
GATE_FAILURE='knowledge frontmatter/index/changelog contract failed'
GATE_REPAIR='repair the canonical knowledge-ledger-contract.mjs rules and negative fixtures'
GATE_OWNER='scripts/knowledge-ledger-contract.mjs + docs/engineering/knowledge-ledger.md'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'docs/engineering/knowledge-ledger.md'
  'pages/scripts/knowledge-project.mjs'
  'scripts/knowledge-canary-probe.mjs'
  'scripts/knowledge-ledger-contract.mjs'
  'scripts/knowledge-ledger-publish.mjs'
  'scripts/knowledge-proposal-cleanup.mjs'
  'scripts/knowledge-publisher-policy.mjs'
  'scripts/knowledge-publisher-request.mjs'
  'docs/knowledge/**'
)
GATE_REQUIRES=('git' 'node')
gate_check() {
  gate_require_command node "Install Node.js to verify the ledger." || return $?
  gate_require_command git "Install Git for the history mutation fixtures." || return $?
  node scripts/knowledge-ledger-contract.mjs self-test || return 1
  node scripts/knowledge-ledger-publish.mjs self-test || return 1
  node scripts/knowledge-publisher-request.mjs self-test || return 1
  node scripts/knowledge-proposal-cleanup.mjs self-test || return 1
  node scripts/knowledge-publisher-policy.mjs self-test || return 1
  gate_run_invariant node scripts/knowledge-canary-probe.mjs self-test
}
gate_main "$@"
