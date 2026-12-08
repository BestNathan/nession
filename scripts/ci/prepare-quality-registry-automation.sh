#!/usr/bin/env bash
# Fetch Git objects only. All code runs from the authenticated Main checkout.
set -euo pipefail
operation=${1:?missing operation}
objects=${2:?missing bare repository path}
test "${GITHUB_REPOSITORY:?}" = BestNathan/nession
[[ "${GITHUB_SHA:?}" =~ ^[a-f0-9]{40}$ ]]
test "$(git rev-parse HEAD)" = "$GITHUB_SHA"
test "$(gh api "repos/$GITHUB_REPOSITORY/branches/main" --jq '.protected')" = true
bash scripts/ci/quality-registry-branch-rules.sh
git init --bare "$objects" >/dev/null
git -C "$objects" config user.name 'Nession Quality Registry'
git -C "$objects" config user.email 'github-actions[bot]@users.noreply.github.com'
git -C "$objects" remote add origin https://github.com/BestNathan/nession.git
sources=(refs/heads/main refs/heads/quality-policy-state:refs/heads/quality-policy-state)
if [[ "$operation" == stage ]]; then
  [[ "${QUALITY_CANDIDATE:?}" =~ ^[a-f0-9]{40}$ ]]
  sources+=("$QUALITY_CANDIDATE")
fi
git -C "$objects" fetch --no-tags origin "${sources[@]}" >/dev/null
node scripts/ci/quality-registry-automation.mjs "$operation" "$objects" "${REGISTRY_BOOTSTRAP:?}"
