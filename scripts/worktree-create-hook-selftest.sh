#!/usr/bin/env bash
# Regression tests for .claude/hooks/create-worktree.sh after #5193.
#
# The hook must stay Git-only: create/reuse a registered worktree, activate the
# repository hooks, and never seed, clone or clean a target. A pre-existing
# worktree with seeded target artifacts and a dirty checkout must remain
# untouched. The rollback fixture proves the documented source-revert
# procedure restores the retired seed surface.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
hook="$root/.claude/hooks/create-worktree.sh"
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
assert_contains() { case "$1" in *"$2"*) ;; *) fail_test "$3" "missing [$2] in: $1" ;; esac; }
assert_not_contains() { case "$1" in *"$2"*) fail_test "$3" "unexpected [$2] in: $1" ;; esac; }

# The retirement guard: none of the legacy seed entrypoints may return, and the
# hook/recipes must stay free of seed invocations.
for retired in \
  scripts/seed-worktree-target.sh \
  scripts/seed-worktree-base.sh \
  scripts/lib/seed-worktree.sh \
  scripts/seed-worktree-target-selftest.sh \
  scripts/seed-worktree-base-selftest.sh \
  scripts/seed-worktree-target-macos-e2e.sh; do
  [ ! -e "$root/$retired" ] || fail_test 'the legacy seed mechanism stays retired' "unexpected $retired"
done
if grep -qE 'seed-worktree|_seed-base|target seed' "$hook"; then
  fail_test 'the worktree hook has no seed invocation' "$hook still references the retired seed"
fi
if grep -qE 'seed-worktree|_seed-base' "$root/justfile"; then
  fail_test 'the justfile has no seed recipe' 'justfile still references the retired seed'
fi
pass_test 'the legacy seed mechanism stays retired'

git_fixture() {
  git -C "$1" -c user.name='Worktree Hook Selftest' -c user.email='selftest@example.invalid' "${@:2}"
}

make_repo() {
  local repo="$1"
  git init -q "$repo"
  mkdir -p "$repo/.claude/hooks"
  cp "$hook" "$repo/.claude/hooks/create-worktree.sh"
  printf 'fixture\n' >"$repo/README.md"
  git -C "$repo" add .
  git_fixture "$repo" commit -q -m 'fixture pre-retirement'
}

run_hook() { # $1 = payload, $2 = repo cwd for logging
  set +e
  out=$(printf '%s' "$1" | bash "$hook" 2>"$tmp/stderr")
  rc=$?
  set -e
}

repo="$tmp/repo"
make_repo "$repo"
# macOS mktemp returns /var/... while Git canonicalizes to /private/var/...
repo=$(cd "$repo" && pwd -P)
remote="$tmp/remote.git"
git init -q --bare "$remote"
git -C "$repo" remote add origin "$remote"
git -C "$repo" push -q origin HEAD:main
git -C "$repo" fetch -q origin main

# An existing worktree represents a developer checkout created before the
# retirement. Its private target carries a seed marker and the checkout is
# dirty; the hook must create a sibling worktree without touching either.
old="$tmp/old-worktree"
git -C "$repo" worktree add --detach "$old" HEAD >/dev/null 2>&1
mkdir -p "$old/target"
printf 'seed-artifact\n' >"$old/target/seed-marker"
printf 'dirty-line\n' >"$old/dirty-marker.txt"
old_target=$(cat "$old/target/seed-marker")
old_dirty=$(cat "$old/dirty-marker.txt")

