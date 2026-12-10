#!/usr/bin/env bash
# Show Nession's local Rust build-cache state without modifying it.
#
# Read-only: this command never starts, restarts or zeroes the private daemon,
# never touches the global sccache daemon, and never resets counters. A missing
# daemon is reported as missing; zero counters are not presented as history.
set -euo pipefail

script_dir=$( cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P )
# shellcheck source=lib/seed-worktree.sh
. "$script_dir/lib/seed-worktree.sh"
# shellcheck source=lib/local-build-cache.sh
. "$script_dir/lib/local-build-cache.sh"
seed_target="$script_dir/seed-worktree-target.sh"

root=$(git rev-parse --show-toplevel 2>/dev/null) || {
  echo "build-cache-status: not inside a Git worktree" >&2
  echo "  Fix: run this command from the Nession repository" >&2
  exit 1
}
main=$(git -C "$root" worktree list --porcelain 2>/dev/null | sed -n '1s/^worktree //p') || true

echo "workspace: $root"
echo "private target: $root/target"
echo "main worktree: $main"

base=''
if [ -x "$seed_target" ]; then
  base=$(cd "$root" && bash "$seed_target" --print-base 2>/dev/null) || base=''
fi
base_registered=no
if [ -n "$base" ] && seed_worktree_is_registered "$root" "$base"; then
  base_registered=yes
fi
if [ -n "$base" ]; then
  if [ ! -d "$base" ]; then
    echo "dedicated seed base: unavailable (missing at $base)"
    echo "  Fix: just seed-worktree-base"
  elif [ "$base_registered" != yes ]; then
    echo "dedicated seed base: unavailable (not registered at $base)"
    echo "  Fix: remove the stale path, then run: just seed-worktree-base"
  elif [ -d "$base/target" ]; then
    echo "dedicated seed base: available ($base/target)"
  else
    echo "dedicated seed base: unavailable (no target/ at $base)"
    echo "  Fix: just seed-worktree-base"
  fi
else
  echo "dedicated seed base: unavailable (could not resolve the base path)"
fi

source_path=''
source_kind='unknown'
source_problem=''
if [ -x "$seed_target" ]; then
  source_info=$(cd "$root" && bash "$seed_target" --print-source --dest "$root" 2>/dev/null || true)
  source_path=$(printf '%s\n' "$source_info" | sed -n 's/^seed_source=//p' | tail -1)
  source_kind=$(printf '%s\n' "$source_info" | sed -n 's/^seed_source_kind=//p' | tail -1)
  source_problem=$(printf '%s\n' "$source_info" | sed -n 's/^seed_source_problem=//p' | tail -1)
fi

if [ -n "$source_problem" ]; then
  echo "resolved seed source: unavailable ($source_problem)"
  echo "  Fix: unset NSESSION_SEED_SOURCE or set it to an existing warm worktree"
elif [ -n "$source_path" ]; then
  case "$source_kind" in
    seed-base) label='dedicated seed base' ;;
    env) label='NSESSION_SEED_SOURCE' ;;
    explicit) label='explicit source' ;;
    main) label='main fallback' ;;
    *) label="$source_kind" ;;
  esac
  if [ ! -d "$source_path/target" ]; then
    echo "resolved seed source: $source_path ($label; no target/)"
    if [ "$source_kind" = main ]; then
      echo "  New worktrees will start cold; create/refresh the dedicated base: just seed-worktree-base"
    fi
  else
    echo "resolved seed source: $source_path ($label)"
    compatibility='compatible'
    for compatibility_file in Cargo.lock rust-toolchain.toml; do
      if [ -f "$source_path/$compatibility_file" ] || [ -f "$root/$compatibility_file" ]; then
        if ! cmp -s "$source_path/$compatibility_file" "$root/$compatibility_file"; then
          compatibility="$compatibility_file differs"
          break
        fi
      fi
    done
    echo "seed source compatibility: $compatibility"
    if [ "$compatibility" != "compatible" ]; then
      if [ "$source_kind" = seed-base ]; then
        echo "  Fix: refresh the dedicated base: just seed-worktree-base"
      else
        echo "  Fix: use a source whose Cargo.lock/rust-toolchain.toml match, or just seed-worktree-base"
      fi
    fi
  fi
else
  echo "resolved seed source: unavailable (scripts/seed-worktree-target.sh is missing)"
fi

echo
echo "local compiler cache (pinned sccache $NSESSION_BUILD_CACHE_VERSION)"
wrapper_cfg=$(sed -n 's/^rustc-wrapper *= *"\(.*\)"/\1/p' "$root/.cargo/config.toml" 2>/dev/null || true)
if [ -n "$wrapper_cfg" ] && [ -x "$root/$wrapper_cfg" ]; then
  echo "wrapper: .cargo/config.toml selects $wrapper_cfg (executable)"
elif [ -n "$wrapper_cfg" ]; then
  echo "wrapper: .cargo/config.toml selects $wrapper_cfg (MISSING or not executable)"
else
  echo "wrapper: .cargo/config.toml does not select a rustc-wrapper"
fi
if [ -n "${RUSTC_WRAPPER:-}" ]; then
  echo "RUSTC_WRAPPER: set in this shell ($RUSTC_WRAPPER) — it overrides the repository wrapper"
else
  echo "RUSTC_WRAPPER: not set in this shell (the repository config decides)"
