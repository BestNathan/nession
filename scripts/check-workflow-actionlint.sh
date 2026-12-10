#!/usr/bin/env bash
# #5230: Canonical workflow-actionlint detector.
# Validates changed .github/workflows/*.{yml,yaml} files when verified
# QUALITY_BASE_SHA and QUALITY_HEAD_SHA are provided, or all tracked workflow
# YAML files on direct invocation. Preserves Bash 3.2 portability.
set -euo pipefail

command -v actionlint >/dev/null 2>&1 || { echo "check-workflow-actionlint: actionlint is required" >&2; exit 2; }
command -v git >/dev/null 2>&1 || { echo "check-workflow-actionlint: git is required" >&2; exit 2; }

workflows=()
base_sha="${QUALITY_BASE_SHA:-}"
head_sha="${QUALITY_HEAD_SHA:-}"

if [ -n "${base_sha}${head_sha}" ]; then
  if ! [[ "$base_sha" =~ ^[0-9a-f]{40}$ && "$head_sha" =~ ^[0-9a-f]{40}$ ]]; then
    echo "check-workflow-actionlint: invalid QUALITY_BASE_SHA/QUALITY_HEAD_SHA" >&2
    exit 2
  fi
  while IFS= read -r -d '' file; do
    case "$file" in
      .github/workflows/*.yml|.github/workflows/*.yaml)
        workflows[${#workflows[@]}]="$file"
        ;;
    esac
  done < <(git diff --no-renames --diff-filter=ACMR --name-only -z "$base_sha" "$head_sha" -- '.github/workflows/')
  if [ "${#workflows[@]}" -eq 0 ]; then
    echo "No changed workflow YAML files"
    exit 0
  fi
else
  while IFS= read -r -d '' file; do
    case "$file" in
      .github/workflows/*.yml|.github/workflows/*.yaml)
        workflows[${#workflows[@]}]="$file"
        ;;
    esac
  done < <(git ls-files -z -- '.github/workflows/')
  if [ "${#workflows[@]}" -eq 0 ]; then
    echo "check-workflow-actionlint: no workflow files found" >&2
    exit 2
  fi
fi

actionlint -shellcheck= -pyflakes= "${workflows[@]}"
