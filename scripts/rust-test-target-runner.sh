#!/usr/bin/env bash
# Per-target Cargo test runner wrapper for canonical repository health (#5357).
# Executes the target test binary exactly once, preserves its stdout/stderr and
# exit status, and records bounded per-target metadata + raw pre-filter stdout
# inside the ephemeral NSESSION_RUST_TEST_REPORT_DIR when enabled.
set -u

if [ -z "${NSESSION_RUST_TEST_REPORT_DIR:-}" ] || [ "$#" -lt 1 ]; then
  exec "$@"
fi

targets_dir="${NSESSION_RUST_TEST_REPORT_DIR}/targets"
mkdir -p "$targets_dir"

base_file=$(mktemp "${targets_dir}/target.XXXXXX") || exec "$@"
out_file="${base_file}.out"
meta_file="${base_file}.meta"
rm -f "$base_file"

"$@" >"$out_file"
rc=$?
cat "$out_file"

{
  printf 'PACKAGE=%s\n' "${CARGO_PKG_NAME:-}"
  printf 'MANIFEST_DIR=%s\n' "${CARGO_MANIFEST_DIR:-}"
  printf 'EXECUTABLE=%s\n' "$1"
  printf 'EXIT_CODE=%s\n' "$rc"
} >"$meta_file"

exit "$rc"
