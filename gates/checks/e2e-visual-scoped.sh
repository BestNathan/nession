#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='e2e-visual-scoped'
GATE_NAME='Scoped visual fixture regression'
GATE_COMMAND='node scripts/e2e-visual-selection.mjs run|verify'
GATE_SUCCESS='the selected bounded visual Gate family passes with authenticated per-ID assertion evidence'
GATE_FAILURE='one or more required visual specs failed, were skipped/flaky, had zero assertions, or had invalid provenance'
GATE_REPAIR='inspect the failing visual diff artifact, fix the drifting UI/layout owner or reviewed baseline, and rerun; do not widen thresholds or auto-update snapshots in CI'
GATE_OWNER='scripts/e2e-visual-selection.mjs + e2e/runner/selected-report.mjs + e2e/helpers/fixtureVisual.ts'
GATE_MATCH_MODE='loose'
GATE_INPUTS=(
  'scripts/e2e-visual-selection.mjs'
  'e2e/runner/selected-report.mjs'
  'e2e/runner/test-catalog.cjs'
  'e2e/tests/browser/fixture-visual*.spec.ts'
  'e2e/tests/browser/__snapshots__/**'
  'e2e/helpers/fixtureVisual.ts'
  'e2e/playwright.config.ts'
  'gates/lib/web-preview.sh'
  '.github/workflows/e2e-tests.yml'
  'package.json' 'pnpm-lock.yaml' 'pnpm-workspace.yaml' '.pnpmfile.cjs'
  'web/**'
  'design/**'
)
GATE_REQUIRES=('browser' 'e2e-deps' 'git' 'node' 'pnpm' 'web-deps')

gate_check() {
  gate_require_command node "Install Node.js and rerun the gate." || return $?
  gate_require_command git "Install Git and rerun the gate." || return $?

  local selector="scripts/e2e-visual-selection.mjs"
  if [[ -f "trusted/scripts/e2e-visual-selection.mjs" && ! -L "trusted/scripts/e2e-visual-selection.mjs" ]]; then
    selector="trusted/scripts/e2e-visual-selection.mjs"
  fi

  if [ -n "${E2E_VISUAL_REPORT:-}" ]; then
    local report="$E2E_VISUAL_REPORT"
    local assertions="${E2E_VISUAL_ASSERTIONS:-}"
    local plan="${E2E_VISUAL_PLAN:-}"
    local sha="${E2E_VISUAL_SHA:-${NESSION_TARGET_SHA:-}}"
    if [[ "$report" != /* || "$assertions" != /* || "$plan" != /* ]]; then
      gate_runtime_error "coalesced visual verification requires absolute report, assertion, and plan paths" \
        "set E2E_VISUAL_REPORT, E2E_VISUAL_ASSERTIONS, and E2E_VISUAL_PLAN to absolute paths" || return $?
    fi
    if [ -z "$sha" ] || [[ ! "$sha" =~ ^[0-9a-f]{40}$ ]]; then
      gate_runtime_error "coalesced visual verification requires an exact target SHA" \
        "set E2E_VISUAL_SHA or NESSION_TARGET_SHA to the checked-out 40-character SHA" || return $?
    fi
    local -a verify_args=(verify --repo-root "$PWD" --plan "$plan" --report "$report" --assertions "$assertions" --sha "$sha")
    if [ -n "${E2E_VISUAL_RECEIPT_FILE:-}" ]; then
      verify_args+=(--receipt "$E2E_VISUAL_RECEIPT_FILE")
    fi
    gate_run_invariant node "$selector" "${verify_args[@]}"
    return $?
  fi

  gate_require_command pnpm "Install Node/pnpm tooling and rerun the gate." || return $?
  gate_require_path "./web/node_modules" 'Run `pnpm --filter ./web --fail-if-no-match install --frozen-lockfile` before this gate.' || return $?
  gate_require_path "./e2e/node_modules" 'Run `pnpm --filter ./e2e --fail-if-no-match install --frozen-lockfile` before this gate.' || return $?
  source "${GATE_DIR}/../lib/web-preview.sh"
  gate_prepare_web_preview || return $?

  local -a run_args=(run --repo-root "$PWD")
  if [ -n "${E2E_VISUAL_PLAN:-}" ]; then
    run_args+=(--plan "$E2E_VISUAL_PLAN")
  fi
  if [ -n "${E2E_VISUAL_SHA:-${NESSION_TARGET_SHA:-}}" ]; then
    run_args+=(--sha "${E2E_VISUAL_SHA:-${NESSION_TARGET_SHA:-}}")
  fi
  if [ -n "${E2E_VISUAL_RECEIPT_FILE:-}" ]; then
    run_args+=(--receipt "$E2E_VISUAL_RECEIPT_FILE")
  fi
  gate_run_invariant node "$selector" "${run_args[@]}"
}

gate_main "$@"