payload="{\"hook_event_name\":\"WorktreeCreate\",\"cwd\":\"$repo\",\"name\":\"test/5193-hook\"}"
run_hook "$payload" "$repo"
assert_eq "$rc" 0 'the hook exits 0 for a fresh Git worktree'
worktree=$(printf '%s\n' "$out" | tail -1)
assert_eq "$worktree" "$repo/.claude/worktrees/test-5193-hook" 'the hook prints the expected worktree path'
[ -d "$worktree" ] || fail_test 'the hook registers a worktree' "missing $worktree"
[ ! -e "$worktree/target" ] || fail_test 'the hook publishes an empty private target' 'target/ must not be cloned or prewarmed'
assert_not_contains "$(cat "$tmp/stderr")" 'seed-worktree' 'the hook must not invoke a seed script'
assert_not_contains "$(cat "$tmp/stderr")" 'target seed' 'the hook must not report a target seed'
assert_eq "$(cat "$old/target/seed-marker")" "$old_target" 'a pre-existing seeded target must survive'
assert_eq "$(cat "$old/dirty-marker.txt")" "$old_dirty" 'a pre-existing dirty checkout must survive'
assert_contains "$(cat "$tmp/stderr")" 'created worktree at' 'the hook reports the created worktree'
pass_test 'fresh worktree is Git-only and preserves an existing seeded/dirty worktree'

# Reusing the same name must not recreate or seed anything.
run_hook "$payload" "$repo"
assert_eq "$rc" 0 'the hook exits 0 when reusing a worktree'
assert_eq "$(printf '%s\n' "$out" | tail -1)" "$worktree" 'reuse reports the same worktree path'
[ ! -e "$worktree/target" ] || fail_test 'reuse keeps the private target empty' 'reuse populated target/'
pass_test 'reuse is idempotent and never seeds'

# Missing name is a hard failure, not a partial worktree.
run_hook '{}' "$repo"
assert_eq "$rc" 1 'a missing worktree name fails'
assert_contains "$(cat "$tmp/stderr")" "missing 'name'" 'the hook names the missing input'
pass_test 'a malformed payload fails closed'

# The documented rollback is a source revert. Exercise that procedure on a
# disposable fixture whose shape matches the retirement (delete the seed script
# and the hook seed block): reverting the retirement commit restores both.
rollback_repo="$tmp/rollback-repo"
git init -q "$rollback_repo"
mkdir -p "$rollback_repo/.claude/hooks" "$rollback_repo/scripts"
cat >"$rollback_repo/scripts/seed-worktree-target.sh" <<'EOF'
#!/usr/bin/env bash
echo 'fixture seed'
EOF
cat >"$rollback_repo/.claude/hooks/create-worktree.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
repo_root=$(git rev-parse --show-toplevel)
if [ -f "$repo_root/scripts/seed-worktree-target.sh" ]; then
  bash "$repo_root/scripts/seed-worktree-target.sh"
fi
EOF
git -C "$rollback_repo" add .
git_fixture "$rollback_repo" commit -q -m 'fixture pre-retirement hook'
rm "$rollback_repo/scripts/seed-worktree-target.sh"
cp "$hook" "$rollback_repo/.claude/hooks/create-worktree.sh"
git -C "$rollback_repo" add -A
git_fixture "$rollback_repo" commit -q -m 'fixture retirement'
retirement=$(git -C "$rollback_repo" rev-parse HEAD)
rollback="$tmp/rollback-worktree"
git -C "$rollback_repo" worktree add --detach "$rollback" HEAD >/dev/null 2>&1
git -C "$rollback" revert --no-commit "$retirement" >/dev/null 2>&1
[ -f "$rollback/scripts/seed-worktree-target.sh" ] || fail_test 'rollback restores the seed script' 'the fixture revert did not restore scripts/seed-worktree-target.sh'
assert_contains "$(cat "$rollback/.claude/hooks/create-worktree.sh")" 'seed-worktree-target.sh' 'rollback restores the hook seed block'
assert_eq "$(cat "$old/target/seed-marker")" "$old_target" 'rollback does not touch existing targets'
assert_eq "$(cat "$old/dirty-marker.txt")" "$old_dirty" 'rollback does not touch dirty checkouts'
git -C "$rollback" reset --hard -q HEAD
pass_test 'the documented source-revert rollback restores the retired seed surface without touching existing data'

echo "worktree create hook selftest OK ✓ Git-only creation, empty private target, seeded/dirty preservation, idempotent reuse, fail-closed input, source-revert rollback"
