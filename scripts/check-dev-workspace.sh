#!/usr/bin/env bash
set -euo pipefail

# check-dev-workspace.sh — enforce Nession workspace & clean-worktree rules:
#   • Project root = read-only mirror of origin/main (no commits)
#   • All development in linked worktrees under .claude/worktrees/
#   • Pre-commit requires all intended changes staged (no unstaged/untracked/
#     unauthorized-ignored files; staged changes are allowed)
#   • Pre-push requires a clean tracked/index worktree matching HEAD with no
#     untracked or unauthorized ignored files
#
# Usage:
#   ./scripts/check-dev-workspace.sh commit [--clean-only]  # pre-commit (blocking)
#   ./scripts/check-dev-workspace.sh push [--clean-only]    # pre-push (blocking)
#   ./scripts/check-dev-workspace.sh session                # manual / agent session start
#   ./scripts/check-dev-workspace.sh session --fetch        # also check root is up to date
#   ./scripts/check-dev-workspace.sh session --strict       # exit 1 on any violation

MODE=${1:-session}
shift || true

STRICT=0
FETCH=0
CLEAN_ONLY=0
while [ $# -gt 0 ]; do
  case "$1" in
    --strict) STRICT=1 ;;
    --fetch)  FETCH=1 ;;
    --clean-only) CLEAN_ONLY=1 ;;
    *)
      echo "Unknown option: $1" >&2
      echo "Usage: $0 {commit|push|session} [--strict] [--fetch] [--clean-only]" >&2
      exit 2
      ;;
  esac
  shift
done

RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
NC='\033[0m'

fail() {
  local msg=$1
  local fix=$2
  echo -e "${RED}✗${NC} $msg" >&2
  echo -e "  Fix: $fix" >&2
  exit 1
}

error_exit() {
  local msg=$1
  echo -e "${RED}!${NC} $msg" >&2
  exit 2
}

warn() {
  echo -e "${YELLOW}!${NC} $1" >&2
}

ok() {
  echo -e "${GREEN}✓${NC} $1"
}

if ! git rev-parse --git-dir >/dev/null 2>&1; then
  fail "not inside a git repository" "cd into the nession repo or a worktree under .claude/worktrees/"
fi

# Submodule checkout is not a linked worktree — skip worktree rules there.
superproject=$(git rev-parse --show-superproject-working-tree 2>/dev/null || true)
if [ -n "$superproject" ]; then
  ok "submodule checkout — worktree rules skipped"
  exit 0
fi

git_dir=$(cd "$(git rev-parse --git-dir)" && pwd -P)
common_dir=$(cd "$(git rev-parse --git-common-dir)" && pwd -P)
branch=$(git branch --show-current 2>/dev/null || true)
root=$(git rev-parse --show-toplevel 2>/dev/null || pwd -P)

is_root_worktree=0
if [ "$git_dir" = "$common_dir" ]; then
  is_root_worktree=1
fi

worktree_kind="linked worktree"
if [ "$is_root_worktree" -eq 1 ]; then
  worktree_kind="project root"
fi

# ── Shared blocking rules (commit + push) ────────────────────────────────────

check_blocking() {
  local action=$1

  if [ "$is_root_worktree" -eq 1 ]; then
    fail "cannot $action from project root ($root)" \
      "refresh root (git fetch && git checkout main && git pull --ff-only origin main), then EnterWorktree name: \"feat/<slug>\" or git worktree add -b feat/<slug> .claude/worktrees/feat-<slug> origin/main"
  fi

  if [ -z "$branch" ]; then
    fail "detached HEAD — cannot $action" \
      "git checkout feat/<slug> (or create a worktree: EnterWorktree name: \"feat/<slug>\")"
  fi

  if [ "$branch" = "main" ]; then
    fail "cannot $action on branch main" \
      "create a worktree off origin/main: EnterWorktree name: \"feat/<slug>\""
  fi
}

