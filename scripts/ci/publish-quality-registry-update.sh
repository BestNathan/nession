#!/usr/bin/env bash
# Publish only the prepared fast-forward from the protected writer environment.
set -euo pipefail

objects=${1:?missing prepared bare repository}
record=${2:?missing prepared update receipt}
repo=BestNathan/nession
ref=refs/heads/quality-policy-state

test "${GITHUB_REPOSITORY:?}" = "$repo"
test -n "${GH_TOKEN:?}"
previous="$(jq -er .previous "$record")"
commit="$(jq -er .commit "$record")"
[[ "$previous" =~ ^[a-f0-9]{40}$ && "$commit" =~ ^[a-f0-9]{40}$ ]]
test "$(git -C "$objects" remote get-url origin)" = "https://github.com/$repo.git"
test "$(git -C "$objects" rev-parse "$ref")" = "$commit"
test "$(git -C "$objects" show -s --format=%P "$commit")" = "$previous"
test "$(gh api "repos/$repo/git/ref/heads/main" --jq .object.sha)" = "$GITHUB_SHA"
test "$(gh api "repos/$repo/git/ref/heads/quality-policy-state" --jq .object.sha)" = "$previous"
if [[ "$(jq -r .operation "$record")" == stage-automatic ]]; then
  pr="$(jq -er '.pr | select(type == "number" and . > 0)' "$record")"
  candidate="$(jq -er .policy.revision "$record")"
  control="$(jq -er .control "$record")"
  gh api "repos/$repo/pulls/$pr" | jq -e --arg pr_head "$candidate" --arg base "$control" \
    '.state == "open" and .draft == false and .base.ref == "main" and .base.sha == $base and .head.sha == $pr_head' >/dev/null
fi
git -C "$objects" -c credential.helper= -c 'credential.helper=!gh auth git-credential' \
  push origin "$commit:$ref"
test "$(gh api "repos/$repo/git/ref/heads/quality-policy-state" --jq .object.sha)" = "$commit"
