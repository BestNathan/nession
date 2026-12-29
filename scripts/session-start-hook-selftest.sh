#!/usr/bin/env bash
# Regression tests for .claude/hooks/session-start.sh (#5762 M5).
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
hook="$root/.claude/hooks/session-start.sh"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

suite_index=0
pass_test() {
  suite_index=$((suite_index + 1))
  printf 'ok %d - %s\n' "$suite_index" "$1"
}
fail_test() {
  echo "not ok - $1" >&2
  echo "  $2" >&2
  exit 1
}
assert_eq() { [ "$1" = "$2" ] || fail_test "$3" "expected [$2], got [$1]"; }

git_fixture() {
  git -C "$1" -c user.name='SessionStart Selftest' -c user.email='selftest@example.invalid' "${@:2}"
}

repo="$tmp/repo"
git init -q "$repo"
printf 'fixture\n' >"$repo/README.md"
git_fixture "$repo" add .
git_fixture "$repo" commit -q -m 'initial commit'
wt="$tmp/linked-wt"
git -C "$repo" worktree add -q --detach "$wt" HEAD

# 1. Linked worktree + CLAUDE_ENV_FILE + unset CARGO_INCREMENTAL -> writes export CARGO_INCREMENTAL=0
env_file="$tmp/env-linked"
(cd "$wt" && env -u CARGO_INCREMENTAL CLAUDE_ENV_FILE="$env_file" bash "$hook")
assert_eq "$(git -C "$wt" config core.hooksPath)" ".githooks" "linked worktree activates core.hooksPath"
assert_eq "$(cat "$env_file")" "export CARGO_INCREMENTAL=0" "linked worktree exports CARGO_INCREMENTAL=0"
pass_test "linked worktree exports CARGO_INCREMENTAL=0 when unset and sets core.hooksPath"

# 2. Idempotent on second run
(cd "$wt" && env -u CARGO_INCREMENTAL CLAUDE_ENV_FILE="$env_file" bash "$hook")
assert_eq "$(wc -l < "$env_file" | awk '{print $1}')" "1" "second run does not duplicate export"
pass_test "repeated SessionStart invocation is idempotent"

# 3. Root checkout + CLAUDE_ENV_FILE -> sets hooksPath, does NOT opt out incremental
env_root="$tmp/env-root"
: >"$env_root"
(cd "$repo" && env -u CARGO_INCREMENTAL CLAUDE_ENV_FILE="$env_root" bash "$hook")
assert_eq "$(git -C "$repo" config core.hooksPath)" ".githooks" "root checkout activates core.hooksPath"
assert_eq "$(wc -c < "$env_root" | awk '{print $1}')" "0" "root checkout must not write CARGO_INCREMENTAL=0"
pass_test "root checkout preserves Cargo.toml [profile.dev] incremental=true"

# 4. Linked worktree + explicit CARGO_INCREMENTAL=1 -> preserved, does NOT overwrite
env_override="$tmp/env-override"
: >"$env_override"
(cd "$wt" && env CARGO_INCREMENTAL=1 CLAUDE_ENV_FILE="$env_override" bash "$hook")
assert_eq "$(wc -c < "$env_override" | awk '{print $1}')" "0" "explicit CARGO_INCREMENTAL=1 must not be overridden"
pass_test "explicit CARGO_INCREMENTAL=1 is honored"

# 5. Linked worktree + unset CLAUDE_ENV_FILE -> exits 0 cleanly
(cd "$wt" && env -u CARGO_INCREMENTAL -u CLAUDE_ENV_FILE bash "$hook")
pass_test "unset CLAUDE_ENV_FILE exits 0 cleanly"

echo "session-start hook selftest OK ✓ linked-wt opt-in, idempotent, root preserved, override honored, no-env clean"
