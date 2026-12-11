#!/usr/bin/env bash
# #5230: Canonical repository analytics independent LOC verification detector.
# Preserves source-aligned closed-day derivation, pinned cloc/scc comparison,
# and fail-closed unresolved-difference rejection. Bash 3.2 compatible.
set -euo pipefail

command -v git >/dev/null 2>&1 || { echo "repository-analytics: git is required" >&2; exit 2; }
command -v node >/dev/null 2>&1 || { echo "repository-analytics: node is required" >&2; exit 2; }
# The verifier walks first-parent history; a shallow checkout cannot prove the
# closed-day range. Missing context is ERROR (2), never an invariant FAIL.
if [ "$(git rev-parse --is-shallow-repository 2>/dev/null)" != "false" ]; then
  echo "repository-analytics: full Git history is required (shallow repository); run git fetch --unshallow" >&2
  exit 2
fi
cloc_bin="$(command -v cloc 2>/dev/null || true)"
scc_bin="$(command -v scc 2>/dev/null || true)"
[ -n "$cloc_bin" ] || { echo "repository-analytics: cloc is required" >&2; exit 2; }
[ -n "$scc_bin" ] || { echo "repository-analytics: scc is required" >&2; exit 2; }

parser_dir="$(pwd -P)/scripts/repository-analytics/parser-deps"
[ -d "${parser_dir}/node_modules" ] || {
  echo "repository-analytics: missing parser-deps/node_modules; run npm ci --ignore-scripts --prefix scripts/repository-analytics/parser-deps" >&2
  exit 2
}

target_sha="${NESSION_ANALYTICS_TARGET_SHA:-}"
if [ -z "$target_sha" ]; then
  if git rev-parse --verify refs/remotes/origin/main >/dev/null 2>&1; then
    target_sha="$(git rev-parse refs/remotes/origin/main)"
  else
    target_sha="$(git rev-parse HEAD)"
  fi
fi
if ! [[ "$target_sha" =~ ^[0-9a-f]{40}$ ]]; then
  echo "repository-analytics: invalid target SHA: ${target_sha}" >&2
  exit 2
fi

# Closed days are derived from the analyzed SHA in Asia/Shanghai, never the wall clock.
day="$(TZ=Asia/Shanghai git show -s --format=%cd --date=format:%Y-%m-%d "$target_sha")"
dates="$(node -e '
  const day = process.argv[1];
  const base = Date.parse(day + "T00:00:00Z");
  if (!Number.isFinite(base)) process.exit(2);
  const fmt = ms => new Date(ms).toISOString().slice(0, 10);
  console.log(fmt(base - 2 * 86400000) + " " + fmt(base - 86400000));
' "$day")"
from="${dates%% *}"
to="${dates##* }"

report_tmp="$(mktemp "${TMPDIR:-/tmp}/nession-analytics-verify.XXXXXX")"
rm -f "$report_tmp"
trap 'rm -f "$report_tmp"' EXIT

node scripts/repository-analytics/verify-real.mjs "$(pwd -P)" "$target_sha" \
  "$parser_dir" "$scc_bin" "$cloc_bin" "$from" "$to" "$report_tmp"

node -e '
  const fs = require("node:fs");
  const report = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
  const sample = report.independent_sample;
  if (!sample || typeof sample.count !== "number" || sample.count < 1) {
    console.error("repository-analytics: missing independent sample");
    process.exit(1);
  }
  if (sample.unresolved !== 0) {
    console.error("repository-analytics: unresolved independent LOC differences: " + sample.unresolved);
    process.exit(1);
  }
' "$report_tmp"

if [ -n "${NESSION_ANALYTICS_REPORT_PATH:-}" ]; then
  mkdir -p "$(dirname "$NESSION_ANALYTICS_REPORT_PATH")"
  cp "$report_tmp" "$NESSION_ANALYTICS_REPORT_PATH"
fi
