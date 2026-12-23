#!/usr/bin/env bash
# Exercise the real workspace policy against isolated Git repositories/worktrees.
# No mutation or Git configuration is made to the invoking repository.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd -P)"
TMP="$(mktemp -d /tmp/nession-workspace-selftest.XXXXXX)"
trap 'rm -rf "$TMP"' EXIT
REPO="$TMP/root"
LINKED="$TMP/linked"
mkdir -p "$REPO" "$TMP/outside"
git -C "$REPO" init -q -b main
git -C "$REPO" config user.name "Nession Workspace Selftest"
git -C "$REPO" config user.email "workspace-test@nession.local"
git -C "$REPO" config commit.gpgsign false
cp "$ROOT/.gitignore" "$REPO/.gitignore"
printf 'baseline\n' > "$REPO/README.md"
git -C "$REPO" add .gitignore README.md
git -C "$REPO" commit -q -m baseline
git -C "$REPO" worktree add -q -b fix/workspace-fixture "$LINKED" HEAD

CASES=0
expect() {
  local status_wanted="$1" substring="$2" directory="$3" mode="$4" result=0
  shift 4
  (cd "$directory" && bash "$ROOT/scripts/check-dev-workspace.sh" "$mode" "$@") >"$TMP/out" 2>&1 || result=$?
  if [ "$result" -ne "$status_wanted" ] || { [ -n "$substring" ] && ! grep -Fq "$substring" "$TMP/out"; }; then
    echo "workspace selftest failed: expected status=$status_wanted /$substring/ at $directory mode=$mode; got status=$result" >&2
    cat "$TMP/out" >&2
    exit 1
  fi
  CASES=$((CASES+1))
}

# Basic root vs linked worktree / detached HEAD rules.
expect 1 'cannot commit from project root' "$REPO" commit
expect 1 'cannot push from project root' "$REPO" push
expect 0 'project root on main' "$REPO" session
expect 0 'developing in linked worktree' "$LINKED" session
expect 0 '' "$LINKED" commit
expect 0 '' "$LINKED" push

git -C "$LINKED" checkout -q --detach
expect 1 'detached HEAD' "$LINKED" commit
expect 1 'detached HEAD' "$LINKED" push
git -C "$LINKED" checkout -q fix/workspace-fixture

# Staged-only change: allowed for commit, rejected for push.
printf 'staged edit\n' >> "$LINKED/README.md"
git -C "$LINKED" add README.md
expect 0 '' "$LINKED" commit
expect 1 'staged uncommitted changes block push' "$LINKED" push

# Partial staging (staged + unstaged): rejected for both commit and push;
# neither index nor working tree is altered by the check.
printf 'unstaged edit\n' >> "$LINKED/README.md"
before_index="$(git -C "$LINKED" ls-files --stage)"
before_body="$(cat "$LINKED/README.md")"
expect 1 'unstaged tracked changes block commit' "$LINKED" commit
expect 1 'unstaged tracked changes block push' "$LINKED" push
[ "$(git -C "$LINKED" ls-files --stage)" = "$before_index" ] || { echo "workspace selftest: check mutated index" >&2; exit 1; }
[ "$(cat "$LINKED/README.md")" = "$before_body" ] || { echo "workspace selftest: check mutated working tree" >&2; exit 1; }
git -C "$LINKED" reset -q --hard HEAD

# Untracked file (including whitespace in filename): rejected for commit and push, never deleted.
printf 'keep user data\n' > "$LINKED/untracked note.txt"
expect 1 'untracked files block commit' "$LINKED" commit
expect 1 'untracked files block push' "$LINKED" push
[ -f "$LINKED/untracked note.txt" ] || { echo "workspace selftest: check deleted untracked user file" >&2; exit 1; }
rm -f "$LINKED/untracked note.txt"

# Permitted ignored build/dependency/cache outputs are allowed for commit and push.
mkdir -p "$LINKED/target/debug" "$LINKED/crates/demo/target" "$LINKED/web/node_modules/pkg" "$LINKED/web/dist" "$LINKED/.playwright-mcp"
printf 'artifact\n' > "$LINKED/target/debug/marker"
printf 'crate-artifact\n' > "$LINKED/crates/demo/target/marker"
printf 'module.exports = 1;\n' > "$LINKED/web/node_modules/pkg/index.js"
printf 'console.log(1);\n' > "$LINKED/web/dist/app.js"
printf 'png\n' > "$LINKED/.playwright-mcp/shot.png"
expect 0 '' "$LINKED" commit
expect 0 '' "$LINKED" push

# Unauthorized ignored files (root config overrides, .env, or exclude-ignored source)
# must be rejected so they cannot silently affect direct-worktree verification.
printf 'SECRET=1\n' > "$LINKED/.env"
expect 1 'unauthorized ignored files block commit' "$LINKED" commit
expect 1 'unauthorized ignored files block push' "$LINKED" push
[ -f "$LINKED/.env" ] || { echo "workspace selftest: check deleted ignored file" >&2; exit 1; }
rm -f "$LINKED/.env"

printf 'export default [];\n' > "$LINKED/eslint.config.mjs"
expect 1 'unauthorized ignored files block commit' "$LINKED" commit
expect 1 'unauthorized ignored files block push' "$LINKED" push
rm -f "$LINKED/eslint.config.mjs"

mkdir -p "$LINKED/crates/demo/src"
printf 'crates/demo/src/ignored.rs\n' >> "$(git -C "$LINKED" rev-parse --git-path info/exclude)"
printf 'fn rogue() {}\n' > "$LINKED/crates/demo/src/ignored.rs"
expect 1 'unauthorized ignored files block commit' "$LINKED" commit
expect 1 'unauthorized ignored files block push' "$LINKED" push
rm -f "$LINKED/crates/demo/src/ignored.rs"

# Clean-only mode allows router pre/post verification on clean repos regardless of branch/root.
expect 0 '' "$REPO" push --clean-only

# A dirty root is only a warning in normal session mode; strict mode blocks it.
printf 'dirty\n' >> "$REPO/README.md"
expect 0 'project root has uncommitted changes' "$REPO" session
(cd "$REPO" && bash "$ROOT/scripts/check-dev-workspace.sh" session --strict) >"$TMP/out" 2>&1 && {
  echo "workspace selftest: strict dirty-root session incorrectly passed" >&2
  exit 1
}
grep -Fq 'project root has uncommitted changes' "$TMP/out"
CASES=$((CASES+1))
expect 1 'not inside a git repository' "$TMP/outside" commit
expect 2 'Usage:' "$LINKED" invalid-mode
expect 2 'Usage:' "$LINKED" session --clean-only
echo "dev-workspace-selftest: $CASES isolated positive/negative cases passed"