# Explicit allowlist of ignored build/dependency/cache/test/IDE outputs that
# may remain in a clean developer worktree and be reused during direct
# pre-commit/pre-push verification. Ignored source files, root Node config
# overrides, local env/secret files, and editor backups are intentionally
# excluded so they cannot silently affect verification.
is_permitted_ignored_path() {
  local p="${1%/}"
  case "$p" in
    # Rust build & coverage outputs
    target|crates/*/target|*.profraw|crates/*/*.profraw|lcov.info|tarpaulin-report.json)
      return 0
      ;;
    # Node.js / Web / Pages dependencies & build outputs
    node_modules|*/node_modules|web/dist|web/dist-mcp|web/dist-ssr|pages/dist|pages/.build|dist|build|out|*.tsbuildinfo|*/*.tsbuildinfo)
      return 0
      ;;
    # Test, coverage, cache, temp, and log artifacts
    coverage|.nyc_output|.playwright-mcp|test-results|.cache|.eslintcache|.stylelintcache|*/*.eslintcache|*/*.stylelintcache|.tmp|.temp|logs|*.log|npm-debug.log*|yarn-debug.log*|yarn-error.log*|pnpm-debug.log*)
      return 0
      ;;
    # IDE / OS / local Claude workspace metadata
    .idea|.vscode|.DS_Store|*/.DS_Store|Thumbs.db|*/Thumbs.db|Desktop.ini|*/Desktop.ini|.claude/settings.local.json|.claude/worktrees)
      return 0
      ;;
    *)
      return 1
      ;;
  esac
}

print_path_group() {
  local label=$1
  shift
  echo -e "${RED}✗${NC} ${label}:" >&2
  local item
  for item in "$@"; do
    printf '    %s\n' "$item" >&2
  done
}

