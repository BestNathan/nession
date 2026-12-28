#!/usr/bin/env bash

# The E2E workflow already restores an authenticated dist or builds it.
# A standalone Quality job starts with only frozen project dependencies.
gate_prepare_web_preview() {
  if [[ ! -d web/dist ]]; then
    gate_require_path ./web/node_modules 'Install frozen Web dependencies before preparing the preview.' || return $?
    gate_run_invariant pnpm --dir web run build || return $?
  fi
  gate_require_path ./web/dist/index.html 'Build the Web preview with pnpm --dir web run build.' || return $?
}
