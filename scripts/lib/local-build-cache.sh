#!/usr/bin/env bash
# Shared owner for the local Rust compiler-cache layout (#5192).
# Sourced by scripts/rustc-wrapper.sh, build-cache-status.sh,
# build-cache-verify.sh and build-cache-setup.sh. Never executed directly.
#
# The cache is per repository identity, OS user and host. It is deliberately
# not the machine-wide ~/Library/Caches/Mozilla.sccache server: a private Unix
# socket and disk store keep this project's SCCACHE_BASEDIRS dynamic
# normalization away from unrelated repositories and from any global daemon.

NSESSION_BUILD_CACHE_VERSION='0.21.0'
NSESSION_BUILD_CACHE_DEFAULT_SIZE='25G'
# sccache dispatches on its argv[0] file stem: anything other than `sccache`
# is treated as "sccache <compiler> ...". The version therefore lives in the
# directory name and the executable stays exactly `sccache`.
NSESSION_BUILD_CACHE_PROVENANCE_NAME='provenance'

# True when every argument is an absolute path. Used before trusting overrides.
ns_cache_is_absolute() {
  case ${1:-} in
    /*) return 0 ;;
    *) return 1 ;;
  esac
}

# Print the canonical workspace root for this Cargo invocation.
# Cargo sets NSESSION_BUILD_CACHE_WORKSPACE_ROOT through .cargo/config.toml
# [env] relative=true; the fallback keeps direct wrapper tests honest.
ns_cache_workspace_root() {
  local fallback=${1:-} root
  root=${NSESSION_BUILD_CACHE_WORKSPACE_ROOT:-}
  if [ -z "$root" ]; then root=$fallback; fi
  if ! ns_cache_is_absolute "$root"; then return 1; fi
  ( cd "$root" 2>/dev/null && pwd -P )
}

# Print the canonical Git common directory for a worktree. A linked worktree's
# .git file names .../.git/worktrees/<name>; the common directory is the shared
# repository state, which is the stable identity across all of its worktrees.
# One-shot verification snapshots (such as pre-push's `git clone --shared`)
# create a standalone .git directory; callers pass NSESSION_BUILD_CACHE_COMMON_DIR
# pointing at the owning repository's canonical common directory so snapshots
# reuse the same scope without sharing Cargo targets.
ns_cache_common_dir() {
  local root=${1:-} line gitdir override=${NSESSION_BUILD_CACHE_COMMON_DIR:-}
  if [ -n "$override" ]; then
    ns_cache_is_absolute "$override" || return 1
    [ -d "$override" ] || return 1
    ( cd "$override" 2>/dev/null && pwd -P )
    return $?
  fi
  if [ -d "$root/.git" ]; then
    ( cd "$root/.git" && pwd -P )
    return 0
  fi
  if [ -f "$root/.git" ]; then
    IFS= read -r line < "$root/.git" || return 1
    case $line in
      gitdir:*) gitdir=${line#gitdir:} ;;
      *) return 1 ;;
    esac
    # Trim leading and trailing whitespace without spawning a process.
    gitdir=${gitdir#"${gitdir%%[![:space:]]*}"}
    gitdir=${gitdir%"${gitdir##*[![:space:]]}"}
    if ! ns_cache_is_absolute "$gitdir"; then gitdir="$root/$gitdir"; fi
    gitdir=$( cd "$gitdir" 2>/dev/null && pwd -P ) || return 1
    case $gitdir in
      */worktrees/*) printf '%s\n' "${gitdir%/worktrees/*}" ;;
      *) printf '%s\n' "$gitdir" ;;
    esac
    return 0
  fi
  return 1
}

# Print a stable, filesystem-safe scope for the repository. The scope is cached
# in the common Git directory so concurrent worktrees converge without running
# git or hashing on every rustc invocation. A missing cache file is written
# atomically; a read-only .git falls back to recomputing the same value.
ns_cache_scope() {
  local root=${1:-} common=${2:-} scope base
  if [ -n "$common" ] && [ -f "$common/nession-build-cache-scope-v2" ]; then
    IFS= read -r scope < "$common/nession-build-cache-scope-v2" || scope=''
    case $scope in
      ''|*[!A-Za-z0-9._-]*) scope='' ;;
    esac
    if [ -n "$scope" ]; then
      printf '%s\n' "$scope"
      return 0
    fi
  fi
  # The identity is the repository common directory, never the checkout path or
  # branch. A linked worktree's root basename differs by branch; using it would
  # give every worktree a different store.
  if [ -n "$common" ]; then
    case $common in
      */.git) base=${common%/.git}; base=${base##*/} ;;
      *.git) base=${common##*/}; base=${base%.git} ;;
      *) base=${common##*/} ;;
    esac
  else
    base=${root##*/}
  fi
  base=${base:0:24}
  base=${base//[^A-Za-z0-9._-]/-}
  if [ -z "$base" ]; then base=repo; fi
  if [ -n "$common" ]; then
    set -- $( printf '%s' "$common" | cksum )
  else
    set -- $( printf '%s' "$root" | cksum )
  fi
  scope="$base-$1"
  if [ -n "$common" ] && [ "${NSESSION_BUILD_CACHE_SCOPE_READONLY:-0}" != "1" ]; then
    local tmp="$common/.nession-build-cache-scope-v2.$$"
    if ( umask 077; printf '%s\n' "$scope" > "$tmp" && mv -f "$tmp" "$common/nession-build-cache-scope-v2" ) 2>/dev/null; then
      :
    else
      rm -f "$tmp" 2>/dev/null || true
    fi
  fi
  printf '%s\n' "$scope"
}

# Base directory for user-local cache state. NSESSION_BUILD_CACHE_HOME is an
# explicit test/advanced override; invalid relative values fail closed.
ns_cache_base() {
  local base=${NSESSION_BUILD_CACHE_HOME:-}
  if [ -n "$base" ]; then
    ns_cache_is_absolute "$base" || return 1
    printf '%s\n' "$base"
    return 0
  fi
  if [ -z "${HOME:-}" ]; then return 1; fi
  printf '%s\n' "$HOME/.nession/build-cache/nession"
}

# Pinned sccache binary. Never resolve it from PATH: a Homebrew/global version
# cannot silently change the cache key or daemon semantics.
ns_cache_tool() {
  local base=${1:-} tool=${NSESSION_BUILD_CACHE_TOOL:-}
  if [ -n "$tool" ]; then
    ns_cache_is_absolute "$tool" || return 1
    printf '%s\n' "$tool"
    return 0
  fi
  printf '%s\n' "$base/tool/v$NSESSION_BUILD_CACHE_VERSION/sccache"
}

# One artifact/runtime generation per repository scope and pinned tool version.
ns_cache_store() {
  printf '%s\n' "$1/$2/v$NSESSION_BUILD_CACHE_VERSION"
}

# Short private socket path. macOS sun_path is 104 bytes, so the socket must
# not live under a deep HOME. The directory is user-private and validated
# before use; /tmp is ephemeral and the canonical store stays in HOME.
ns_cache_socket_dir() {
  local dir=${NSESSION_BUILD_CACHE_SOCKET_DIR:-}
  if [ -n "$dir" ]; then
    ns_cache_is_absolute "$dir" || return 1
    printf '%s\n' "$dir"
    return 0
  fi
  if [ -z "${UID:-}" ]; then return 1; fi
  printf '/tmp/nession-build-cache-%s\n' "$UID"
}

ns_cache_socket() {
  printf '%s/%s.sock\n' "$1" "$2"
}

ns_cache_config() {
  printf '%s/runtime/config.toml\n' "$1"
}

# Durable short private TMPDIR for the sccache daemon, placed beside the Unix
# socket so callers inside ephemeral test-runtime sandboxes cannot poison the
# shared daemon with a deleted TMPDIR, while staying well under macOS SUN_LEN
# (104 bytes) for sccache's internal startup-notify socket (#5762).
ns_cache_tmp_dir() {
  printf '%s/tmp\n' "$1"
}

# Create the private store and socket directories. Runs mkdir in a subshell so
# the caller's umask (and therefore rustc output permissions) is unchanged.
ns_cache_ensure_store() {
  local store=${1:-} socket_dir=${2:-} tmp_dir
  tmp_dir=$( ns_cache_tmp_dir "$socket_dir" ) || return 1
  ( umask 077
    mkdir -p "$store/artifacts" "$store/runtime" "$store/metrics" "$tmp_dir" || exit 1
    if [ ! -d "$socket_dir" ]; then mkdir -p "$socket_dir" || exit 1; fi
    chmod 700 "$store" "$store/artifacts" "$store/runtime" "$store/metrics" "$socket_dir" "$tmp_dir" 2>/dev/null || true
  ) || return 1
  [ -d "$socket_dir" ] && [ ! -L "$socket_dir" ] && [ -O "$socket_dir" ] || return 1
  return 0
}

# Write the project-only disk configuration once. SCCACHE_CONF points here so
# a user's global sccache config cannot add remote backends or another store.
ns_cache_write_config() {
  local store=${1:-} cfg tmp
  cfg=$( ns_cache_config "$store" ) || return 1
  [ -f "$cfg" ] && return 0
  tmp="$cfg.$$"
  if ( umask 077
       printf '%s\n' \
         '# Managed by Nession (#5192). Local disk backend only.' \
         '# The wrapper supplies SCCACHE_BASEDIRS dynamically for each compile.' \
         '[cache.disk]' \
         "dir = \"$store/artifacts\"" > "$tmp" &&
       mv -f "$tmp" "$cfg" ); then
    return 0
  fi
  rm -f "$tmp" 2>/dev/null || true
  return 1
}

# Print the configured cache size (sccache syntax, e.g. 25G).
ns_cache_size() {
  local size=${NSESSION_BUILD_CACHE_SIZE:-$NSESSION_BUILD_CACHE_DEFAULT_SIZE}
  case $size in
    ''|*[!0-9KMGTPkmgtp]*) return 1 ;;
  esac
  printf '%s\n' "$size"
}

# Convert an sccache size string (e.g. 25G, 512M, 1024K, or bytes) to KiB.
ns_cache_size_to_kb() {
  local raw=${1:-}
  [ -n "$raw" ] || return 1
  awk -v s="$raw" 'BEGIN {
    if (s ~ /^[0-9]+[Kk]$/) { n = substr(s, 1, length(s)-1) + 0; printf "%.0f\n", n; exit 0 }
    if (s ~ /^[0-9]+[Mm]$/) { n = substr(s, 1, length(s)-1) + 0; printf "%.0f\n", n * 1024; exit 0 }
    if (s ~ /^[0-9]+[Gg]$/) { n = substr(s, 1, length(s)-1) + 0; printf "%.0f\n", n * 1024 * 1024; exit 0 }
    if (s ~ /^[0-9]+[Tt]$/) { n = substr(s, 1, length(s)-1) + 0; printf "%.0f\n", n * 1024 * 1024 * 1024; exit 0 }
    if (s ~ /^[0-9]+[Pp]$/) { n = substr(s, 1, length(s)-1) + 0; printf "%.0f\n", n * 1024 * 1024 * 1024 * 1024; exit 0 }
    if (s ~ /^[0-9]+$/)     { n = s + 0; printf "%.0f\n", n / 1024; exit 0 }
    exit 1
  }'
}

