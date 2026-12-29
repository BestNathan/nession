#!/usr/bin/env bash
# SessionStart hook: activate repository Git hooks and opt linked worktrees
# into CARGO_INCREMENTAL=0 via CLAUDE_ENV_FILE (#5762 M5).
#
# Cargo.toml keeps [profile.dev] incremental = true for interactive edits in
# the main checkout; non-interactive/agent sessions running in linked worktrees
# gain ~3.4x faster warm cross-worktree builds and avoid multi-GiB incremental
# accumulation when CARGO_INCREMENTAL is unset. Explicit caller values always win.
set -euo pipefail

if ! git rev-parse --git-dir >/dev/null 2>&1; then
  exit 0
fi

git config core.hooksPath .githooks || true

if [ -n "${CARGO_INCREMENTAL+x}" ] || [ -z "${CLAUDE_ENV_FILE:-}" ]; then
  exit 0
fi

git_dir=$(git rev-parse --path-format=absolute --git-dir 2>/dev/null || true)
common_dir=$(git rev-parse --path-format=absolute --git-common-dir 2>/dev/null || true)

if [ -z "$git_dir" ] || [ -z "$common_dir" ] || [ "$git_dir" = "$common_dir" ]; then
  exit 0
fi

if [ -f "$CLAUDE_ENV_FILE" ] && grep -Eq '^[[:space:]]*(export[[:space:]]+)?CARGO_INCREMENTAL=' "$CLAUDE_ENV_FILE"; then
  exit 0
fi

printf 'export CARGO_INCREMENTAL=0\n' >> "$CLAUDE_ENV_FILE"