check_clean_worktree() {
  local action=$1
  local head_tree=""

  if [ "$action" = "push" ]; then
    if ! head_tree="$(git rev-parse --verify 'HEAD^{tree}' 2>/dev/null)"; then
      fail "no HEAD commit to push" \
        "create a commit on your feature branch before pushing"
    fi
  fi

  local status_tmp
  status_tmp="$(mktemp "${TMPDIR:-/tmp}/nession-workspace-status.XXXXXX")" ||
    error_exit "unable to create temporary status file"
  trap 'rm -f "${status_tmp:-}"' EXIT

  if ! git status --porcelain=v1 -z --untracked-files=all --ignored=matching --ignore-submodules=none >"$status_tmp" 2>/dev/null; then
    rm -f "$status_tmp"
    error_exit "unable to inspect Git worktree status or index"
  fi

  local unmerged=()
  local staged=()
  local unstaged=()
  local untracked=()
  local forbidden_ignored=()
  local entry xy x y rel _orig

  while IFS= read -r -d '' entry; do
    [ -z "$entry" ] && continue
    xy="${entry:0:2}"
    x="${entry:0:1}"
    y="${entry:1:1}"
    rel="${entry:3}"
    if [ "$x" = "R" ] || [ "$x" = "C" ]; then
      IFS= read -r -d '' _orig || true
    fi

    if [ "$xy" = "??" ]; then
      untracked[${#untracked[@]}]="$rel"
    elif [ "$xy" = "!!" ]; then
      if ! is_permitted_ignored_path "$rel"; then
        forbidden_ignored[${#forbidden_ignored[@]}]="$rel"
      fi
    elif [ "$x" = "U" ] || [ "$y" = "U" ] || [ "$xy" = "DD" ] || [ "$xy" = "AA" ]; then
      unmerged[${#unmerged[@]}]="$rel"
    else
      if [ "$x" != " " ]; then
        staged[${#staged[@]}]="$rel"
      fi
      if [ "$y" != " " ]; then
        unstaged[${#unstaged[@]}]="$rel"
      fi
    fi
  done < "$status_tmp"
  rm -f "$status_tmp"

  local dirty=0
  if [ "${#unmerged[@]}" -gt 0 ]; then
    print_path_group "unmerged/conflicted files block $action" "${unmerged[@]}"
    dirty=1
  fi
  if [ "$action" = "push" ] && [ "${#staged[@]}" -gt 0 ]; then
    print_path_group "staged uncommitted changes block push" "${staged[@]}"
    dirty=1
  fi
  if [ "${#unstaged[@]}" -gt 0 ]; then
    print_path_group "unstaged tracked changes block $action" "${unstaged[@]}"
    dirty=1
  fi
  if [ "${#untracked[@]}" -gt 0 ]; then
    print_path_group "untracked files block $action" "${untracked[@]}"
    dirty=1
  fi
  if [ "${#forbidden_ignored[@]}" -gt 0 ]; then
    print_path_group "unauthorized ignored files block $action (only explicit build/dependency/cache/IDE outputs are permitted)" "${forbidden_ignored[@]}"
    dirty=1
  fi

  if [ "$dirty" -ne 0 ]; then
    if [ "$action" = "commit" ]; then
      echo "  Fix: stage intended changes (git add <file>) or explicitly remove/move unwanted files; hooks never auto-stage or delete user files." >&2
    else
      echo "  Fix: commit intended changes or explicitly remove/move unwanted files so the worktree is clean and matches HEAD; pre-push runs directly in this worktree without temporary clones." >&2
    fi
    exit 1
  fi

  local index_tree
  if ! index_tree="$(git write-tree 2>/dev/null)"; then
    error_exit "Git index is unreadable or inconsistent; cannot materialize tree"
  fi

  if [ "$action" = "push" ]; then
    if [ "$index_tree" != "$head_tree" ]; then
      fail "Git index does not match HEAD" \
        "commit or unstage index changes so the worktree matches HEAD"
    fi
    if ! git diff --no-ext-diff --cached --quiet --ignore-submodules=none HEAD --; then
      fail "staged changes differ from HEAD" \
        "commit intended changes or explicitly discard unwanted changes before pushing"
    fi
    if ! git diff --no-ext-diff --quiet --ignore-submodules=none HEAD --; then
      fail "tracked worktree files differ from HEAD" \
        "stage and commit intended changes or explicitly discard unwanted changes before pushing"
    fi
  fi
}

# ── Session checks (informational; --strict → blocking) ──────────────────────

check_session_root() {
  if [ "$branch" != "main" ]; then
    local msg="project root is on '$branch', should be main only"
    local fix="git fetch origin && git checkout main && git pull --ff-only origin main"
    if [ "$STRICT" -eq 1 ]; then
      fail "$msg" "$fix"
    fi
    warn "$msg"
    echo "  Fix: $fix" >&2
    return
  fi
  ok "project root on main"

  if ! git diff --quiet || ! git diff --cached --quiet; then
    local msg="project root has uncommitted changes"
    local fix="move work to a worktree (EnterWorktree) or git stash, then git checkout main && git pull --ff-only origin main"
    if [ "$STRICT" -eq 1 ]; then
      fail "$msg" "$fix"
    fi
    warn "$msg"
    echo "  Fix: $fix" >&2
    return
  fi
  ok "project root working tree clean"

  if [ "$FETCH" -eq 1 ]; then
    if git remote get-url origin >/dev/null 2>&1; then
      git fetch origin main --quiet 2>/dev/null || warn "git fetch origin main failed — check network"
      behind=$(git rev-list --count HEAD..origin/main 2>/dev/null || echo "?")
      if [ "$behind" != "0" ] && [ "$behind" != "?" ]; then
        local msg="project root main is $behind commit(s) behind origin/main"
        local fix="git pull --ff-only origin main"
        if [ "$STRICT" -eq 1 ]; then
          fail "$msg" "$fix"
        fi
        warn "$msg"
        echo "  Fix: $fix" >&2
        return
      fi
      ok "project root main matches origin/main"
    else
      warn "no origin remote — skipped origin/main freshness check"
    fi
  fi
}

check_session_linked() {
  if [ "$branch" = "main" ]; then
    local msg="linked worktree is on main — commits belong on feat/fix/chore/docs branches"
    local fix="git checkout feat/<slug> or create a new worktree off origin/main"
    if [ "$STRICT" -eq 1 ]; then
      fail "$msg" "$fix"
    fi
    warn "$msg"
    echo "  Fix: $fix" >&2
    return
  fi

  ok "developing in linked worktree on branch $branch"
  case "$branch" in
    feat/*|fix/*|chore/*|docs/*) ok "branch prefix triggers CI / routing correctly" ;;
    *)
      warn "branch '$branch' lacks feat/fix/chore/docs prefix — CI may not trigger"
      echo "  Fix: git branch -m feat/<slug> (or fix/<slug>)" >&2
      ;;
  esac
}

case "$MODE" in
  commit)
    if [ "$CLEAN_ONLY" -eq 0 ]; then
      check_blocking "commit"
    fi
    check_clean_worktree "commit"
    exit 0
    ;;
  push)
    if [ "$CLEAN_ONLY" -eq 0 ]; then
      check_blocking "push"
    fi
    check_clean_worktree "push"
    exit 0
    ;;
  session)
    if [ "$CLEAN_ONLY" -eq 1 ]; then
      echo "Usage: $0 {commit|push} --clean-only" >&2
      exit 2
    fi
    echo "Workspace: $worktree_kind — $root"
    if [ "$is_root_worktree" -eq 1 ]; then
      check_session_root
      echo ""
      echo "Ready to spawn a worktree:"
      echo "  EnterWorktree name: \"feat/<slug>\""
      echo "  git worktree add -b feat/<slug> .claude/worktrees/feat-<slug> origin/main"
    else
      check_session_linked
    fi
    exit 0
    ;;
  *)
    echo "Usage: $0 {commit|push|session} [--strict] [--fetch] [--clean-only]" >&2
    exit 2
    ;;
esac
