#!/usr/bin/env bash
# Regression tests for scripts/rustc-wrapper.sh (#5192).
#
# The wrapper is the only transparent compiler entry. These tests pin:
#   * pinned-tool selection (never a PATH sccache);
#   * per-compile SCCACHE_BASEDIRS + path-sensitive env-deps protection;
#   * private store/socket/config and remote-backend sanitization;
#   * CI / explicit opt-out / missing-tool fallback with one bounded notice;
#   * argument preservation and true compiler exit-code propagation.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
wrapper="$root/scripts/rustc-wrapper.sh"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

repo="$tmp/repo"
home="$tmp/cache"
sockdir="$tmp/sock"
log="$tmp/log"
err="$tmp/err"
mkdir -p "$repo/.git" "$home/tool/v0.21.0" "$sockdir" "$tmp/pathbin"

fake_rustc="$tmp/fake-rustc"
cat >"$fake_rustc" <<'EOF'
#!/usr/bin/env bash
printf 'rustc-pid=%s\n' "$$" >>"$NSESSION_WRAPPER_TEST_LOG"
printf 'rustc-tmpdir=<<%s>>\n' "${TMPDIR-unset}" >>"$NSESSION_WRAPPER_TEST_LOG"
for arg in "$@"; do printf 'rustc-arg=<<%s>>\n' "$arg" >>"$NSESSION_WRAPPER_TEST_LOG"; done
if [ "${NSESSION_WRAPPER_TEST_FAIL:-0}" = "1" ]; then
  echo "fake rustc: deliberate failure" >&2
  exit 42
fi
exit 0
EOF
chmod +x "$fake_rustc"

tool="$home/tool/v0.21.0/sccache"
cat >"$tool" <<'EOF'
#!/usr/bin/env bash
{
  printf 'tool-called=%s\n' "$1"
  printf 'basedirs=<<%s>>\n' "${SCCACHE_BASEDIRS-unset}"
  printf 'basedirs_verbatim=<<%s>>\n' "${SCCACHE_BASEDIRS_VERBATIM_ENV_DEPS-unset}"
  printf 'allow_incremental=<<%s>>\n' "${SCCACHE_ALLOW_INCREMENTAL-unset}"
  printf 'ignore_io=<<%s>>\n' "${SCCACHE_IGNORE_SERVER_IO_ERROR-unset}"
  printf 'server_uds=<<%s>>\n' "${SCCACHE_SERVER_UDS-unset}"
  printf 'cache_dir=<<%s>>\n' "${SCCACHE_DIR-unset}"
  printf 'cache_size=<<%s>>\n' "${SCCACHE_CACHE_SIZE-unset}"
  printf 'conf=<<%s>>\n' "${SCCACHE_CONF-unset}"
  printf 'tmpdir=<<%s>>\n' "${TMPDIR-unset}"
  printf 'bucket=<<%s>>\n' "${SCCACHE_BUCKET-unset}"
  printf 'server_port=<<%s>>\n' "${SCCACHE_SERVER_PORT-unset}"
} >>"$NSESSION_WRAPPER_TEST_LOG"
rustc=$1
shift
exec "$rustc" "$@"
EOF
chmod +x "$tool"

# A PATH sccache must never be selected by the wrapper.
cat >"$tmp/pathbin/sccache" <<'EOF'
#!/usr/bin/env bash
echo "PATH-SCCACHE-CALLED" >>"$NSESSION_WRAPPER_TEST_LOG"
exit 99
EOF
chmod +x "$tmp/pathbin/sccache"

fail() {
  echo "rustc-wrapper selftest failed: $1" >&2
  echo "  Fix: keep scripts/rustc-wrapper.sh + scripts/lib/local-build-cache.sh consistent" >&2
  if [ -f "$err" ]; then sed 's/^/  stderr: /' "$err" >&2; fi
  if [ -f "$log" ]; then sed 's/^/  log: /' "$log" >&2; fi
  exit 1
}

