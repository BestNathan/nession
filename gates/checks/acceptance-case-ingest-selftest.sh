#!/usr/bin/env bash
set -euo pipefail
GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"
GATE_ID='acceptance-case-ingest-selftest'
GATE_NAME='acceptance case ingest selftest'
GATE_COMMAND='node scripts/acceptance-case-ingest.mjs self-test && python3 scripts/evidence/issue-session-broker.py self-test && node --test scripts/evidence/git-order-probe.test.mjs && node e2e/acceptance/cases/1828/SC-01/verify.js --self-test'
GATE_SUCCESS='canonical Case Ingest contract and live Case source/writer/consumer security negative fixtures pass'
GATE_FAILURE='canonical acceptance-case-ingest-selftest invariant or fixture failed'
GATE_REPAIR='fix scripts/acceptance-case-ingest.mjs and its fixtures; do not bypass the detection'
GATE_OWNER='scripts/acceptance-case-ingest.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'e2e/acceptance/cases/1828/SC-01/verify.js'
  'e2e/acceptance/shared/protocol-online-agent.js'
  'scripts/acceptance-case-ingest.mjs'
  'scripts/evidence/issue-session-case.mjs'
  'scripts/evidence/issue-session-execute.mjs'
  'scripts/evidence/issue-session-broker.py'
  'scripts/evidence/git-order-probe.mjs'
  'scripts/evidence/git-order-probe.test.mjs'
  'scripts/evidence/git_order_probe.py'
  'scripts/evidence/issue-session-model.py'
  'scripts/evidence/chrome-staging-case.mjs'
  'scripts/evidence/chrome-staging-execute.mjs'
  'scripts/evidence/staging-mcp-case-binding.mjs'
  'scripts/acceptance-executor.mjs'
  'scripts/deployment-attestation-ingest.mjs'
  'scripts/deployment-identity-policy.mjs'
  'scripts/requirement-acceptance.mjs'
  'scripts/run-record-artifact-evidence.mjs'
  'scripts/run-record-index-contract.mjs'
  '.github/workflows/agent-sc-acceptance.yml'
  '.github/workflows/ci-quality.yml'
  '.github/workflows/e2e-full-failure-ingest.yml'
  '.github/workflows/e2e-full-regression.yml'
  'design/scripts/browser-design-catalog.mjs'
  'e2e/acceptance/cases/1828/SC-01/**'
  'e2e/acceptance/contract/cases.mjs'
  'e2e/acceptance/evaluator/native-manager-environment.mjs'
  'e2e/acceptance/evaluator/run-case.mjs'
  'e2e/runner/**'
  'pages/scripts/**'
  'scripts/acceptance-*'
  'scripts/agent-*'
  'scripts/ci/**'
  'scripts/collect-repo-health.mjs'
  'scripts/deployment-*'
  'scripts/development-environment-topology.mjs'
  'scripts/e2e-*'
  'scripts/evidence/**'
  'scripts/generate-repo-metrics.mjs'
  'scripts/github-comment-command.mjs'
  'scripts/issue-*'
  'scripts/lib/agent/**'
  'scripts/metrics-replay-denial-receipt.mjs'
  'scripts/mirror-container-images.sh'
  'scripts/protocol-gate.mjs'
  'scripts/repository-analytics-acceptance-evidence.mjs'
  'scripts/repository-analytics/**'
  'scripts/repository-health-applicability.mjs'
  'scripts/run-*'
  'scripts/staging-*'
  'scripts/verification-full-regression-evidence.mjs'
  'scripts/verification-tier-policy.mjs'
  'scripts/workflow-conventions.mjs'
)
GATE_REQUIRES=('node' 'python3')
gate_check() {
  gate_require_command node "Install Node.js to evaluate this Gate." || return $?
  gate_require_path './scripts/acceptance-case-ingest.mjs' "Restore scripts/acceptance-case-ingest.mjs." || return $?
  gate_require_command python3 "Install Python 3 to evaluate this Gate." || return $?
  gate_run_invariant python3 scripts/evidence/issue-session-broker.py self-test || return $?
  gate_run_invariant node scripts/acceptance-case-ingest.mjs self-test || return $?
  gate_require_path './e2e/acceptance/cases/1828/SC-01/verify.js' "Restore the #1828 source identity and trusted-pipeline verifier." || return $?
  gate_run_invariant node --test scripts/evidence/git-order-probe.test.mjs || return $?
  gate_run_invariant node e2e/acceptance/cases/1828/SC-01/verify.js --self-test
}
gate_main "$@"
