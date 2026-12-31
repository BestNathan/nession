#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='web-eslint'
GATE_NAME='Web ESLint'
GATE_COMMAND='cd web && pnpm exec eslint . --report-unused-disable-directives --max-warnings 0'
GATE_SUCCESS='all Web source passes ESLint with zero warnings'
GATE_FAILURE='ESLint reported a Web source violation'
GATE_REPAIR='fix the reported source/configuration issue; do not suppress a rule just to make the gate green'
GATE_OWNER='web/eslint.config.js + web/eslint-plugin-nession/'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'web/**/*.js'
  'web/**/*.mjs'
  'web/**/*.cjs'
  'web/**/*.jsx'
  'web/**/*.ts'
  'web/**/*.tsx'
  'web/package.json'
  'web/package-lock.json' 'web/pnpm-lock.yaml'
  'web/.npmrc'
  'package.json'
  'pnpm-lock.yaml'
  'pnpm-workspace.yaml'
  '.pnpmfile.cjs'
  '.npmrc'
  'design/generated/**'
  'design/scripts/visual-token-drift.mjs'
  'design/scripts/local-css-variables.mjs'
  'design/scripts/recipe-style-owners.mjs'
  'design/contracts/visual-token-debt.json'
)
GATE_REQUIRES=('node' 'npm' 'pnpm' 'web-deps')

gate_check() {
  gate_require_command pnpm "Install Node/pnpm tooling and rerun the gate." || return $?
  gate_require_path "./web/node_modules" 'Run `pnpm --filter ./web --fail-if-no-match install --frozen-lockfile` before this gate.' || return $?
  local scope_mode="full" scope_reason="no-scope" scope_empty="false" scope_digest="" scope_summary="full"
  local -a lint_files=()
  if command -v node >/dev/null 2>&1; then
    local scope_tsv scope_key scope_val
    scope_tsv="$(node "${GATE_DIR}/../lib/scope.mjs" resolve --gate "$GATE_ID" --repo-root "$PWD" --format=tsv)" || return $?
    while IFS=$'\t' read -r scope_key scope_val || [ -n "$scope_key" ]; do
      case "$scope_key" in
        mode) scope_mode="$scope_val" ;;
        reason) scope_reason="$scope_val" ;;
        empty) scope_empty="$scope_val" ;;
        scopeDigest) scope_digest="$scope_val" ;;
        summary) scope_summary="$scope_val" ;;
        file) [ -n "$scope_val" ] && lint_files[${#lint_files[@]}]="$scope_val" ;;
      esac
    done <<< "$scope_tsv"
  fi
  if [ "$scope_mode" = "scoped" ]; then
    if [ "$scope_empty" = "true" ] || [ "${#lint_files[@]}" -eq 0 ]; then
      printf 'GATE_SCOPE_RECEIPT_V1 {"gateId":"%s","mode":"scoped","status":"scoped_empty","reason":"%s","scopeDigest":"%s"}\n' "$GATE_ID" "$scope_reason" "$scope_digest"
      return 0
    fi
    printf 'GATE_SCOPE_RECEIPT_V1 {"gateId":"%s","mode":"scoped","status":"running","reason":"%s","scopeDigest":"%s","summary":"%s"}\n' "$GATE_ID" "$scope_reason" "$scope_digest" "$scope_summary"
    if (cd web && pnpm exec eslint --report-unused-disable-directives --max-warnings 0 -- "${lint_files[@]}"); then
      return 0
    fi
  else
    mkdir -p web/node_modules/.cache/eslint
    if (cd web && pnpm exec eslint . --cache --cache-location node_modules/.cache/eslint/ --report-unused-disable-directives --max-warnings 0); then
      return 0
    fi
  fi
  gate_invariant_failure "$GATE_FAILURE" "$GATE_REPAIR"
}

gate_main "$@"
