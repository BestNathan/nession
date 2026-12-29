# Optional observation of existing canonical test/coverage Gates (#5312).
# Run the original command exactly once. Export cannot change its exit code.
repository_health_run() {
  local key="$1"; shift
  if [ -z "${NSESSION_REPOSITORY_HEALTH_DIR:-}" ]; then
    "$@"; return $?
  fi
  local tmp report inventory rc=0
  tmp=$(mktemp -d) || { "$@"; return $?; }
  report="$tmp/report.json"
  inventory="$tmp/inventory.json"
  case "$key" in
    rust-test-*)
      report="$tmp/rust-report"
      mkdir -p "$report"
      NSESSION_RUST_TEST_INVENTORY="$inventory" NSESSION_RUST_TEST_REPORT_DIR="$report" "$@" || rc=$?
      ;;
    rust-coverage)
      report="${NSESSION_COVERAGE_JSON:-$report}"
      NSESSION_COVERAGE_JSON="$report" "$@" || rc=$?
      ;;
    web-test-*)
      NSESSION_WEB_TEST_REPORT="$report" "$@" || rc=$?
      ;;
    web-coverage)
      report="$tmp/coverage/coverage-summary.json"
      NSESSION_WEB_COVERAGE_DIR="$tmp/coverage" "$@" || rc=$?
      ;;
    *) "$@" || rc=$?; rm -rf "$tmp"; return "$rc" ;;
  esac
  if ! node scripts/collect-repo-health.mjs emit "$key" "$report" "$inventory" "$rc" \
    "$NSESSION_REPOSITORY_HEALTH_DIR/$key.json"; then
    echo "Repository health evidence export unavailable: $key" >&2
  fi
  rm -rf "$tmp"
  return "$rc"
}

# Emit a scoped-empty observation when an impact-scoped Gate matched zero targets
# or files. Never overwrites full-repository totals or coverage baselines.
repository_health_emit_empty() {
  local key="$1"
  if [ -z "${NSESSION_REPOSITORY_HEALTH_DIR:-}" ]; then
    return 0
  fi
  local scope="${NESSION_HEALTH_EXECUTION_SCOPE:-scoped}"
  if [ "$scope" != "scoped" ]; then
    scope="scoped"
  fi
  local tmp
  tmp=$(mktemp -d) || return 0
  NESSION_HEALTH_EXECUTION_SCOPE="$scope" \
  NESSION_HEALTH_SCOPE_EMPTY=1 \
    node scripts/collect-repo-health.mjs emit "$key" "$tmp/empty.json" "$tmp/empty-inv.json" 0 \
      "$NSESSION_REPOSITORY_HEALTH_DIR/$key.json" || \
    echo "Repository health scoped-empty export unavailable: $key" >&2
  rm -rf "$tmp"
  return 0
}
