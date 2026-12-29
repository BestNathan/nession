#!/usr/bin/env bash
# Cargo rustc wrapper for local development (#5192).
#
# Cargo passes the real rustc path as argv[1]. Local builds use a pinned,
# project-local sccache daemon and disk store; CI, explicit opt-out and any
# unavailable cache infrastructure fall through to the real rustc. The wrapper
# is policy-free: target layout, profiles and build selection stay with
# Cargo/just.
#
# The per-compile SCCACHE_BASEDIRS value is the canonical checkout root (plus
# CARGO_TARGET_DIR when it is set). sccache 0.21.0 reads that value from each
# compile's environment, so two worktrees can use one daemon without a global
# normalization. SCCACHE_BASEDIRS_VERBATIM_ENV_DEPS keeps crates that bake
# env!("CARGO_MANIFEST_DIR") into their output per-checkout instead of
# reusing another worktree's absolute path.
set -euo pipefail

if [ "$#" -lt 1 ]; then
  echo "rustc-wrapper: Cargo did not provide a rustc executable" >&2
  echo "  Fix: invoke this wrapper through Cargo, or pass rustc as the first argument" >&2
  exit 2
fi

rustc_bin=$1
shift

bypass_exec() {
  exec "$rustc_bin" "$@"
}

# CI keeps its existing rust-cache target path and must never start sccache.
if [ "${CI:-}" = "true" ] || [ "${GITHUB_ACTIONS:-}" = "true" ]; then
  bypass_exec "$@"
fi

if [ "${NSESSION_DISABLE_SCCACHE:-0}" = "1" ]; then
  bypass_exec "$@"
fi

wrapper_dir=$( cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P )
# shellcheck source=lib/local-build-cache.sh
. "$wrapper_dir/lib/local-build-cache.sh"

if ! incremental_policy=$( ns_cache_incremental_policy ); then
  ns_cache_notice_once "nession build cache: bypassed (NSESSION_BUILD_CACHE_INCREMENTAL must be 1 or cache); using plain rustc"
  bypass_exec "$@"
fi

if ! cache_size=$( ns_cache_size ); then
  ns_cache_notice_once "nession build cache: bypassed (NSESSION_BUILD_CACHE_SIZE has invalid sccache syntax); using plain rustc"
  bypass_exec "$@"
fi

workspace_root=$( ns_cache_workspace_root "$wrapper_dir/.." ) || {
  ns_cache_notice_once "nession build cache: bypassed (cannot resolve the canonical workspace root); using plain rustc"
  bypass_exec "$@"
}

base=$( ns_cache_base ) || {
  ns_cache_notice_once "nession build cache: bypassed (NSESSION_BUILD_CACHE_HOME must be an absolute path); using plain rustc"
  bypass_exec "$@"
}

tool=$( ns_cache_tool "$base" ) || {
  ns_cache_notice_once "nession build cache: bypassed (NSESSION_BUILD_CACHE_TOOL must be an absolute path); using plain rustc"
  bypass_exec "$@"
}

if [ -n "${NSESSION_BUILD_CACHE_COMMON_DIR:-}" ]; then
  common_dir=$( ns_cache_common_dir "$workspace_root" ) || {
    ns_cache_notice_once "nession build cache: bypassed (NSESSION_BUILD_CACHE_COMMON_DIR must be an existing absolute directory); using plain rustc"
    bypass_exec "$@"
  }
fi

if [ ! -x "$tool" ]; then
  ns_cache_notice_once "nession build cache: bypassed (pinned sccache $NSESSION_BUILD_CACHE_VERSION is not installed at $tool); run: just build-cache-setup"
  bypass_exec "$@"
fi

if [ -z "${NSESSION_BUILD_CACHE_COMMON_DIR:-}" ]; then
  common_dir=$( ns_cache_common_dir "$workspace_root" 2>/dev/null || true )
fi
scope=$( ns_cache_scope "$workspace_root" "$common_dir" ) || {
  ns_cache_notice_once "nession build cache: bypassed (cannot derive a stable repository scope); using plain rustc"
  bypass_exec "$@"
}

store=$( ns_cache_store "$base" "$scope" )
socket_dir=$( ns_cache_socket_dir ) || {
  ns_cache_notice_once "nession build cache: bypassed (NSESSION_BUILD_CACHE_SOCKET_DIR must be an absolute path); using plain rustc"
  bypass_exec "$@"
}
socket=$( ns_cache_socket "$socket_dir" "$scope" )

if ! ns_cache_ensure_store "$store" "$socket_dir"; then
  ns_cache_notice_once "nession build cache: bypassed (cannot create the private store under $store); using plain rustc"
  bypass_exec "$@"
fi

if ! ns_cache_write_config "$store"; then
  ns_cache_notice_once "nession build cache: bypassed (cannot write $store/runtime/config.toml); using plain rustc"
  bypass_exec "$@"
fi

# Normalize only the actual checkout and an explicitly set private target dir.
# Never normalize the common parent: that would weaken real compiler inputs.
basedirs=$workspace_root
if [ -n "${CARGO_TARGET_DIR:-}" ] && ns_cache_is_absolute "$CARGO_TARGET_DIR"; then
  case "$CARGO_TARGET_DIR" in
    "$workspace_root"|"$workspace_root"/*) ;;
    *) basedirs="$basedirs:$CARGO_TARGET_DIR" ;;
  esac
fi

ns_cache_sanitize_env

# Pin a durable, short private TMPDIR beside the socket before invoking sccache
# so a daemon lazily started inside an ephemeral test-runtime cannot inherit a
# TMPDIR that gets deleted when that run exits, while staying under macOS
# SUN_LEN (104 bytes) for sccache's startup-notify socket (#5762).
cache_tmp=$( ns_cache_tmp_dir "$socket_dir" )
export TMPDIR="$cache_tmp"

export SCCACHE_SERVER_UDS="$socket"
export SCCACHE_DIR="$store/artifacts"
export SCCACHE_CACHE_SIZE="$cache_size"
export SCCACHE_CONF=$( ns_cache_config "$store" )
export SCCACHE_BASEDIRS="$basedirs"
export SCCACHE_BASEDIRS_VERBATIM_ENV_DEPS="CARGO_MANIFEST_DIR,CARGO_MANIFEST_PATH"
export SCCACHE_ALLOW_INCREMENTAL="$incremental_policy"
# Supported fail-open: if the private daemon cannot be reached or started, this
# compile runs the real compiler locally. It never retries a compiler failure.
export SCCACHE_IGNORE_SERVER_IO_ERROR=1

if [ "${NSESSION_BUILD_CACHE_DIAGNOSTICS:-0}" = "1" ]; then
  printf 'nession build cache: enabled version=%s scope=%s store=%s socket=%s basedirs=%s incremental=%s\n' \
    "$NSESSION_BUILD_CACHE_VERSION" "$scope" "$store" "$socket" "$basedirs" "$incremental_policy" >&2
fi

exec "$tool" "$rustc_bin" "$@"
