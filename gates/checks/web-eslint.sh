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
    local scope_json scope_meta
    scope_json="$(node "${GATE_DIR}/../lib/scope.mjs" resolve --gate "$GATE_ID" --repo-root "$PWD")" || return $?
    scope_meta="$(node -e 'const s=JSON.parse(process.argv[1]); console.log([s.mode,s.reason,String(!!s.empty),s.scopeDigest||"",s.summary||""].join("\t"));' "$scope_json")" || return $?
    IFS=$'\t' read -r scope_mode scope_reason scope_empty scope_digest scope_summary <<< "$scope_meta"
    if [ "$scope_mode" = "scoped" ] && [ "$scope_empty" != "true" ]; then
      local file
      while IFS= read -r file; do
        [ -n "$file" ] && lint_files[${#lint_files[@]}]="$file"
      done < <(node -e 'const s=JSON.parse(process.argv[1]); for (const f of s.files||[]) console.log(f);' "$scope_json")
    fi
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
    if (cd web && pnpm exec eslint . --report-unused-disable-directives --max-warnings 0); then
      return 0
    fi
  fi
  gate_invariant_failure "$GATE_FAILURE" "$GATE_REPAIR"
}

gate_main "$@"