contains() { # $1 file, $2 needle, $3 label
  grep -Fq -- "$2" "$1" || fail "$3 (missing [$2])"
}
not_contains() { # $1 file, $2 needle, $3 label
  if grep -Fq -- "$2" "$1"; then fail "$3 (unexpected [$2])"; fi
}
count_contains() { # $1 file, $2 needle
  local n
  n=$(grep -Fc -- "$2" "$1" 2>/dev/null || true)
  printf '%s' "${n:-0}"
}

canonical_repo=$( cd "$repo" && pwd -P )

# GitHub Actions exports CI=true and GITHUB_ACTIONS=true to every step; the
# wrapper bypasses the cache there by design. Clear both so only the explicit
# bypass cases below (whose assignments come later and win) can trigger it.
run() { # remaining args are env assignments
  : >"$log"
  : >"$err"
  set +e
  env CI= GITHUB_ACTIONS= NSESSION_BUILD_CACHE_COMMON_DIR= \
    PATH="$tmp/pathbin:/usr/bin:/bin" \
    NSESSION_BUILD_CACHE_WORKSPACE_ROOT="$repo" \
    NSESSION_BUILD_CACHE_HOME="$home" \
    NSESSION_BUILD_CACHE_SOCKET_DIR="$sockdir" \
    TMPDIR="$tmp" \
    NSESSION_WRAPPER_TEST_LOG="$log" \
    "$@" \
    "$wrapper" "$fake_rustc" --crate-name demo "arg with space" >/dev/null 2>"$err"
  rc=$?
  set -e
}

# --- 1. pinned tool, dynamic basedirs, private layout, sanitized env ---------
SCCACHE_BUCKET=inherited-bucket SCCACHE_SERVER_PORT=4999 run
[ "$rc" -eq 0 ] || fail "local pinned-tool invocation exited $rc"
contains "$log" "tool-called=$fake_rustc" "the pinned tool was not invoked with rustc"
contains "$log" "basedirs=<<$canonical_repo>>" "SCCACHE_BASEDIRS is not the canonical checkout root"
contains "$log" "basedirs_verbatim=<<CARGO_MANIFEST_DIR,CARGO_MANIFEST_PATH>>" "path-sensitive env deps are not verbatim"
contains "$log" "allow_incremental=<<1>>" "default incremental bypass is not 1"
contains "$log" "ignore_io=<<1>>" "supported fail-open is not enabled"
contains "$log" "server_uds=<<$sockdir/" "the private UDS is not selected"
contains "$log" "/v0.21.0/artifacts>>" "the store is not versioned under the private cache home"
contains "$log" "/v0.21.0/runtime/config.toml>>" "the project-only config is not selected"
contains "$log" "tmpdir=<<$sockdir/tmp>>" "durable short TMPDIR was not exported to sccache"
contains "$log" "cache_size=<<25G>>" "default cache size is not 25G"
contains "$log" "bucket=<<unset>>" "an inherited remote bucket was not sanitized"
contains "$log" "server_port=<<unset>>" "an inherited global server port was not sanitized"
contains "$log" "rustc-arg=<<--crate-name>>" "rustc arguments were not preserved"
contains "$log" "rustc-arg=<<arg with space>>" "an argument containing a space was not preserved"
not_contains "$log" "PATH-SCCACHE-CALLED" "a PATH sccache was invoked instead of the pinned tool"
[ -d "$sockdir" ] || fail "the private socket directory was not created"
[ -d "$home" ] || fail "the private cache home was not created"

# --- 1b. durable TMPDIR survives ephemeral caller TMPDIR, and override works -
ephemeral_tmp="$tmp/ephemeral-test-runtime/tmp"
run TMPDIR="$ephemeral_tmp" NSESSION_BUILD_CACHE_SIZE=12G
[ "$rc" -eq 0 ] || fail "ephemeral TMPDIR + size override invocation exited $rc"
contains "$log" "cache_size=<<12G>>" "NSESSION_BUILD_CACHE_SIZE override was not honored"
exported_tmp=$(sed -n 's/^tmpdir=<<\(.*\)>>$/\1/p' "$log" | head -1)
[ -n "$exported_tmp" ] && [ -d "$exported_tmp" ] || fail "durable TMPDIR directory was not created ($exported_tmp)"
not_contains "$log" "tmpdir=<<$ephemeral_tmp>>" "ephemeral caller TMPDIR leaked to shared sccache daemon"

