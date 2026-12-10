#!/usr/bin/env bash
# Measure and report local multi-worktree Cargo/sccache behaviour (#5192).
#
# This is a DIAGNOSTIC, not a CI gate. It verifies the repository invariant that
# every worktree keeps a private target, then measures whether the pinned
# sccache really reuses cacheable compilations across different checkout paths,
# and that reuse stays correct when a compilation bakes a checkout-absolute
# value (env!("CARGO_MANIFEST_DIR")) into its output. It also probes changed
# inputs, producer removal, daemon restart and concurrent builds.
# All measurement uses a private disposable store, socket and daemon: it never
# starts, resets or stops the developer's real private daemon or the global
# sccache server.
#
# --isolation-only skips the compile probe (which compiles). Used by the
# selftest so it stays fast and hermetic.
#
# NSESSION_VERIFY_WORKTREE_LIST names a file of worktree roots, one per line, to
# check instead of asking git. That is the test seam for the isolation check.
set -uo pipefail

isolation_only=0
if [ "${1:-}" = "--isolation-only" ]; then
  isolation_only=1
fi

script_dir=$( cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P )
# shellcheck source=lib/local-build-cache.sh
. "$script_dir/lib/local-build-cache.sh"

repo_root=$(git rev-parse --show-toplevel 2>/dev/null) || {
  echo "build-cache-verify: not inside a Git worktree" >&2
  echo "  Fix: run this from the Nession repository" >&2
  exit 1
}
cd "$repo_root" || exit 1

work=$(mktemp -d "${TMPDIR:-/tmp}/nession-cache-verify.XXXXXX")
socket_dir="/tmp/nession-cache-verify-$UID-$$"
private_cache="$work/cache"
private_socket=''
private_daemon_started=0
violations=0
probe_failed=0
cleanup() {
  if [ "$private_daemon_started" -eq 1 ] && [ -n "$private_socket" ] && [ -n "${tool:-}" ] && [ -x "${tool:-}" ]; then
    env SCCACHE_SERVER_UDS="$private_socket" SCCACHE_DIR="${store:-}/artifacts" \
      "$tool" --stop-server >/dev/null 2>&1 || true
  fi
  rm -rf "$work" "$socket_dir"
}
trap cleanup EXIT INT TERM

note() { printf '  %s\n' "$*"; }
ok()   { printf '  ✓ %s\n' "$*"; }
bad()  { printf '  ✗ %s\n' "$*"; violations=$((violations + 1)); }
skip() { printf '  – %s\n' "$*"; }
fail_probe() { printf '  ✗ %s\n' "$*"; probe_failed=$((probe_failed + 1)); }

echo "Local build-cache verification (#5192)"
echo "workspace: $repo_root"
echo

# ---------------------------------------------------------------- toolchain
echo "toolchain"
if command -v rustc >/dev/null 2>&1; then
  note "$(rustc --version)"
else
  skip "rustc not on PATH"
fi
if [ -f "$repo_root/rust-toolchain.toml" ]; then
  note "rust-toolchain.toml: $(sed -n 's/^channel *= *"\(.*\)"/\1/p' "$repo_root/rust-toolchain.toml")"
else
  skip "no rust-toolchain.toml"
fi
echo

# ------------------------------------------------------------------ wrapper
echo "rustc wrapper"
wrapper_cfg=$(sed -n 's/^rustc-wrapper *= *"\(.*\)"/\1/p' "$repo_root/.cargo/config.toml" 2>/dev/null)
if [ -n "$wrapper_cfg" ]; then
  resolved="$repo_root/$wrapper_cfg"
  if [ -x "$resolved" ]; then
    ok ".cargo/config.toml selects $wrapper_cfg (executable)"
  else
    bad ".cargo/config.toml selects $wrapper_cfg but it is missing or not executable"
  fi
else
  skip "no build.rustc-wrapper configured"
fi

if [ -n "${RUSTC_WRAPPER:-}" ]; then
  note "RUSTC_WRAPPER is set in this shell: $RUSTC_WRAPPER"
  note "  it OVERRIDES the repository config for builds started here"
else
  ok "no RUSTC_WRAPPER in the environment (repository config decides)"
