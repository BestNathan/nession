#!/usr/bin/env bash
# Show Nession's local Rust build-cache state without modifying it.
#
# Read-only: this command never starts, restarts or zeroes the private daemon,
# never touches the global sccache daemon, and never resets counters. A missing
# daemon is reported as missing; zero counters are not presented as history.
set -euo pipefail

script_dir=$( cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P )
# shellcheck source=lib/local-build-cache.sh
. "$script_dir/lib/local-build-cache.sh"

root=$(git rev-parse --show-toplevel 2>/dev/null) || {
  echo "build-cache-status: not inside a Git worktree" >&2
  echo "  Fix: run this command from the Nession repository" >&2
  exit 1
}
main=$(git -C "$root" worktree list --porcelain 2>/dev/null | sed -n '1s/^worktree //p') || true

ns_format_kb() {
  local k=${1:-0}
  if [ "$k" -ge 1048576 ]; then
    awk -v k="$k" 'BEGIN { printf "%.2f GiB", k/1048576 }'
  elif [ "$k" -ge 1024 ]; then
    awk -v k="$k" 'BEGIN { printf "%.1f MiB", k/1024 }'
  else
    printf '%s KiB' "$k"
  fi
}

ns_read_cargo_profiles() {
  local cargo_toml="$1"
  awk '
    function clean(s) {
      sub(/#.*$/, "", s)
      gsub(/^[[:space:]]+|[[:space:]]+$/, "", s)
      gsub(/^"|"$/, "", s)
      return s
    }
    /^\[.*\]/ {
      sec = clean($0)
      next
    }
    sec == "[profile.dev]" || sec == "[profile.dev.package.\"*\"]" || sec == "[profile.test]" {
      if ($0 ~ /^[[:space:]]*debug[[:space:]]*=/) {
        val = $0; sub(/^[^=]*=/, "", val); val = clean(val)
        if (sec == "[profile.dev]") dev_debug = val
        else if (sec == "[profile.dev.package.\"*\"]") pkg_debug = val
        else if (sec == "[profile.test]") test_debug = val
      } else if ($0 ~ /^[[:space:]]*incremental[[:space:]]*=/) {
        val = $0; sub(/^[^=]*=/, "", val); val = clean(val)
        if (sec == "[profile.dev]") dev_inc = val
        else if (sec == "[profile.test]") test_inc = val
      }
    }
    END {
      if (dev_debug == "") dev_debug = "default"
      if (dev_inc == "") dev_inc = "default"
      if (pkg_debug == "") pkg_debug = "default"
      if (test_debug == "") test_debug = "default"
      if (test_inc == "") test_inc = "default"
      printf "dev(debug=%s, incremental=%s), dev.package.*(debug=%s), test(debug=%s, incremental=%s)\n",
        dev_debug, dev_inc, pkg_debug, test_debug, test_inc
    }
  ' "$cargo_toml" 2>/dev/null
}

echo "workspace: $root"
echo "private target: $root/target"
if [ -d "$root/target" ]; then
  target_kb=$( du -sk "$root/target" 2>/dev/null | awk '{print $1}' )
  echo "target bytes: $( ns_format_kb "${target_kb:-0}" )"
else
  echo "target bytes: 0 B (not created yet)"
fi
if [ -d "$root/target/debug/incremental" ]; then
  inc_kb=$( du -sk "$root/target/debug/incremental" 2>/dev/null | awk '{print $1}' )
  inc_dirs=$( find "$root/target/debug/incremental" -mindepth 1 -maxdepth 1 -type d 2>/dev/null | wc -l | awk '{print $1}' )
  echo "target incremental bytes: $( ns_format_kb "${inc_kb:-0}" ) ($inc_dirs subdirs)"
else
  echo "target incremental bytes: 0 B (absent)"
fi
echo "main worktree: $main"
if [ -n "${CARGO_INCREMENTAL:-}" ]; then
  echo "CARGO_INCREMENTAL: $CARGO_INCREMENTAL in this shell (overrides Cargo profile/Gate defaults)"
else
  echo "CARGO_INCREMENTAL: unset in this shell (Cargo.toml profiles apply; Gates/hooks/filtered-test/coverage default to 0)"
fi
if [ -f "$root/Cargo.toml" ]; then
  profile_summary=$( ns_read_cargo_profiles "$root/Cargo.toml" || true )
  if [ -n "$profile_summary" ]; then
    echo "cargo profiles: $profile_summary"
  fi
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

  effective_budget=$( ns_cache_size 2>/dev/null || echo '' )
  if [ -n "$store" ] && [ -d "$store" ]; then
    store_kb=$( du -sk "$store" 2>/dev/null | awk '{print $1}' )
    if [ -n "$store_kb" ]; then
      store_fmt=$( ns_format_kb "$store_kb" )
      echo "store bytes: $store_fmt"
      if [ -n "$effective_budget" ]; then
        budget_kb=$( ns_cache_size_to_kb "$effective_budget" 2>/dev/null || echo '' )
        if [ -n "$budget_kb" ] && [ "$budget_kb" -gt 0 ]; then
          util_pct=$( awk -v s="$store_kb" -v b="$budget_kb" 'BEGIN { printf "%.1f", (s * 100.0) / b }' )
          echo "store utilization: ${util_pct}% ($store_fmt / $effective_budget)"
          if awk -v s="$store_kb" -v b="$budget_kb" 'BEGIN { exit !((s * 100.0) >= (b * 90.0)) }'; then
            echo "store utilization warning: >=90% of budget (LRU eviction active; raise NSESSION_BUILD_CACHE_SIZE if volume headroom allows)"
          fi
        fi
      fi
    fi
  fi
  free_kb=$( df -Pk "$root" 2>/dev/null | awk 'NR==2 {print $4}' )
  if [ -n "$free_kb" ]; then
    echo "volume free: $( awk -v k="$free_kb" 'BEGIN { printf "%.1f GiB", k/1048576 }' )"
  fi
  if [ -n "$socket_dir" ] && [ -d "$socket_dir" ]; then
    stale_count=$( find "$socket_dir" -maxdepth 1 -type s -name 'source-*.sock' 2>/dev/null | wc -l | awk '{print $1}' )
    echo "stale sockets: ${stale_count:-0} legacy snapshot sockets (source-*.sock) in $socket_dir"
    if [ "${stale_count:-0}" -gt 0 ]; then
      echo "  note: pre-#5648 leftovers; read-only status never deletes sockets automatically"
    fi
  else
    echo "stale sockets: 0 (socket dir absent)"
  fi

  if [ -n "$tool" ] && [ -x "$tool" ]; then
    if [ -n "$socket" ] && [ -S "$socket" ]; then
      echo "daemon socket: $socket (present)"
      echo "sccache stats (current process counters; not historical):"
      stats_env=( SCCACHE_SERVER_UDS="$socket" SCCACHE_DIR="$store/artifacts" SCCACHE_CACHE_SIZE="${effective_budget:-$NSESSION_BUILD_CACHE_DEFAULT_SIZE}" )
      [ -n "$config" ] && stats_env+=( SCCACHE_CONF="$config" )
      if stats_out=$( env "${stats_env[@]}" "$tool" --show-stats 2>/dev/null ); then
        printf '%s\n' "$stats_out" | sed 's/^/  /'
        printf '%s\n' "$stats_out" | awk '
          {
            line = $0
            sub(/^[[:space:]]+/, "", line)
            sub(/[[:space:]]+$/, "", line)
            if (match(line, /^Compile requests[[:space:]]+[0-9]+$/)) { split(line, a, /[[:space:]]+/); reqs = a[3] + 0 }
            else if (match(line, /^Cache hits[[:space:]]+[0-9]+$/)) { split(line, a, /[[:space:]]+/); hits = a[3] + 0 }
            else if (match(line, /^Cache misses[[:space:]]+[0-9]+$/)) { split(line, a, /[[:space:]]+/); misses = a[3] + 0 }
            else if (match(line, /^Cache errors[[:space:]]+[0-9]+$/)) { split(line, a, /[[:space:]]+/); errs = a[3] + 0 }
            else if (match(line, /^Non-cacheable calls[[:space:]]+[0-9]+$/)) { split(line, a, /[[:space:]]+/); nc_calls = a[3] + 0 }
            else if (match(line, /^Non-cacheable compilations[[:space:]]+[0-9]+$/)) { split(line, a, /[[:space:]]+/); nc_comp = a[3] + 0 }
          }
          END {
            cacheable = hits + misses
            nc = nc_calls + nc_comp
            if (cacheable > 0) {
              printf "cacheable hit rate: %.1f%% (%d/%d)\n", (hits * 100.0) / cacheable, hits, cacheable
            } else {
              printf "cacheable hit rate: n/a (0 cacheable requests)\n"
            }
            if (reqs > 0) {
              printf "non-cacheable share: %.1f%% (%d/%d); cache errors: %d\n", (nc * 100.0) / reqs, nc, reqs, errs
            } else {
              printf "non-cacheable share: n/a (0 compile requests); cache errors: %d\n", errs
            }
          }
        '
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