# --- 2. CARGO_TARGET_DIR is an explicitly qualified second basedir ----------
CARGO_TARGET_DIR="$tmp/private-target" run
[ "$rc" -eq 0 ] || fail "CARGO_TARGET_DIR invocation exited $rc"
contains "$log" "basedirs=<<$canonical_repo:$tmp/private-target>>" "CARGO_TARGET_DIR was not added as a basedir"

# --- 2b. pre-push snapshot inherits repo scope while keeping its own basedir -
repo_uds=$(sed -n 's/^server_uds=<<\(.*\)>>$/\1/p' "$log" | head -1)
repo_dir=$(sed -n 's/^cache_dir=<<\(.*\)>>$/\1/p' "$log" | head -1)
[ -n "$repo_uds" ] && [ -n "$repo_dir" ] || fail "failed to capture baseline repo socket/store"

snapshot="$tmp/nession-push-xyz/source"
mkdir -p "$snapshot/.git"
canonical_snapshot=$( cd "$snapshot" && pwd -P )
run NSESSION_BUILD_CACHE_WORKSPACE_ROOT="$snapshot" NSESSION_BUILD_CACHE_COMMON_DIR="$repo/.git"
[ "$rc" -eq 0 ] || fail "snapshot common-dir inheritance exited $rc"
contains "$log" "server_uds=<<$repo_uds>>" "snapshot did not inherit repository sccache socket"
contains "$log" "cache_dir=<<$repo_dir>>" "snapshot did not inherit repository sccache store"
contains "$log" "basedirs=<<$canonical_snapshot>>" "snapshot did not keep its own canonical basedir"
not_contains "$log" "basedirs=<<$canonical_repo>>" "snapshot leaked the main repo into SCCACHE_BASEDIRS"

# --- 3. CI and explicit opt-out bypass even with the tool installed ---------
run CI=true
[ "$rc" -eq 0 ] || fail "CI bypass exited $rc"
not_contains "$log" "tool-called=" "CI did not bypass the pinned tool"
contains "$log" "rustc-arg=<<--crate-name>>" "CI bypass did not run rustc"
contains "$log" "rustc-tmpdir=<<$tmp>>" "CI bypass unexpectedly changed caller TMPDIR"

run GITHUB_ACTIONS=true
[ "$rc" -eq 0 ] || fail "GITHUB_ACTIONS bypass exited $rc"
not_contains "$log" "tool-called=" "GITHUB_ACTIONS did not bypass the pinned tool"

run NSESSION_DISABLE_SCCACHE=1
[ "$rc" -eq 0 ] || fail "explicit opt-out exited $rc"
not_contains "$log" "tool-called=" "NSESSION_DISABLE_SCCACHE=1 did not bypass the pinned tool"
contains "$log" "rustc-tmpdir=<<$tmp>>" "explicit opt-out unexpectedly changed caller TMPDIR"

# --- 4. compiler failures stay compiler failures ----------------------------
run NSESSION_WRAPPER_TEST_FAIL=1
[ "$rc" -eq 42 ] || fail "compiler exit 42 was turned into $rc"
contains "$err" "fake rustc: deliberate failure" "compiler stderr was not propagated"
contains "$log" "tool-called=" "the failure did not go through the pinned tool"

