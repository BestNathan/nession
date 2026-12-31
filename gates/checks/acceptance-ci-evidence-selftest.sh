#!/usr/bin/env bash
set -euo pipefail
GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"
GATE_ID='acceptance-ci-evidence-selftest'
GATE_NAME='acceptance ci evidence selftest'
GATE_COMMAND='node scripts/acceptance-ci-evidence.mjs self-test'
GATE_SUCCESS='canonical acceptance-ci-evidence-selftest contract passes its checks'
GATE_FAILURE='canonical acceptance-ci-evidence-selftest invariant or fixture failed'
GATE_REPAIR='fix scripts/acceptance-ci-evidence.mjs and its fixtures; do not bypass the detection'
GATE_OWNER='scripts/acceptance-ci-evidence.mjs'
GATE_MATCH_MODE='loose'
GATE_INPUTS=(
  'e2e/runner/acceptance-batch-receipt.mjs'
  'e2e/runner/e2e-full-per-id-receipt.mjs'
  'e2e/runner/selected-report.mjs'
  'pages/scripts/publication-receipt.mjs'
  'pages/scripts/verify-published-artifact.mjs'
  'scripts/acceptance-4117-pr-evidence.mjs'
  'scripts/acceptance-4342-downstream-evidence.mjs'
  'scripts/acceptance-4342-historical-evidence.mjs'
  'scripts/acceptance-4342-metrics-evidence.mjs'
  'scripts/acceptance-browser-design-history.mjs'
  'scripts/acceptance-bug-bootstrap-receipt.mjs'
  'scripts/acceptance-case-ingest.mjs'
  'scripts/acceptance-case-readback-evidence.mjs'
  'scripts/acceptance-ci-cost-study.mjs'
  'scripts/acceptance-ci-evidence.mjs'
  'scripts/acceptance-conflict-probe-4124-evidence.mjs'
  'scripts/acceptance-convergence-writer-4137.mjs'
  'scripts/acceptance-cross-issue-receipt.mjs'
  'scripts/acceptance-deferred-replay-receipt.mjs'
  'scripts/acceptance-development-readback-selftest.mjs'
  'scripts/acceptance-development-readback.mjs'
  'scripts/acceptance-e2e-lineage.mjs'
  'scripts/acceptance-executor.mjs'
  'scripts/acceptance-historical-case-replay.mjs'
  'scripts/acceptance-issue-audit-readback.mjs'
  'scripts/acceptance-knowledge-proposal-cleanup-evidence.mjs'
  'scripts/acceptance-knowledge-publisher-evidence.mjs'
  'scripts/acceptance-knowledge-sandbox-3145.mjs'
  'scripts/acceptance-knowledge-writer-2358.mjs'
  'scripts/acceptance-external-runtime-5095-5096.mjs'
  'scripts/acceptance-external-runtime-5554.mjs'
  'scripts/acceptance-external-runtime-5546.mjs'
  'scripts/acceptance-main-full-failure-bug-evidence.mjs'
  'scripts/acceptance-main-periodic-full-evidence.mjs'
  'scripts/acceptance-metrics-replay-proof.mjs'
  'scripts/acceptance-pages-deployment-receipt.mjs'
  'scripts/acceptance-pages-e2e-readback.mjs'
  'scripts/acceptance-pages-lineage-readback.mjs'
  'scripts/acceptance-pages-migration-publication.mjs'
  'scripts/acceptance-pages-workflow-receipt.mjs'
  'scripts/acceptance-postrun-e2e-receipt.mjs'
  'scripts/acceptance-pr-ci-triad.mjs'
  'scripts/acceptance-pr-pages-e2e-evidence.mjs'
  'scripts/acceptance-pr-pages-migration-evidence.mjs'
  'scripts/acceptance-pr-quality-cost-study.mjs'
  'scripts/acceptance-quality-probe-4672.mjs'
  'scripts/acceptance-qwen-3001-pr-evidence.mjs'
  'scripts/acceptance-qwen-3433-recovery-selftest.mjs'
  'scripts/acceptance-qwen-3433-recovery.mjs'
  'scripts/acceptance-qwen-4012-reviewer-history.mjs'
  'scripts/acceptance-qwen-4174-recovery.mjs'
  'scripts/acceptance-qwen-4192-premodel-recovery.mjs'
  'scripts/acceptance-qwen-chain-evidence.mjs'
  'scripts/acceptance-replacement-4253-readback.mjs'
  'scripts/acceptance-routing-proof.mjs'
  'scripts/acceptance-run-store-agent-fixture-evidence.mjs'
  'scripts/acceptance-run-store-audit-evidence.mjs'
  'scripts/acceptance-run-store-cas-evidence.mjs'
  'scripts/acceptance-run-store-checkpoint-evidence.mjs'
  'scripts/acceptance-run-store-five-mode-evidence.mjs'
  'scripts/acceptance-run-store-fixture-evidence.mjs'
  'scripts/acceptance-staging-acr-readback.mjs'
  'scripts/acceptance-staging-deployment-wake.mjs'
  'scripts/acceptance-staging-history-proof.mjs'
  'scripts/acceptance-telemetry-recovery-proof.mjs'
  'scripts/acceptance-telemetry-regression-proof.mjs'
  'scripts/acceptance-toolchain-4160-evidence.mjs'
  'scripts/acceptance-toolchain-4241-evidence.mjs'
  'scripts/agent-evidence-waker.mjs'
  'scripts/agent-telemetry-reconcile.mjs'
  'scripts/agent-workflow-telemetry.mjs'
  'scripts/deployment-identity-collect.mjs'
  'scripts/e2e-full-applicability.mjs'
  'scripts/e2e-regression-policy.mjs'
  'scripts/e2e-selected-run-receipt.mjs'
  'scripts/evidence/legacy-invocation.mjs'
  'scripts/issue-e2e-contract.mjs'
  'scripts/issue-e2e-plan.mjs'
  'scripts/issue-e2e-projection-receipt.mjs'
  'scripts/issue-e2e-source-attestation.mjs'
  'scripts/metrics-replay-denial-receipt.mjs'
  'scripts/requirement-acceptance.mjs'
  'scripts/run-record-index-contract.mjs'
  'scripts/run-store-policy-observability-receipt.mjs'
  'scripts/run-store-policy.mjs'
  'scripts/staging-convergence-pr.mjs'
  'scripts/staging-lane-scheduler.mjs'
  'scripts/verification-full-regression-evidence.mjs'
  'scripts/workflow-conventions.mjs'
)
GATE_REQUIRES=('node')
gate_check() {
  gate_require_command node "Install Node.js to evaluate this Gate." || return $?
  gate_require_path './scripts/acceptance-ci-evidence.mjs' "Restore scripts/acceptance-ci-evidence.mjs." || return $?
  gate_run_invariant node scripts/acceptance-e2e-lineage.mjs self-test || return $?
  gate_run_invariant node scripts/acceptance-cross-issue-receipt.mjs self-test || return $?
  gate_run_invariant node scripts/acceptance-bug-bootstrap-receipt.mjs self-test || return $?
  gate_run_invariant node scripts/acceptance-postrun-e2e-receipt.mjs self-test || return $?
  gate_run_invariant node scripts/acceptance-routing-proof.mjs self-test || return $?
  gate_run_invariant node scripts/verification-full-regression-evidence.mjs self-test || return $?
  gate_run_invariant node scripts/e2e-selected-run-receipt.mjs self-test || return $?
  gate_run_invariant node scripts/acceptance-qwen-3433-recovery-selftest.mjs || return $?
  gate_run_invariant node scripts/acceptance-ci-evidence.mjs self-test || return $?
  gate_run_invariant node scripts/acceptance-4342-metrics-evidence.mjs self-test || return $?
  gate_run_invariant node scripts/acceptance-4342-downstream-evidence.mjs self-test || return $?
  gate_run_invariant node scripts/acceptance-4342-historical-evidence.mjs self-test || return $?
  gate_run_invariant node scripts/acceptance-pr-pages-e2e-evidence.mjs self-test || return $?
  gate_run_invariant node scripts/acceptance-pr-pages-migration-evidence.mjs self-test || return $?
  gate_run_invariant node scripts/acceptance-pages-migration-publication.mjs self-test || return $?
  gate_run_invariant node scripts/acceptance-4117-pr-evidence.mjs self-test || return $?
}
gate_main "$@"
