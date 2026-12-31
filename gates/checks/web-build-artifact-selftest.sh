#!/usr/bin/env bash
set -euo pipefail
GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"
GATE_ID='web-build-artifact-selftest'
GATE_NAME='Exact-SHA Web build artifact integrity'
GATE_COMMAND='node scripts/ci/web-build-artifact.mjs self-test'
GATE_SUCCESS='Web dist restore enforces SHA, producer, env, checksums and font licenses'
GATE_FAILURE='Web build artifact integrity positive or negative fixture failed'
GATE_REPAIR='fix scripts/ci/web-build-artifact.mjs and its cases without bypassing the checks'
GATE_OWNER='scripts/ci/web-build-artifact.mjs'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/ci/web-build-artifact.mjs'
  'scripts/ci/web-dist-source-attestation.mjs'
  'scripts/evidence/quality-attempt.mjs'
  'scripts/evidence/reader.mjs'
  '.github/workflows/ci-quality.yml'
  'gates/lib/**'
  'scripts/ci/gate-architecture.mjs'
  'scripts/ci/gate-execution-routes.mjs'
  'scripts/ci/quality-atomic-receipts.mjs'
  'scripts/ci/quality-execution.mjs'
  'scripts/ci/quality-impact-receipts.mjs'
  'scripts/ci/quality-impact.mjs'
  'scripts/ci/quality-plan-bundle.mjs'
  'scripts/ci/quality-plan-outputs.mjs'
  'scripts/ci/quality-plan-qualification.mjs'
  'scripts/ci/quality-plan-review.mjs'
  'scripts/ci/quality-plan.mjs'
  'scripts/ci/quality-policy-eligibility.mjs'
  'scripts/ci/quality-policy-registry.mjs'
  'scripts/ci/quality-producers.mjs'
  'scripts/ci/quality-scope.mjs'
  'scripts/ci/quality-workflow-admission.mjs'
  'scripts/e2e-full-applicability.mjs'
  'scripts/evidence/bindings.mjs'
  'scripts/evidence/quality-artifact.mjs'
  'scripts/evidence/quality-history.mjs'
  'scripts/evidence/quality-preflight.mjs'
  'scripts/workflow-conventions.mjs'
)
GATE_REQUIRES=('git' 'node' 'npm' 'pnpm')
gate_check() {
  gate_require_command node "Install Node.js to run the Web artifact Gate." || return $?
  gate_require_command pnpm "Install pnpm for version-bound artifact tests." || return $?
  gate_require_command git "Install Git for source identity tests." || return $?
  gate_require_path './scripts/ci/web-build-artifact.mjs' "Restore the Web artifact owner." || return $?
  gate_run_invariant node scripts/ci/web-build-artifact.mjs self-test || return $?
  gate_require_path './scripts/ci/web-dist-source-attestation.mjs' "Restore Web dist producer source attestation." || return $?
  gate_run_invariant node scripts/ci/web-dist-source-attestation.mjs self-test
}
gate_main "$@"
