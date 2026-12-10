#!/usr/bin/env bash
# Regression tests for scripts/build-cache-setup.sh (#5192).
#
# The install path downloads a pinned release; these tests cover the offline
# contract instead: version check, provenance check, print-tool, and the
# fail-closed diagnostics for missing/mismatched installations and invalid
# overrides. They never touch the network or the developer's real cache.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
setup="$root/scripts/build-cache-setup.sh"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

home="$tmp/cache-home"
tool="$home/tool/v0.21.0/sccache"
provenance="$home/tool/v0.21.0/provenance"

fail() {
  echo "build-cache-setup selftest failed: $1" >&2
  [ -f "$tmp/err" ] && sed 's/^/  stderr: /' "$tmp/err" >&2
  exit 1
}
contains() { grep -Fq -- "$2" "$1" || fail "$3 (missing [$2])"; }

make_tool() { # $1 = version line printed by --version
  mkdir -p "$(dirname "$tool")"
  cat >"$tool" <<EOF
#!/usr/bin/env bash
if [ "\${1:-}" = "--version" ]; then printf '%s\n' "$1"; exit 0; fi
exit 1
EOF
  chmod +x "$tool"
}

write_provenance() {
  printf 'version=0.21.0\nplatform=test\nasset_url=file:///test\nsha256=0123456789abcdef\ninstalled_at=2026-12-10T00:00:00Z\n' >"$provenance"
}

run_ok() { # remaining args are setup-script arguments
  env NSESSION_BUILD_CACHE_HOME="$home" bash "$setup" "$@"
}

expect_rc() { # $1 expected rc, $2 label, remaining command
  local expected=$1 label=$2 rc
  shift 2
  set +e
  "$@" >"$tmp/out" 2>"$tmp/err"
  rc=$?
  set -e
  [ "$rc" -eq "$expected" ] || fail "$label: expected exit $expected, got $rc"
}

make_tool 'sccache 0.21.0'
write_provenance

out=$(run_ok --check)
printf '%s\n' "$out" >"$tmp/out"
contains "$tmp/out" "pinned sccache: $tool" 'check does not name the pinned tool'
contains "$tmp/out" 'version: sccache 0.21.0' 'check does not report the pinned version'
contains "$tmp/out" "provenance: $provenance" 'check does not report provenance'

out=$(run_ok --print-tool)
[ "$out" = "$tool" ] || fail "--print-tool printed [$out], expected [$tool]"

expect_rc 2 'unknown option' run_ok --bogus
contains "$tmp/err" 'unknown option' 'unknown option diagnostic missing'

expect_rc 2 'relative cache home' \
  env NSESSION_BUILD_CACHE_HOME=relative bash "$setup" --check
contains "$tmp/err" 'NSESSION_BUILD_CACHE_HOME must be an absolute path' 'relative cache-home diagnostic missing'

expect_rc 2 'relative tool override' \
  env NSESSION_BUILD_CACHE_HOME="$home" NSESSION_BUILD_CACHE_TOOL=relative bash "$setup" --check
contains "$tmp/err" 'NSESSION_BUILD_CACHE_TOOL must be an absolute path' 'relative tool diagnostic missing'

rm -f "$tool"
expect_rc 1 'missing pinned tool' run_ok --check
contains "$tmp/err" "pinned sccache is not installed at $tool" 'missing-tool diagnostic missing'
contains "$tmp/err" 'bash scripts/build-cache-setup.sh' 'missing-tool fix path missing'
expect_rc 1 'print-tool with no tool' run_ok --print-tool
[ ! -s "$tmp/out" ] || fail '--print-tool printed a path for a missing tool'

make_tool 'sccache 0.20.0'
expect_rc 1 'mismatched version' run_ok --check
contains "$tmp/err" "reports 'sccache 0.20.0', expected 'sccache 0.21.0'" 'version-mismatch diagnostic missing'

make_tool 'sccache 0.21.0'
rm -f "$provenance"
expect_rc 1 'missing provenance' run_ok --check
contains "$tmp/err" 'provenance file is missing' 'missing-provenance diagnostic missing'

echo "build-cache-setup selftest OK ✓ pinned version/provenance, print-tool, fail-closed overrides"
