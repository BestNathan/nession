#!/usr/bin/env bash
set -euo pipefail
GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='cloudflare-site-dns-selftest'
GATE_NAME='Site registry, split DNS and MCP-only exposure fail-closed contract'
GATE_COMMAND='node --test scripts/ci/site-registry/site-registry.test.mjs scripts/ci/configure-cloudflare-site.test.mjs scripts/ci/configure-adguard-dns.test.mjs scripts/ci/site-registry/edge-policy.test.mjs scripts/ci/site-registry/retire-origin-ca.test.mjs scripts/ci/issue-cloudflare-origin-ca.test.mjs scripts/ci/cloudflare-ssl-readback.test.mjs scripts/ci/cloudflare-ssl-apply.test.mjs scripts/ci/site-workflow-contract.test.mjs && node scripts/ci/site-registry/site-registry.mjs validate && node scripts/ci/site-registry/edge-policy.mjs check-fixture && node scripts/ci/site-registry/retire-origin-ca.mjs check-source && bash scripts/ci/site-dns-tunnel.sh self-test'
GATE_SUCCESS='bounded registry/provider/edge/retirement/SSL-readback/SSL-apply tests prove private-by-default identity, read-only plans, receipt-bound mutations, owned VPN lifecycle and no credential or plaintext publication'
GATE_FAILURE='the site contract escaped registry identity, visibility, ownership, plan-readiness, VPN lifecycle or certificate boundaries'
GATE_REPAIR='repair the site registry/provider/edge/retirement owner scripts and all negative mocked provider fixtures'
GATE_OWNER='scripts/ci/site-registry/site-registry.mjs + scripts/ci/configure-cloudflare-site.mjs + scripts/ci/configure-adguard-dns.mjs + scripts/ci/site-registry/edge-policy.mjs + scripts/ci/site-registry/retire-origin-ca.mjs + scripts/ci/cloudflare-ssl-readback.mjs + scripts/ci/cloudflare-ssl-apply.mjs + scripts/ci/site-dns-tunnel.sh'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/ci/*'
  'scripts/ci/site-registry/*'
  'scripts/github-comment-command.mjs'
  '.github/workflows/**'
  'deploy/**'
  'design/scripts/browser-design-catalog.mjs'
  'e2e/acceptance/contract/cases.mjs'
  'e2e/acceptance/evaluator/native-manager-environment.mjs'
  'e2e/acceptance/evaluator/run-case.mjs'
  'e2e/runner/**'
  'pages/scripts/**'
  'scripts/acceptance-*'
  'scripts/agent-*'
  'scripts/ci/chrome-linux-runtime/contract.json'
  'scripts/ci/cloudflare-dns-*'
  'scripts/ci/cloudflare-ssl-*'
  'scripts/ci/configure-adguard-dns.*'
  'scripts/ci/configure-cloudflare-site.*'
  'scripts/ci/issue-cloudflare-origin-ca.*'
  'scripts/ci/site-registry/**'
  'scripts/collect-repo-health.mjs'
  'scripts/deployment-*'
  'scripts/development-environment-topology.mjs'
  'scripts/e2e-*'
  'scripts/evidence/**'
  'scripts/generate-repo-metrics.mjs'
  'scripts/gitops-storage-contract.mjs'
  'scripts/issue-*'
  'scripts/lib/agent/**'
  'scripts/metrics-replay-denial-receipt.mjs'
  'scripts/mirror-container-images.sh'
  'scripts/protocol-gate.mjs'
  'scripts/repository-analytics-acceptance-evidence.mjs'
  'scripts/repository-analytics/**'
  'scripts/repository-health-applicability.mjs'
  'scripts/requirement-acceptance.mjs'
  'scripts/run-*'
  'scripts/staging-*'
  'scripts/verification-full-regression-evidence.mjs'
  'scripts/verification-tier-policy.mjs'
  'scripts/workflow-conventions.mjs'
)
GATE_REQUIRES=('bash' 'git' 'linux' 'node')

gate_check() {
  gate_require_path '/proc/self/stat' 'Run this Gate on Linux with procfs mounted for the process ownership fixture.' || return $?
  gate_require_command node "Install Node.js to verify the site registry and DNS policy." || return $?
  gate_run_invariant node --test \
    scripts/ci/site-registry/site-registry.test.mjs \
    scripts/ci/configure-cloudflare-site.test.mjs \
    scripts/ci/configure-adguard-dns.test.mjs \
    scripts/ci/site-registry/edge-policy.test.mjs \
    scripts/ci/site-registry/retire-origin-ca.test.mjs \
    scripts/ci/issue-cloudflare-origin-ca.test.mjs \
    scripts/ci/cloudflare-ssl-readback.test.mjs \
    scripts/ci/cloudflare-ssl-apply.test.mjs \
    scripts/ci/site-workflow-contract.test.mjs || return $?
  gate_run_invariant node scripts/ci/site-registry/site-registry.mjs validate || return $?
  gate_run_invariant node scripts/ci/site-registry/edge-policy.mjs check-fixture || return $?
  gate_run_invariant node scripts/ci/site-registry/retire-origin-ca.mjs check-source || return $?
  gate_run_invariant bash scripts/ci/site-dns-tunnel.sh self-test
}
gate_main "$@"