fi
if [ "${CI:-}" = "true" ] || [ "${GITHUB_ACTIONS:-}" = "true" ]; then
  note "CI is set — the wrapper deliberately execs rustc directly here, so this"
  note "  run measures the CI path, not the local one"
fi
echo

# ---------------------------------------------------------------- pinned tool
echo "pinned sccache"
real_base=$( ns_cache_base 2>/dev/null || true )
tool=$( ns_cache_tool "$real_base" 2>/dev/null || true )
have_tool=0
if [ -n "$tool" ] && [ -x "$tool" ]; then
  have_tool=1
  ok "$tool ($("$tool" --version 2>/dev/null | head -1 || echo unknown))"
  provenance="$(dirname "$tool")/$NSESSION_BUILD_CACHE_PROVENANCE_NAME"
  if [ -f "$provenance" ]; then
    ok "provenance: $provenance"
    sed -n 's/^sha256=/  sha256: /p;s/^installed_at=/  installed: /p' "$provenance"
  else
    bad "pinned tool has no provenance file ($provenance)"
  fi
else
  skip "pinned sccache $NSESSION_BUILD_CACHE_VERSION is not installed"
  note "  Fix: just build-cache-setup (builds keep working with plain rustc)"
fi
if command -v sccache >/dev/null 2>&1; then
  note "PATH sccache: $(command -v sccache) ($(sccache --version 2>/dev/null | head -1 || echo unknown)) — not used"
fi
echo

# --------------------------------------------------------- target isolation
echo "target isolation"
list_worktrees() {
  if [ -n "${NSESSION_VERIFY_WORKTREE_LIST:-}" ]; then
    cat "$NSESSION_VERIFY_WORKTREE_LIST"
  else
    git worktree list --porcelain | sed -n 's/^worktree //p'
  fi
}

seen_paths=()
seen_owners=()
while IFS= read -r wt; do
  [ -n "$wt" ] || continue
  tgt="$wt/target"
  [ -e "$tgt" ] || { skip "$(basename "$wt"): no target yet"; continue; }

  if [ -L "$tgt" ]; then
    bad "$(basename "$wt"): target is a SYMLINK — its Cargo lock and mutable state are shared"
    continue
  fi

  real=$(cd "$tgt" && pwd -P)
  dup=""
  for i in "${!seen_paths[@]}"; do
    if [ "${seen_paths[$i]}" = "$real" ]; then dup="${seen_owners[$i]}"; break; fi
  done
  if [ -n "$dup" ]; then
    bad "$(basename "$wt"): target resolves to the same path as $dup ($real)"
  else
    seen_paths+=("$real")
    seen_owners+=("$(basename "$wt")")
    ok "$(basename "$wt"): private target ($(du -sh "$tgt" 2>/dev/null | cut -f1))"
  fi
done < <(list_worktrees)

if [ -n "${CARGO_TARGET_DIR:-}" ]; then
  bad "CARGO_TARGET_DIR is set in this shell ($CARGO_TARGET_DIR) — every worktree built from it would share one target"
else
  ok "no CARGO_TARGET_DIR in the environment"
fi
echo

# ------------------------------------------------- cross-checkout behaviour
echo "cross-checkout cache behaviour"
if [ "$isolation_only" -eq 1 ]; then
  skip "skipped (--isolation-only)"
elif [ "$have_tool" -ne 1 ]; then
  skip "pinned sccache missing — nothing to measure"
elif [ ! -x "$repo_root/scripts/rustc-wrapper.sh" ]; then
  skip "repository wrapper not executable — cannot reproduce the configured path"
elif [ "${CI:-}" = "true" ] || [ "${GITHUB_ACTIONS:-}" = "true" ]; then
  skip "CI disables the wrapper — run this locally to measure the local path"
