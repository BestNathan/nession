#!/usr/bin/env bash
# #4437 / #5230: Canonical WebSocket runtime baseline detector.
# Runs the exact-head nession-runtime baseline test and verifies the emitted
# target/ws-runtime-baseline.json report.
set -euo pipefail

command -v cargo >/dev/null 2>&1 || { echo "ws-runtime-baseline: cargo is required" >&2; exit 2; }
command -v node >/dev/null 2>&1 || { echo "ws-runtime-baseline: node is required" >&2; exit 2; }

cargo test -p nession-runtime --test ws_runtime_baseline --locked -- --nocapture

report="target/ws-runtime-baseline.json"
[ -s "$report" ] || { echo "ws-runtime-baseline: missing or empty ${report}" >&2; exit 1; }
node -e '
  const fs = require("node:fs");
  const data = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
  if (!data || typeof data !== "object") process.exit(1);
' "$report"