fi
if [ "${CI:-}" = "true" ] || [ "${GITHUB_ACTIONS:-}" = "true" ]; then
  echo "CI: set — the wrapper deliberately execs rustc directly here"
fi

base_root=''
if base_root=$( ns_cache_base ); then
  common=''
  common=$( ns_cache_common_dir "$root" 2>/dev/null || true )
  scope=$( NSESSION_BUILD_CACHE_SCOPE_READONLY=1 ns_cache_scope "$root" "$common" 2>/dev/null || true )
  store=''
  if [ -n "$scope" ]; then store=$( ns_cache_store "$base_root" "$scope" ); fi
  socket_dir=$( ns_cache_socket_dir 2>/dev/null || true )
  socket=''
  if [ -n "$socket_dir" ] && [ -n "$scope" ]; then socket=$( ns_cache_socket "$socket_dir" "$scope" ); fi
  tool=$( ns_cache_tool "$base_root" 2>/dev/null || true )
  config=''
  if [ -n "$store" ]; then config=$( ns_cache_config "$store" ); fi

  echo "cache home: $base_root"
  echo "scope: ${scope:-unavailable} (repository common dir identity)"
  echo "store: ${store:-unavailable}"
  echo "config: ${config:-unavailable} (disk backend only)"
  echo "budget: $( ns_cache_size 2>/dev/null || echo invalid ) (NSESSION_BUILD_CACHE_SIZE overrides)"
  if [ -n "${CARGO_TARGET_DIR:-}" ]; then
    echo "basedirs: per compile — workspace root + CARGO_TARGET_DIR ($CARGO_TARGET_DIR)"
  else
    echo "basedirs: per compile — canonical workspace root only (no global parent)"
  fi
  echo "verbatim env deps: CARGO_MANIFEST_DIR, CARGO_MANIFEST_PATH (path-sensitive crates stay per-checkout)"
  echo "incremental policy: $( ns_cache_incremental_policy 2>/dev/null || echo invalid ) (1 = share non-incremental units; cache = experimental)"
  if [ -n "${CARGO_INCREMENTAL:-}" ]; then
    echo "CARGO_INCREMENTAL: $CARGO_INCREMENTAL in this shell (Cargo's own incremental setting)"
  fi

  if [ -n "$tool" ] && [ -x "$tool" ]; then
    echo "pinned tool: $tool"
    echo "pinned version: $("$tool" --version 2>/dev/null | head -1 || echo unavailable)"
    provenance="$(dirname "$tool")/$NSESSION_BUILD_CACHE_PROVENANCE_NAME"
    if [ -f "$provenance" ]; then
      echo "provenance: $provenance"
      while IFS= read -r line; do
        case "$line" in
          sha256=*|asset_url=*|installed_at=*|platform=*) echo "  $line" ;;
        esac
      done < "$provenance"
    else
      echo "provenance: MISSING — run: just build-cache-setup"
    fi
  else
    echo "pinned tool: not installed at $tool"
    echo "  Fix: just build-cache-setup   (then the next local build starts the private daemon lazily)"
  fi

  if [ -n "$store" ] && [ -d "$store" ]; then
    store_kb=$( du -sk "$store" 2>/dev/null | awk '{print $1}' )
    if [ -n "$store_kb" ]; then
      echo "store bytes: $( awk -v k="$store_kb" 'BEGIN { printf "%.1f MiB", k/1024 }' )"
    fi
  fi
  free_kb=$( df -Pk "$root" 2>/dev/null | awk 'NR==2 {print $4}' )
  if [ -n "$free_kb" ]; then
    echo "volume free: $( awk -v k="$free_kb" 'BEGIN { printf "%.1f GiB", k/1048576 }' )"
  fi

  if [ -n "$tool" ] && [ -x "$tool" ]; then
    if [ -n "$socket" ] && [ -S "$socket" ]; then
      echo "daemon socket: $socket (present)"
      echo "sccache stats (current process counters; not historical):"
      stats_env=( SCCACHE_SERVER_UDS="$socket" SCCACHE_DIR="$store/artifacts" SCCACHE_CACHE_SIZE="$( ns_cache_size 2>/dev/null || echo 10G )" )
      [ -n "$config" ] && stats_env+=( SCCACHE_CONF="$config" )
      if env "${stats_env[@]}" "$tool" --show-stats 2>/dev/null | sed 's/^/  /'; then
        :
      else
        echo "  unavailable (the socket may be stale; the next compile starts a fresh daemon)"
      fi
    else
      echo "daemon: not running (no private socket at ${socket:-<unavailable>})"
      echo "  The on-disk store is retained; the next local compile starts the daemon lazily."
      echo "  Counters are not shown because a zero here would not be historical evidence."
    fi
  else
    echo "daemon: not running (the pinned tool is not installed; no private socket at ${socket:-<unavailable>})"
  fi
else
  echo "cache home: unavailable (NSESSION_BUILD_CACHE_HOME must be an absolute path)"
fi

if command -v sccache >/dev/null 2>&1; then
  echo "PATH sccache: $(command -v sccache) ($(sccache --version 2>/dev/null | head -1 || echo unknown)) — NOT used by the repository wrapper"
else
  echo "PATH sccache: not installed — the repository wrapper uses the pinned tool only"
fi