else
  W="$repo_root/scripts/rustc-wrapper.sh"
  mkdir -p "$socket_dir" || { skip "cannot create private socket dir $socket_dir"; socket_dir=''; }
  chmod 700 "$socket_dir" 2>/dev/null || true

  # Two byte-identical workspaces at different canonical paths. Each has a tiny
  # shared library, a dependent library, a crate that bakes its absolute
  # CARGO_MANIFEST_DIR into a constant, and a binary. The shared/app units are
  # real workspace libraries (not the non-cacheable linker step); pathlib is the
  # path-sensitive correctness probe.
  mk() {
    local dir=$1
    mkdir -p "$dir/shared/src" "$dir/app/src" "$dir/pathlib/src" "$dir/cli/src"
    cat > "$dir/Cargo.toml" <<'EOF'
[workspace]
members = ["shared", "app", "pathlib", "cli"]
resolver = "2"
EOF
    cat > "$dir/shared/Cargo.toml" <<'EOF'
[package]
name = "shared"
version = "0.1.0"
edition = "2021"
EOF
    cat > "$dir/shared/src/lib.rs" <<'EOF'
pub fn value() -> u32 {
    let mut n = 0u32;
    for i in 0..500u32 { n = n.wrapping_add(i); }
    n
}
EOF
    cat > "$dir/app/Cargo.toml" <<'EOF'
[package]
name = "app"
version = "0.1.0"
edition = "2021"
[dependencies]
shared = { path = "../shared" }
EOF
    cat > "$dir/app/src/lib.rs" <<'EOF'
pub fn value() -> u32 { shared::value().wrapping_add(1) }
EOF
    cat > "$dir/pathlib/Cargo.toml" <<'EOF'
[package]
name = "pathlib"
version = "0.1.0"
edition = "2021"
EOF
    cat > "$dir/pathlib/build.rs" <<'EOF'
fn main() {
    println!("cargo:rerun-if-env-changed=NSESSION_PROBE_GENERATED");
    let value = std::env::var("NSESSION_PROBE_GENERATED").unwrap_or_else(|_| "g0".to_string());
    let out = std::env::var("OUT_DIR").expect("OUT_DIR");
    std::fs::write(
        std::path::Path::new(&out).join("generated.rs"),
        format!("pub const GENERATED: &str = {:?};\n", value),
    )
    .expect("write generated.rs");
}
EOF
    cat > "$dir/pathlib/src/lib.rs" <<'EOF'
/// Baked in at compile time. A stale cross-checkout cache hit would embed the
/// producer checkout's path here, so the built binary is the correctness probe.
pub const MANIFEST: &str = env!("CARGO_MANIFEST_DIR");
/// Produced by build.rs into OUT_DIR; a stale hit would keep the old value.
include!(concat!(env!("OUT_DIR"), "/generated.rs"));
pub fn manifest() -> &'static str { MANIFEST }
pub fn generated() -> &'static str { GENERATED }
EOF
    cat > "$dir/cli/Cargo.toml" <<'EOF'
[package]
name = "cli"
version = "0.1.0"
edition = "2021"
[dependencies]
app = { path = "../app" }
pathlib = { path = "../pathlib" }
EOF
    cat > "$dir/cli/src/main.rs" <<'EOF'
fn main() { println!("{} {} {}", app::value(), pathlib::manifest(), pathlib::generated()); }
EOF
    cp "$repo_root/rust-toolchain.toml" "$dir/rust-toolchain.toml" 2>/dev/null || true
  }
  probe_root="$work/probe"
  mk "$probe_root/alpha"
  mk "$probe_root/beta"
  probe_root=$( cd "$probe_root" && pwd -P )

  # Simulate linked worktrees: each checkout has a .git file whose gitdir points
  # under one shared common directory. The cache scope must come from that
  # common directory, not from alpha/beta or a branch name.
  common_git="$probe_root/common.git"
  mkdir -p "$common_git/worktrees/alpha" "$common_git/worktrees/beta"
  printf 'gitdir: %s\n' "$common_git/worktrees/alpha" > "$probe_root/alpha/.git"
  printf 'gitdir: %s\n' "$common_git/worktrees/beta" > "$probe_root/beta/.git"

  probe_common=$( ns_cache_common_dir "$probe_root/alpha" )
  scope=$( ns_cache_scope "$probe_root/alpha" "$probe_common" )
  store=$( ns_cache_store "$private_cache" "$scope" )
  private_socket="$socket_dir/$scope.sock"
  config=$( ns_cache_config "$store" )

  stats() {
    env SCCACHE_SERVER_UDS="$private_socket" SCCACHE_DIR="$store/artifacts" \
      SCCACHE_CONF="$config" SCCACHE_CACHE_SIZE=10G \
      "$tool" --show-stats 2>/dev/null | awk '
        $1=="Cache" && $2=="hits"   && NF==3 { h=$3 }
        $1=="Cache" && $2=="misses" && NF==3 { m=$3 }
        $1=="Cache" && $2=="hits"   && NF==4 && $3=="rate" { }
        END { print h+0, m+0 }'
  }
  total() { stats | awk '{print $1+$2}'; }

  probe() { # $1 = project dir, $2 = log file; remaining args are extra env assignments
    local dir=$1 log=$2
    shift 2
    ( cd "$dir" && env \
        NSESSION_BUILD_CACHE_HOME="$private_cache" \
        NSESSION_BUILD_CACHE_TOOL="$tool" \
        NSESSION_BUILD_CACHE_SOCKET_DIR="$socket_dir" \
        NSESSION_BUILD_CACHE_WORKSPACE_ROOT="$dir" \
        CARGO_INCREMENTAL=0 \
        RUSTC_WRAPPER="$W" \
        "$@" \
        cargo build --workspace --offline --message-format=json ) >"$log" 2>&1
  }

  settle() { # $1 = previous total
    local i
    for i in $(seq 1 40); do
      [ "$(total)" -gt "$1" ] && return 0
      sleep 0.25
    done
    return 1
  }

  fresh_counts() {
    local log=$1 fresh compiled
    fresh=$(grep -c '"fresh":true' "$log" 2>/dev/null || true)
    compiled=$(grep -c '"fresh":false' "$log" 2>/dev/null || true)
    printf '%s/%s' "${fresh:-0}" "${compiled:-0}"
  }

  # Run the built binary and require the computed value, the manifest path baked
  # in by pathlib's compilation, and the generated input produced by its build
  # script. The path half is what a stale cross-checkout cache hit would break.
  run_cli() { # $1 checkout dir, $2 expected value, $3 expected generated input (default g0)
    local dir=$1 expected=$2 generated=${3:-g0} label out
    label=$(basename "$dir")
    out=$("$dir/target/debug/cli" 2>/dev/null) || { fail_probe "$label: built cli failed to run"; return 0; }
    if [ "$out" = "$expected $dir/pathlib $generated" ]; then
      ok "$label: cli prints $out (value + own manifest dir + generated input)"
    else
      fail_probe "$label: expected '$expected $dir/pathlib $generated', got '$out'"
    fi
  }

  read -r h0 m0 <<<"$(stats)"
  probe "$probe_root/alpha" "$work/alpha.log"
  alpha_rc=$?
  if [ "$alpha_rc" -ne 0 ]; then
    skip "first probe build failed (exit $alpha_rc); see $work/alpha.log"
    tail -20 "$work/alpha.log" 2>/dev/null | sed 's/^/    /'
  else
    private_daemon_started=1
    settle "$((h0 + m0))" || skip "counters did not move after the first build"
    read -r h1 m1 <<<"$(stats)"
    note "checkout A (cold, incremental off): hits +$((h1 - h0))  misses +$((m1 - m0))  Cargo fresh/compiled $(fresh_counts "$work/alpha.log")"
    run_cli "$probe_root/alpha" 124751

    probe "$probe_root/beta" "$work/beta.log"
    beta_rc=$?
    if [ "$beta_rc" -ne 0 ]; then
      skip "second checkout build failed (exit $beta_rc); see $work/beta.log"
      tail -20 "$work/beta.log" 2>/dev/null | sed 's/^/    /'
    else
      settle "$((h1 + m1))" || skip "counters did not move after the second build"
      read -r h2 m2 <<<"$(stats)"
      note "checkout B (different path, empty target): hits +$((h2 - h1))  misses +$((m2 - m1))  Cargo fresh/compiled $(fresh_counts "$work/beta.log")"
      run_cli "$probe_root/beta" 124751

      # Same-path control: remove A's target and rebuild at A. The cache should
      # serve it; otherwise a B miss says nothing about cross-checkout reuse.
      rm -rf "$probe_root/alpha/target"
      probe "$probe_root/alpha" "$work/control.log"
      control_rc=$?
      if [ "$control_rc" -ne 0 ]; then
        skip "same-path control build failed (exit $control_rc)"
      else
        settle "$((h2 + m2))" || skip "counters did not move after the control build"
        read -r h3 m3 <<<"$(stats)"
        note "control A (same path, empty target): hits +$((h3 - h2))  misses +$((m3 - m2))"
        run_cli "$probe_root/alpha" 124751

        control_hits=$((h3 - h2))
        cross_hits=$((h2 - h1))
        if [ "$control_hits" -gt 0 ]; then
          ok "the cache serves a rebuild at the SAME path"
          if [ "$cross_hits" -gt 0 ]; then
            ok "a different-path empty-target checkout reused cacheable workspace libraries"
          else
            fail_probe "a different-path checkout did NOT reuse a cacheable workspace library"
            note "  same-path control hit, so this is a real cross-checkout regression"
          fi
        else
          skip "the same-path control did not hit; the cross-checkout measurement is inconclusive"
        fi

        # Path-sensitive correctness: the pathlib unit MUST miss in B (its
        # env-dep value differs) and the binary must print B's path. If B had
        # reused A's pathlib object, the check above would have printed A's path.
        if [ $((m2 - m1)) -gt 0 ]; then
          ok "the path-sensitive CARGO_MANIFEST_DIR unit recompiled across checkouts (no stale hit)"
        else
          fail_probe "checkout B reported no miss; a path-sensitive env-dep was probably reused"
        fi

        # Producer removal: delete checkout A, then rebuild B from an empty
        # target. Cached entries must not depend on the producer still existing.
        rm -rf "$probe_root/alpha"
        rm -rf "$probe_root/beta/target"
        read -r h4 m4 <<<"$(stats)"
        probe "$probe_root/beta" "$work/removal.log"
        removal_rc=$?
        if [ "$removal_rc" -ne 0 ]; then
          fail_probe "rebuild after producer removal failed (exit $removal_rc)"
          tail -20 "$work/removal.log" 2>/dev/null | sed 's/^/    /'
        else
          settle "$((h4 + m4))" || skip "counters did not move after producer removal"
          read -r h5 m5 <<<"$(stats)"
          note "checkout B after removing checkout A: hits +$((h5 - h4))  misses +$((m5 - m4))"
          run_cli "$probe_root/beta" 124751
          if [ $((h5 - h4)) -gt 0 ]; then
            ok "cached entries survive removal of the producer checkout"
          else
            fail_probe "removing the producer checkout destroyed the reusable cache entries"
          fi

          # cargo clean in the consumer: removing one package's artifacts in B
          # must be restored from the cache, with the same binary behaviour.
          ( cd "$probe_root/beta" && cargo clean -p app >/dev/null 2>&1 ) || true
          read -r hc mc <<<"$(stats)"
          probe "$probe_root/beta" "$work/clean.log"
          clean_rc=$?
          if [ "$clean_rc" -ne 0 ]; then
            fail_probe "rebuild after cargo clean -p failed (exit $clean_rc)"
          else
            settle "$((hc + mc))" || skip "counters did not move after cargo clean"
            read -r hc2 mc2 <<<"$(stats)"
            note "checkout B after cargo clean -p app: hits +$((hc2 - hc))  misses +$((mc2 - mc))"
            run_cli "$probe_root/beta" 124751
            if [ $((hc2 - hc)) -gt 0 ]; then
              ok "a cross-worktree cargo clean was restored from the cache"
            else
              fail_probe "cargo clean -p forced a full recompilation instead of a cache hit"
            fi
          fi

          # Changed input: a source edit must never be served from the cache.
          cat > "$probe_root/beta/shared/src/lib.rs" <<'EOF'
