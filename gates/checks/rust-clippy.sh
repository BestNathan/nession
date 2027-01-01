#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='rust-clippy'
GATE_NAME='Rust clippy'
GATE_COMMAND='cargo clippy --workspace --all-targets -- -D warnings'
GATE_SUCCESS='all Rust workspace targets pass clippy with zero warnings'
GATE_FAILURE='clippy reported a warning or lint error in a workspace target'
GATE_REPAIR='fix the reported lint at its owner; do not add an allow merely to make the gate green'
GATE_OWNER='Rust workspace + clippy.toml'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'Cargo.toml'
  'Cargo.lock'
  'rust-toolchain'
  'rust-toolchain.toml'
  '.cargo/**'
  'crates/*/Cargo.toml'
  'scripts/rustc-wrapper.sh'
  'crates/**/*.rs'
  'crates/**/fixtures/**'
  'crates/*/assets/**'
  'crates/*/skills/**'
  'crates/*/catalog/**'
  'crates/nession-agent/config.example.toml'
  'skills/nession/**'
  'plugins/product/nession/metadata.json'
  '**/clippy.toml'
  '**/.clippy.toml'
)
GATE_REQUIRES=('cargo' 'clippy')

gate_check() {
  gate_require_command cargo "Install the repository Rust toolchain and rerun the gate." || return $?
  export CARGO_INCREMENTAL="${CARGO_INCREMENTAL:-0}"
  local scope_mode="full" scope_reason="no-scope" scope_empty="false" scope_digest="" scope_summary="full"
  local -a pkg_flags=()
  if command -v node >/dev/null 2>&1; then
    local scope_json
    scope_json="$(node "${GATE_DIR}/../lib/scope.mjs" resolve --gate "$GATE_ID" --repo-root "$PWD")" || return $?
    local scope_meta
    scope_meta="$(node -e 'const s=JSON.parse(process.argv[1]); console.log([s.mode,s.reason,String(!!s.empty),s.scopeDigest||"",s.summary||""].join("\t"));' "$scope_json")" || return $?
    IFS=$'\t' read -r scope_mode scope_reason scope_empty scope_digest scope_summary <<< "$scope_meta"
    if [ "$scope_mode" = "scoped" ]; then
      if [ "$scope_empty" = "true" ]; then
        printf 'GATE_SCOPE_RECEIPT_V1 {"gateId":"%s","mode":"scoped","status":"scoped_empty","reason":"%s","scopeDigest":"%s"}\n' "$GATE_ID" "$scope_reason" "$scope_digest"
        return 0
      fi
      local pkg
      while IFS= read -r pkg; do
        [ -n "$pkg" ] && pkg_flags[${#pkg_flags[@]}]="-p" && pkg_flags[${#pkg_flags[@]}]="$pkg"
      done < <(node -e 'const s=JSON.parse(process.argv[1]); for (const p of s.packages||[]) console.log(p);' "$scope_json")
    fi
  fi
  if [ "$scope_mode" = "scoped" ] && [ "${#pkg_flags[@]}" -gt 0 ]; then
    printf 'GATE_SCOPE_RECEIPT_V1 {"gateId":"%s","mode":"scoped","status":"running","reason":"%s","scopeDigest":"%s","summary":"%s"}\n' "$GATE_ID" "$scope_reason" "$scope_digest" "$scope_summary"
    gate_run_invariant cargo clippy "${pkg_flags[@]}" --all-targets -- -D warnings
  else
    gate_run_invariant cargo clippy --workspace --all-targets -- -D warnings
  fi
}

gate_main "$@"
