#!/usr/bin/env bash
set -euo pipefail

test "${GITHUB_REPOSITORY:?}" = BestNathan/nession
gh api "repos/$GITHUB_REPOSITORY/rules/branches/quality-policy-state" |
  jq -e 'map(.type) as $types |
    ["creation", "update", "deletion", "non_fast_forward", "required_linear_history"] |
    all(. as $type | $types | index($type) != null)' > /dev/null
