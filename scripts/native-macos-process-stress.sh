#!/usr/bin/env bash
# #4797 / #5230: 30 separate fresh first-attempt runs of the live macOS
# process-discovery fixture. Stops at the first failure with zero retries.
set -euo pipefail

if [ "$(uname -sm)" != "Darwin arm64" ]; then
  echo "native-macos-process-stress: requires Darwin arm64 (got $(uname -sm))" >&2
  exit 2
fi
command -v cargo >/dev/null 2>&1 || { echo "native-macos-process-stress: cargo is required" >&2; exit 2; }
command -v tmux >/dev/null 2>&1 || { echo "native-macos-process-stress: tmux is required" >&2; exit 2; }

echo "uname: $(uname -srm)"
echo "rustc: $(rustc --version)"

attempt=1
while [ "$attempt" -le 30 ]; do
  echo "::group::first attempt ${attempt}/30"
  cargo test --release -p nession-agent --lib \
    session::process_discovery::tests::a_real_isolated_session_reports_its_pane_and_descendants \
    -- --exact --test-threads=1
  echo "::endgroup::"
  attempt=$((attempt + 1))
done
