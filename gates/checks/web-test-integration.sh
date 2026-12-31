#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='web-test-integration'
GATE_NAME='Web integration tests'
GATE_COMMAND='./scripts/filtered-web-test.sh --project integration'
GATE_SUCCESS='all Web integration tests pass'
GATE_FAILURE='a Web integration test failed'
GATE_REPAIR='fix the failing integration behavior/test and rerun this gate'
GATE_OWNER='scripts/filtered-web-test.sh + web/vite.config.ts'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/repository-health-gate.sh'
  'scripts/collect-repo-health.mjs'
  'web/src/**'
  'web/packages/**'
  'web/public/**'
  'web/package.json'
  'web/package-lock.json' 'web/pnpm-lock.yaml'
  'web/.npmrc'
  'package.json'
  'pnpm-lock.yaml'
  'pnpm-workspace.yaml'
  '.pnpmfile.cjs'
  '.npmrc'
  'web/tsconfig*.json'
  'web/vite.config.*'
  'web/.env*'
  'design/generated/**'
  'crates/nession-protocol/src/contracts/**'
  'scripts/filtered-web-test.sh'
)
GATE_REQUIRES=('node' 'npm' 'pnpm' 'web-deps')

gate_check() {
  gate_require_command pnpm "Install Node/pnpm tooling and rerun the gate." || return $?
  gate_require_path "./web/node_modules" 'Run `pnpm --filter ./web --fail-if-no-match install --frozen-lockfile` before this gate.' || return $?
  source "${GATE_DIR}/../../scripts/repository-health-gate.sh"
  local scope_mode="full" scope_reason="no-scope" scope_empty="false" scope_digest="" scope_summary="full"
  local -a test_files=()
  local scope_json scope_meta
  scope_json="$(node "${GATE_DIR}/../lib/scope.mjs" resolve --gate "$GATE_ID" --repo-root "$PWD")" || return $?
  scope_meta="$(node -e 'const s=JSON.parse(process.argv[1]); console.log([s.mode,s.reason,String(!!s.empty),s.scopeDigest||"",s.summary||""].join("\t"));' "$scope_json")" || return $?
  IFS=$'\t' read -r scope_mode scope_reason scope_empty scope_digest scope_summary <<< "$scope_meta"
  export NESSION_HEALTH_EXECUTION_SCOPE="$scope_mode"
  export NESSION_HEALTH_SCOPE_DIGEST="$scope_digest"
  export NESSION_HEALTH_SCOPE_SUMMARY="$scope_summary"
  if [ "$scope_mode" = "scoped" ]; then
    if [ "$scope_empty" = "true" ]; then
      printf 'GATE_SCOPE_RECEIPT_V1 {"gateId":"%s","mode":"scoped","status":"scoped_empty","reason":"%s","scopeDigest":"%s"}\n' "$GATE_ID" "$scope_reason" "$scope_digest"
      repository_health_emit_empty "$GATE_ID"
      return 0
    fi
    local file
    while IFS= read -r file; do
      [ -n "$file" ] && test_files[${#test_files[@]}]="$file"
    done < <(node -e 'const s=JSON.parse(process.argv[1]); for (const f of s.files||[]) console.log(f);' "$scope_json")
    printf 'GATE_SCOPE_RECEIPT_V1 {"gateId":"%s","mode":"scoped","status":"running","reason":"%s","scopeDigest":"%s","summary":"%s"}\n' "$GATE_ID" "$scope_reason" "$scope_digest" "$scope_summary"
    gate_run_invariant repository_health_run "$GATE_ID" ./scripts/filtered-web-test.sh --project integration "${test_files[@]}"
  else
    gate_run_invariant repository_health_run "$GATE_ID" ./scripts/filtered-web-test.sh --project integration
  fi
}

gate_main "$@"