# Print the incremental policy: 1 (default, non-incremental units shared),
# cache (experimental: incremental units cached too), or unsupported.
ns_cache_incremental_policy() {
  local policy=${NSESSION_BUILD_CACHE_INCREMENTAL:-1}
  case $policy in
    1|cache) printf '%s\n' "$policy" ;;
    *) return 1 ;;
  esac
}

# Emit one bounded bypass notice per parent Cargo process. rustc is invoked once
# per crate, so printing unconditionally would bury the real compiler output.
# The stamp is best-effort; if no writable temp directory exists, print once.
ns_cache_notice_once() {
  local message=${1:-} key=${2:-$PPID} stamp dir
  dir=${TMPDIR:-/tmp}
  stamp="$dir/nession-build-cache-notice.$key"
  if [ -e "$stamp" ]; then return 0; fi
  if ( umask 077; : > "$stamp" ) 2>/dev/null; then
    printf '%s\n' "$message" >&2
  else
    printf '%s\n' "$message" >&2
  fi
}

# Remove every environment override that could redirect the pinned daemon to a
# remote backend, distributed compilation or another server. Only SCCACHE_*
# variables are touched; user credentials for other tools are untouched.
ns_cache_sanitize_env() {
  local name
  for name in \
    SCCACHE_BUCKET SCCACHE_ENDPOINT SCCACHE_REGION SCCACHE_S3_KEY_PREFIX \
    SCCACHE_S3_USE_SSL SCCACHE_S3_NO_CREDENTIALS SCCACHE_S3_RW_MODE \
    SCCACHE_S3_SERVER_SIDE_ENCRYPTION SCCACHE_S3_SERVER_SIDE_ENCRYPTION_AWS_KMS \
    SCCACHE_S3_SERVER_SIDE_ENCRYPTION_KMS_KEY_ID SCCACHE_S3_ENABLE_VIRTUAL_HOST_STYLE \
    SCCACHE_GCS SCCACHE_GCS_BUCKET SCCACHE_GCS_FALLBACK SCCACHE_GCS_FALLBACK_BUCKET \
    SCCACHE_GCS_FALLBACK_CREDENTIALS_URL SCCACHE_GCS_FALLBACK_KEY_PREFIX \
    SCCACHE_GCS_OAUTH_URL SCCACHE_GCS_RW_MODE SCCACHE_GCS_SERVICE_ACCOUNT \
    SCCACHE_REDIS SCCACHE_REDIS_ENDPOINT SCCACHE_REDIS_CLUSTER_ENDPOINTS \
    SCCACHE_REDIS_USERNAME SCCACHE_REDIS_PASSWORD SCCACHE_REDIS_DB \
    SCCACHE_REDIS_EXPIRATION SCCACHE_REDIS_TTL SCCACHE_REDIS_KEY_PREFIX \
    SCCACHE_REDIS_RW_MODE SCCACHE_REDIS_IO_TIMEOUT_SECS \
    SCCACHE_MEMCACHED SCCACHE_MEMCACHED_ENDPOINT SCCACHE_MEMCACHED_USERNAME \
    SCCACHE_MEMCACHED_PASSWORD SCCACHE_MEMCACHED_EXPIRATION \
    SCCACHE_MEMCACHED_KEY_PREFIX SCCACHE_MEMCACHED_RW_MODE \
    SCCACHE_AZURE_BLOB_CONTAINER SCCACHE_AZURE_CONNECTION_STRING \
    SCCACHE_AZURE_ENDPOINT SCCACHE_AZURE_KEY_PREFIX SCCACHE_AZURE_RW_MODE \
    SCCACHE_AZURE_STORAGE_ACCOUNT \
    SCCACHE_WEBDAV_ENDPOINT SCCACHE_WEBDAV_KEY_PREFIX SCCACHE_WEBDAV_PASSWORD \
    SCCACHE_WEBDAV_RW_MODE SCCACHE_WEBDAV_TOKEN SCCACHE_WEBDAV_USERNAME \
    SCCACHE_WEBDAV_DISABLE_CREATE_DIR \
    SCCACHE_OSS_BUCKET SCCACHE_OSS_ENDPOINT SCCACHE_OSS_KEY_PREFIX \
    SCCACHE_OSS_NO_CREDENTIALS SCCACHE_OSS_RW_MODE \
    SCCACHE_COS_BUCKET SCCACHE_COS_ENDPOINT SCCACHE_COS_KEY_PREFIX SCCACHE_COS_RW_MODE \
    SCCACHE_GHA_ENABLED SCCACHE_GHA_RW_MODE SCCACHE_GHA_VERSION \
    SCCACHE_MULTILEVEL_CHAIN SCCACHE_MULTILEVEL_WRITE_ERROR_POLICY \
    SCCACHE_CLIENT_SIDE SCCACHE_DIST_CLIENT_CACHE_DIR \
    SCCACHE_SERVER_PORT SCCACHE_START_SERVER SCCACHE_STARTUP_NOTIFY \
    SCCACHE_SKIP_CACHE_CHECK SCCACHE_CACHED_CONF; do
    unset "$name" 2>/dev/null || true
  done
  unset ACTIONS_CACHE_URL ACTIONS_RUNTIME_TOKEN 2>/dev/null || true
  return 0
}