pub fn value() -> u32 { 4711 }
EOF
          rm -rf "$probe_root/beta/target"
          read -r h6 m6 <<<"$(stats)"
          probe "$probe_root/beta" "$work/changed.log"
          changed_rc=$?
          if [ "$changed_rc" -ne 0 ]; then
            fail_probe "rebuild after a source change failed (exit $changed_rc)"
          else
            settle "$((h6 + m6))" || skip "counters did not move after the source change"
            read -r h7 m7 <<<"$(stats)"
            note "checkout B after a source change: hits +$((h7 - h6))  misses +$((m7 - m6))"
            run_cli "$probe_root/beta" 4712
            if [ $((m7 - m6)) -gt 0 ]; then
              ok "a changed source input caused recompilation (no stale hit)"
            else
              fail_probe "a changed source input reported no miss"
            fi

            # Generated input: build.rs rewrites OUT_DIR/generated.rs only when
            # its declared env input changes. The cached crate must not keep the
            # old generated value.
            rm -rf "$probe_root/beta/target"
            read -r hg mg <<<"$(stats)"
            probe "$probe_root/beta" "$work/generated.log" NSESSION_PROBE_GENERATED=g1
            generated_rc=$?
            if [ "$generated_rc" -ne 0 ]; then
              fail_probe "rebuild after a generated-input change failed (exit $generated_rc)"
            else
              settle "$((hg + mg))" || skip "counters did not move after the generated-input change"
              read -r hg2 mg2 <<<"$(stats)"
              note "checkout B after a generated-input change: hits +$((hg2 - hg))  misses +$((mg2 - mg))"
              run_cli "$probe_root/beta" 4712 g1
              if [ $((mg2 - mg)) -gt 0 ]; then
                ok "a changed build-script generated input caused recompilation"
              else
                fail_probe "a changed generated input reported no miss (stale OUT_DIR output reused)"
              fi
            fi

            # Daemon restart: the store is on disk. Stop only this probe's
            # private daemon and rebuild from an empty target; entries must hit.
            env SCCACHE_SERVER_UDS="$private_socket" SCCACHE_DIR="$store/artifacts" \
              SCCACHE_CONF="$config" "$tool" --stop-server >/dev/null 2>&1 || true
            rm -rf "$probe_root/beta/target"
            read -r h8 m8 <<<"$(stats)"
            probe "$probe_root/beta" "$work/restart.log" NSESSION_PROBE_GENERATED=g1
            restart_rc=$?
            if [ "$restart_rc" -ne 0 ]; then
              fail_probe "rebuild after daemon restart failed (exit $restart_rc)"
            else
              settle "$((h8 + m8))" || skip "counters did not move after the daemon restart"
              read -r h9 m9 <<<"$(stats)"
              note "checkout B after private daemon restart: hits +$((h9 - h8))  misses +$((m9 - m8))"
              run_cli "$probe_root/beta" 4712 g1
              if [ $((h9 - h8)) -gt 0 ]; then
                ok "the disk store served cache hits after a daemon restart"
              else
                fail_probe "cache entries were lost when the private daemon restarted"
              fi

              # Flags change: rustc flags are part of the key; unchanged sources
              # built with different RUSTFLAGS must recompile, not reuse output.
              rm -rf "$probe_root/beta/target"
              read -r hf mf <<<"$(stats)"
              probe "$probe_root/beta" "$work/flags.log" \
                RUSTFLAGS=--cfg=nsession_probe NSESSION_PROBE_GENERATED=g1
              flags_rc=$?
              if [ "$flags_rc" -ne 0 ]; then
                fail_probe "rebuild with changed RUSTFLAGS failed (exit $flags_rc)"
              else
                settle "$((hf + mf))" || skip "counters did not move after the flags change"
                read -r hf2 mf2 <<<"$(stats)"
                note "checkout B after a RUSTFLAGS change: hits +$((hf2 - hf))  misses +$((mf2 - mf))"
                run_cli "$probe_root/beta" 4712 g1
                if [ $((mf2 - mf)) -gt 0 ]; then
                  ok "changed rustc flags caused recompilation (no stale hit)"
                else
                  fail_probe "a changed RUSTFLAGS reported no miss"
                fi
              fi

              # Cached vs uncached equality: bypass the wrapper and rebuild from
              # scratch. The binary must behave identically, and the bypass must
              # not touch the private cache counters.
              rm -rf "$probe_root/beta/target"
              read -r hu mu <<<"$(stats)"
              probe "$probe_root/beta" "$work/uncached.log" \
                NSESSION_DISABLE_SCCACHE=1 NSESSION_PROBE_GENERATED=g1
              uncached_rc=$?
              if [ "$uncached_rc" -ne 0 ]; then
                fail_probe "uncached wrapper-bypass build failed (exit $uncached_rc)"
              else
                run_cli "$probe_root/beta" 4712 g1
                read -r hu2 mu2 <<<"$(stats)"
                if [ "$hu2" -eq "$hu" ] && [ "$mu2" -eq "$mu" ]; then
                  ok "the cached and uncached builds agree; the bypass did not touch the cache"
                else
                  fail_probe "the wrapper bypass changed the private cache counters"
                fi
              fi

              # Concurrency: four fresh checkouts join the same store and
              # daemon at the same time. All must succeed and stay correct.
              join_dirs=(gamma delta epsilon zeta)
              join_pids=()
              read -r h10 m10 <<<"$(stats)"
              for join_dir in "${join_dirs[@]}"; do
                mk "$probe_root/$join_dir"
                mkdir -p "$common_git/worktrees/$join_dir"
                printf 'gitdir: %s\n' "$common_git/worktrees/$join_dir" > "$probe_root/$join_dir/.git"
                ( cd "$probe_root/$join_dir" && env \
                    NSESSION_BUILD_CACHE_HOME="$private_cache" \
                    NSESSION_BUILD_CACHE_TOOL="$tool" \
                    NSESSION_BUILD_CACHE_SOCKET_DIR="$socket_dir" \
                    NSESSION_BUILD_CACHE_WORKSPACE_ROOT="$probe_root/$join_dir" \
                    CARGO_INCREMENTAL=0 RUSTC_WRAPPER="$W" \
                    cargo build --workspace --offline ) >"$work/$join_dir.log" 2>&1 &
                join_pids+=("$!")
              done
              join_ok=1
              for join_pid in "${join_pids[@]}"; do
                wait "$join_pid" || join_ok=0
              done
              settle "$((h10 + m10))" || skip "counters did not move after concurrent builds"
              read -r h11 m11 <<<"$(stats)"
              note "four concurrent checkouts against one store: hits +$((h11 - h10))  misses +$((m11 - m10))"
              if [ "$join_ok" -eq 1 ]; then
                ok "four concurrent checkouts all built against the shared private store"
                for join_dir in "${join_dirs[@]}"; do
                  run_cli "$probe_root/$join_dir" 124751
                done
              else
                fail_probe "concurrent builds failed; see $work/{gamma,delta,epsilon,zeta}.log"
                tail -10 "$work"/gamma.log "$work"/delta.log "$work"/epsilon.log "$work"/zeta.log 2>/dev/null | sed 's/^/    /'
              fi
            fi
          fi
        fi
      fi
    fi
  fi

  # Bounded storage/headroom report for the private probe only.
  if [ -d "$private_cache" ]; then
    note "private probe store: $(du -sh "$private_cache" 2>/dev/null | cut -f1)"
  fi
  if [ -d "$probe_root/alpha/target" ]; then
    note "private target A: $(du -sh "$probe_root/alpha/target" 2>/dev/null | cut -f1)"
  fi
  note "volume free: $(df -Pk "$repo_root" 2>/dev/null | awk 'NR==2 {printf "%.1f GiB", $4/1048576}')"
  note "private daemon/socket/store are removed by this diagnostic; the developer cache is untouched"
fi
echo

if [ "$violations" -gt 0 ]; then
  echo "build-cache-verify: $violations structural violation(s)" >&2
  echo "  Every worktree must keep its own target; shared or aliased targets are a structural violation" >&2
  exit 1
fi
if [ "$probe_failed" -gt 0 ]; then
  echo "build-cache-verify: cross-checkout cache expectation failed" >&2
  echo "  Run: just build-cache-status; reinstall with: just build-cache-setup" >&2
  exit 1
fi
echo "build-cache-verify: no structural violations ✓"
