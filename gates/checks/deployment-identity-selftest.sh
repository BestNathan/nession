#!/usr/bin/env bash
set -euo pipefail
GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"
GATE_ID='deployment-identity-selftest'
GATE_NAME='Deployment identity attestation policy and observer'
GATE_COMMAND='node --test scripts/ci/snapshot-provenance.test.mjs && node scripts/deployment-identity-policy.mjs self-test && node scripts/deployment-identity-collect.mjs self-test && node scripts/remote-staging-observe.mjs self-test && node scripts/ci/staging-rollout-diagnostics.mjs self-test && bash scripts/ci/deploy-identity-tunnel.sh self-test && node scripts/deployment-identity-trigger.mjs self-test && node scripts/deployment-attestation-ingest.mjs self-test && node scripts/deployment-binding-lookup.mjs self-test && node e2e/acceptance/shared/deployment-identity-proof.cjs self-test && node scripts/staging-lane-scheduler.mjs self-test && node scripts/staging-lane-admission-state.mjs self-test'
GATE_SUCCESS='Owned GOST PID/alias cleanup and bounded remote-staging observation, GitOps tags, immutable digests, ready workloads, deployed Case source/digest negatives, store ingestion, binding selection and lane admission bind one source SHA fail-closed'
GATE_FAILURE='the identity chain accepted missing, stale, cross-lane, ambiguous or mismatched deployment or store evidence'
GATE_REPAIR='repair the deployment identity policy/collector/ingester/lookup; keep every negative fixture fail-closed'
GATE_OWNER='scripts/ci/staging-rollout-diagnostics.mjs + scripts/ci/deploy-identity-tunnel.sh + scripts/remote-staging-observe.mjs + scripts/deployment-identity-policy.mjs + scripts/deployment-identity-collect.mjs + scripts/deployment-attestation-ingest.mjs + scripts/deployment-binding-lookup.mjs + e2e/acceptance/shared/deployment-identity-proof.cjs + scripts/staging-lane-scheduler.mjs + scripts/staging-lane-admission-state.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'e2e/acceptance/shared/deployment-identity-proof.cjs'
  'e2e/acceptance/shared/mcp-cases.cjs'
  'scripts/ci/deploy-identity-tunnel.sh'
  'scripts/ci/snapshot-build.sh'
  'scripts/ci/snapshot-provenance.mjs'
  'scripts/ci/snapshot-provenance.test.mjs'
  'scripts/gitops-commit.sh'
  'scripts/ci/staging-rollout-diagnostics.mjs'
  'scripts/deployment-attestation-ingest.mjs'
  'scripts/deployment-binding-lookup.mjs'
  'scripts/deployment-identity-collect.mjs'
  'scripts/deployment-identity-policy.mjs'
  'scripts/deployment-identity-trigger.mjs'
  'scripts/development-environment-topology.mjs'
  'scripts/e2e-regression-policy.mjs'
  'scripts/remote-staging-observe.mjs'
  'scripts/run-record-index-contract.mjs'
  'scripts/staging-lane-admission-state.mjs'
  'scripts/staging-lane-scheduler.mjs'
  '.github/workflows/**'
  'scripts/ci/snapshot-provenance*'
  'scripts/deployment-*.mjs'
  'scripts/issue-environment-contract.mjs'
  'scripts/mirror-container-images.sh'
  'scripts/staging-lane-*.mjs'
)
GATE_REQUIRES=('bash' 'jq' 'linux' 'node')
gate_check() {
  gate_require_path '/proc/self/stat' 'Run this Gate on Linux with procfs mounted for the process ownership fixture.' || return $?
  gate_require_command jq "Install jq to exercise the GitOps writer route fixture." || return $?
  gate_require_command node "Install Node.js to evaluate the deployment identity policy." || return $?
  gate_require_path './scripts/deployment-identity-policy.mjs' "Restore scripts/deployment-identity-policy.mjs." || return $?
  gate_require_path './scripts/deployment-identity-collect.mjs' "Restore scripts/deployment-identity-collect.mjs." || return $?
  gate_require_path './scripts/ci/staging-rollout-diagnostics.mjs' "Restore staging rollout diagnostics." || return $?
  gate_require_path './scripts/ci/deploy-identity-tunnel.sh' "Restore scripts/ci/deploy-identity-tunnel.sh." || return $?
  gate_require_path './scripts/remote-staging-observe.mjs' "Restore scripts/remote-staging-observe.mjs." || return $?
  gate_require_path './scripts/deployment-identity-trigger.mjs' "Restore scripts/deployment-identity-trigger.mjs." || return $?
  gate_require_path './scripts/deployment-attestation-ingest.mjs' "Restore scripts/deployment-attestation-ingest.mjs." || return $?
  gate_require_path './scripts/deployment-binding-lookup.mjs' "Restore scripts/deployment-binding-lookup.mjs." || return $?
  gate_require_path './e2e/acceptance/shared/deployment-identity-proof.cjs' "Restore deployed Case identity verifier." || return $?
  gate_require_path './scripts/staging-lane-scheduler.mjs' "Restore scripts/staging-lane-scheduler.mjs." || return $?
  gate_require_path './scripts/staging-lane-admission-state.mjs' "Restore scripts/staging-lane-admission-state.mjs." || return $?
  gate_run_invariant node --test scripts/ci/snapshot-provenance.test.mjs || return $?
  gate_run_invariant node scripts/deployment-identity-policy.mjs self-test || return $?
  gate_run_invariant node scripts/deployment-identity-collect.mjs self-test || return $?
  gate_run_invariant node scripts/remote-staging-observe.mjs self-test || return $?
  gate_run_invariant node scripts/ci/staging-rollout-diagnostics.mjs self-test || return $?
  gate_run_invariant bash scripts/ci/deploy-identity-tunnel.sh self-test || return $?
  gate_run_invariant node scripts/deployment-identity-trigger.mjs self-test || return $?
  gate_run_invariant node scripts/deployment-attestation-ingest.mjs self-test || return $?
  gate_run_invariant node scripts/deployment-binding-lookup.mjs self-test || return $?
  gate_run_invariant node e2e/acceptance/shared/deployment-identity-proof.cjs self-test || return $?
  gate_run_invariant node scripts/staging-lane-scheduler.mjs self-test || return $?
  gate_run_invariant node scripts/staging-lane-admission-state.mjs self-test
}
gate_main "$@"