# --- 5. missing pinned tool: plain rustc + one bounded notice ---------------
rm -f "$tool"
: >"$err"
set +e
env CI= GITHUB_ACTIONS= \
  PATH="$tmp/pathbin:/usr/bin:/bin" \
  NSESSION_BUILD_CACHE_WORKSPACE_ROOT="$repo" \
  NSESSION_BUILD_CACHE_HOME="$home" \
  NSESSION_BUILD_CACHE_SOCKET_DIR="$sockdir" \
  TMPDIR="$tmp" NSESSION_WRAPPER_TEST_LOG="$log" \
  "$wrapper" "$fake_rustc" --crate-name demo >/dev/null 2>>"$err"
rc1=$?
env CI= GITHUB_ACTIONS= \
  PATH="$tmp/pathbin:/usr/bin:/bin" \
  NSESSION_BUILD_CACHE_WORKSPACE_ROOT="$repo" \
  NSESSION_BUILD_CACHE_HOME="$home" \
  NSESSION_BUILD_CACHE_SOCKET_DIR="$sockdir" \
  TMPDIR="$tmp" NSESSION_WRAPPER_TEST_LOG="$log" \
  "$wrapper" "$fake_rustc" --crate-name demo >/dev/null 2>>"$err"
rc2=$?
set -e
[ "$rc1" -eq 0 ] && [ "$rc2" -eq 0 ] || fail "missing-tool fallback did not run rustc (rc=$rc1/$rc2)"
[ "$(count_contains "$err" 'pinned sccache 0.21.0 is not installed')" -eq 1 ] \
  || fail "the missing-tool notice was not emitted exactly once per Cargo process"

# --- 6. invalid overrides fail closed with a diagnostic ---------------------
# The tool is still absent; invalid values must be rejected before any tool
# lookup so the diagnostic names the actual problem. Clear the one-notice stamp
# so each distinct bypass reason can be asserted.
rm -f "$tmp"/nession-build-cache-notice.*
run NSESSION_BUILD_CACHE_HOME=relative/cache
[ "$rc" -eq 0 ] || fail "invalid cache home did not fall back to rustc"
contains "$err" "NSESSION_BUILD_CACHE_HOME must be an absolute path" "invalid cache home diagnostic missing"
not_contains "$log" "tool-called=" "invalid cache home still used the cache"

rm -f "$tmp"/nession-build-cache-notice.*
run NSESSION_BUILD_CACHE_INCREMENTAL=unsupported
[ "$rc" -eq 0 ] || fail "invalid incremental policy did not fall back to rustc"
contains "$err" "NSESSION_BUILD_CACHE_INCREMENTAL must be 1 or cache" "invalid incremental diagnostic missing"
not_contains "$log" "tool-called=" "invalid incremental policy still used the cache"

rm -f "$tmp"/nession-build-cache-notice.*
run NSESSION_BUILD_CACHE_SIZE=not-a-size
[ "$rc" -eq 0 ] || fail "invalid cache size did not fall back to rustc"
contains "$err" "NSESSION_BUILD_CACHE_SIZE has invalid sccache syntax" "invalid cache size diagnostic missing"
not_contains "$log" "tool-called=" "invalid cache size still used the cache"

rm -f "$tmp"/nession-build-cache-notice.*
run NSESSION_BUILD_CACHE_COMMON_DIR=relative/.git
[ "$rc" -eq 0 ] || fail "relative common dir did not fall back to rustc"
contains "$err" "NSESSION_BUILD_CACHE_COMMON_DIR must be an existing absolute directory" "relative common dir diagnostic missing"
not_contains "$log" "tool-called=" "relative common dir still used the cache"

rm -f "$tmp"/nession-build-cache-notice.*
run NSESSION_BUILD_CACHE_COMMON_DIR="$tmp/does-not-exist"
[ "$rc" -eq 0 ] || fail "missing common dir did not fall back to rustc"
contains "$err" "NSESSION_BUILD_CACHE_COMMON_DIR must be an existing absolute directory" "missing common dir diagnostic missing"
not_contains "$log" "tool-called=" "missing common dir still used the cache"

echo "rustc wrapper selftest OK ✓ pinned tool, durable TMPDIR, 25G default/override, dynamic basedirs, snapshot scope inheritance, isolation, sanitization, bypass, exit codes"
