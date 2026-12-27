#!/usr/bin/env bash
# Regression tests for scripts/build-cache-status.sh (#4469, #5193).
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
status="$root/scripts/build-cache-status.sh"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

bin="$tmp/bin"
mkdir -p "$bin"
cat >"$bin/git" <<'EOF'
#!/usr/bin/env bash
if [ "${1:-}" = "rev-parse" ] && [ "${2:-}" = "--show-toplevel" ]; then
  printf '%s\n' "$NSESSION_TEST_STATUS_ROOT"
  exit 0
fi
if [ "${1:-}" = "-C" ] && [ "${3:-}" = "worktree" ] && [ "${4:-}" = "list" ]; then
  printf 'worktree %s\n' "$NSESSION_TEST_STATUS_MAIN"
  printf 'worktree %s\n' "$NSESSION_TEST_STATUS_ROOT"
  exit 0
fi
echo "unexpected fake git call: $*" >&2
exit 1
EOF
cat >"$bin/sccache" <<'EOF'
#!/usr/bin/env bash
if [ "${1:-}" = "--show-stats" ]; then
  printf 'Cache hits                           0\n'
  printf 'Cache misses                         0\n'
  exit 0
fi
exit 0
EOF
chmod +x "$bin"/*

suite_index=0
pass_test() {
  suite_index=$((suite_index + 1))
  printf 'ok %d - %s\n' "$suite_index" "$1"
}
fail_test() {
  echo "not ok - $1" >&2
  echo "  $2" >&2
  exit 1
}
assert_eq() { [ "$1" = "$2" ] || fail_test "$3" "expected [$2], got [$1]"; }
assert_contains() { case "$1" in *"$2"*) ;; *) fail_test "$3" "missing [$2] in: $1" ;; esac; }
assert_not_contains() { case "$1" in *"$2"*) fail_test "$3" "unexpected [$2] in: $1" ;; esac; }

rootdir="$tmp/root"
maindir="$tmp/main"
mkdir -p "$rootdir/.cargo" "$rootdir/scripts"
cat >"$rootdir/.cargo/config.toml" <<'EOF'
[build]
rustc-wrapper = "scripts/rustc-wrapper.sh"
EOF
printf '#!/usr/bin/env bash\nexit 0\n' >"$rootdir/scripts/rustc-wrapper.sh"
chmod +x "$rootdir/scripts/rustc-wrapper.sh"
printf 'lock\n' >"$rootdir/Cargo.lock"
printf 'toolchain\n' >"$rootdir/rust-toolchain.toml"

cache_home="$tmp/cache-home"
cache_sock="$tmp/cache-sock"
run_status() {
  set +e
  out=$(env \
    -u CARGO_INCREMENTAL \
    -u RUSTC_WRAPPER \
    -u CI \
    -u GITHUB_ACTIONS \
    -u CARGO_TARGET_DIR \
    PATH="$bin:/usr/bin:/bin" \
    NSESSION_BUILD_CACHE_COMMON_DIR= \
    NSESSION_TEST_STATUS_ROOT="$rootdir" \
    NSESSION_TEST_STATUS_MAIN="$maindir" \
    NSESSION_BUILD_CACHE_HOME="$cache_home" \
    NSESSION_BUILD_CACHE_SOCKET_DIR="$cache_sock" \
    TMPDIR="$tmp" "$@" \
    bash "$status" 2>"$tmp/stderr")
  rc=$?
  set -e
}

run_status
assert_eq "$rc" 0 'status exits 0 with a missing pinned tool'
assert_contains "$out" "workspace: $rootdir" 'status reports the workspace'
assert_contains "$out" "private target: $rootdir/target" 'status reports the private target'
assert_contains "$out" 'target bytes: 0 B (not created yet)' 'status reports missing target as 0 B'
assert_contains "$out" 'target incremental bytes: 0 B (absent)' 'status reports absent incremental as 0 B'
assert_contains "$out" "main worktree: $maindir" 'status reports the main worktree'
assert_contains "$out" 'CARGO_INCREMENTAL: unset in this shell (Cargo.toml profiles apply; Gates/hooks/filtered-test default to 0)' 'status explains unset CARGO_INCREMENTAL'
assert_contains "$out" 'local compiler cache (pinned sccache 0.21.0)' 'status reports the pinned cache owner'
assert_contains "$out" 'wrapper: .cargo/config.toml selects scripts/rustc-wrapper.sh (executable)' 'status reports the repository wrapper'
assert_contains "$out" "pinned tool: not installed at $cache_home/tool/v0.21.0/sccache" 'status reports the missing pinned tool'
assert_contains "$out" 'Fix: just build-cache-setup' 'status names the pinned-tool setup path'
assert_contains "$out" 'basedirs: per compile' 'status reports dynamic basedirs'
assert_contains "$out" 'daemon: not running' 'status does not start a daemon'
assert_not_contains "$out" 'seed' 'status no longer reports the retired CoW seed mechanism'
[ ! -e "$cache_home" ] || fail_test 'status must be read-only' "status created the cache home $cache_home"
[ ! -e "$cache_sock" ] || fail_test 'status must be read-only' "status created the socket dir $cache_sock"
[ ! -e "$rootdir/target" ] || fail_test 'status must be read-only' "status created $rootdir/target"
pass_test 'status reports the cache owner, private target and read-only state'

mkdir -p "$rootdir/target/debug/deps"
dd if=/dev/zero of="$rootdir/target/debug/deps/sample.rlib" bs=1024 count=64 2>/dev/null
run_status
assert_eq "$rc" 0 'status exits 0 with target/debug/deps present'
assert_not_contains "$out" 'target bytes: 0 B' 'status reports non-zero target bytes'
assert_contains "$out" 'target incremental bytes: 0 B (absent)' 'status reports absent incremental when only deps exist'
[ ! -e "$rootdir/target/debug/incremental" ] || fail_test 'status must be read-only' "status created $rootdir/target/debug/incremental"
pass_test 'status reports non-zero target usage without creating incremental dir'

mkdir -p "$rootdir/target/debug/incremental/demo-hash"
dd if=/dev/zero of="$rootdir/target/debug/incremental/demo-hash/data.bin" bs=1024 count=128 2>/dev/null
run_status
assert_eq "$rc" 0 'status exits 0 with incremental dir present'
assert_contains "$out" 'target incremental bytes:' 'status reports incremental bytes'
assert_contains "$out" '(1 subdirs)' 'status reports incremental subdir count'
[ -f "$rootdir/target/debug/incremental/demo-hash/data.bin" ] || fail_test 'status must be read-only' 'status modified incremental contents'
pass_test 'status reports target/debug/incremental bytes and subdir count read-only'

cat >"$rootdir/Cargo.toml" <<'EOF'
[workspace]
members = []

[profile.dev]
debug = "line-tables-only"
incremental = true

[profile.dev.package."*"]
debug = 0

[profile.test]
debug = 0
opt-level = 0
incremental = false
EOF
run_status CARGO_INCREMENTAL=1
assert_eq "$rc" 0 'status exits 0 with Cargo.toml and CARGO_INCREMENTAL=1'
assert_contains "$out" 'cargo profiles: dev(debug=line-tables-only, incremental=true), dev.package.*(debug=0), test(debug=0, incremental=false)' 'status reports Cargo.toml profile policy'
assert_contains "$out" 'CARGO_INCREMENTAL: 1 in this shell (overrides Cargo profile/Gate defaults)' 'status reports explicit CARGO_INCREMENTAL override'
pass_test 'status reports Cargo profile summary and explicit CARGO_INCREMENTAL override'

run_status CI=true
assert_eq "$rc" 0 'status exits 0 in CI'
assert_contains "$out" 'CI: set — the wrapper deliberately execs rustc directly here' 'status explains the CI bypass'
pass_test 'status explains the CI wrapper bypass'

echo "build-cache-status selftest OK ✓ cache owner, private target, incremental bytes, profiles, CI bypass, no retired seed state"
