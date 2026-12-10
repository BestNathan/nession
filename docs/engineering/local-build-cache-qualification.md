# Local Build Cache Qualification — 2026-12-10

Native qualification record for the local cross-worktree Rust compiler cache
([#5192](https://github.com/BestNathan/nession/issues/5192)). This is measured evidence,
not a second policy owner; behaviour and the selected policy are documented in
[`.claude/skills/nession-development/references/local-build-cache.md`](../../.claude/skills/nession-development/references/local-build-cache.md).

## Environment

| Fact | Value |
|---|---|
| Host | macOS Darwin 27.2.0, arm64, OS user `admin` |
| Rust | `rustc 1.96.0 (ac68faa20 2026-05-25)`, `rust-toolchain.toml` channel `1.96.0` |
| sccache | pinned `0.21.0`, asset `sccache-v0.21.0-aarch64-apple-darwin.tar.gz` |
| Pinned SHA-256 | `64d017986906adbec6cadbae46d3c43ede9ce9a330c5a79fc4f00aaa80abecb1` |
| Store layout | `~/.nession/build-cache/nession/<scope>/v0.21.0` (private, 10 GiB default budget) |
| Scope identity | Git common dir `nession-1187071682` (shared by both real checkouts) |
| Measurement date | 2026-12-10 (Asia/Shanghai) |
| Other load | other Agent worktrees active; builds bounded to `CARGO_BUILD_JOBS=4` |

Real-build commands (A = implementation worktree, B = a detached checkout at the same
source HEAD, both empty private targets):

```bash
# A (cache population)
cd "$A" && env CARGO_BUILD_JOBS=4 CARGO_INCREMENTAL=<mode> \
  CARGO_TARGET_DIR="$exp/target-a" cargo build --workspace --locked

# B (cross-worktree reuse; different path, empty target)
cd "$B" && env CARGO_BUILD_JOBS=4 CARGO_INCREMENTAL=<mode> \
  RUSTC_WRAPPER="$A/scripts/rustc-wrapper.sh" \
  NSESSION_BUILD_CACHE_WORKSPACE_ROOT="$B" \
  CARGO_TARGET_DIR="$exp/target-b" cargo build --workspace --locked
```

Stats are the sccache delta read from the private socket/store
(`SCCACHE_SERVER_UDS`, `SCCACHE_DIR`, `SCCACHE_CONF`). `A` wall time is the first
population; `B` is a fresh checkout with a different absolute path.

## Real workspace results

### Full workspace (`cargo build --workspace --locked`, 19 members)

| Mode | A cold | A cache | B different checkout | B cache delta | Eligible hit rate | Wall reduction |
|---|---|---|---|---|---|---|
| default `SCCACHE_ALLOW_INCREMENTAL=1`, `CARGO_INCREMENTAL=1` | 73.7 s | 314 misses, 99 non-cacheable calls | 52.6 s | **314 hits, 0 misses**, 99 non-cacheable calls | 314/314 = 100% | 28.6% |
| `CARGO_INCREMENTAL=0` full share | 65.6 s | 332 misses | 21.3 s | **332 hits, 0 misses** | 332/332 = 100% | 67.5% |

The default-mode difference is the 19 workspace members compiled incrementally plus
non-cacheable bin/link/proc-macro work: dependencies are shared, but each checkout still
recompiles its incremental workspace crates. `cargo test -p nession-common --no-run` in B
then took 13.2 s and added 2 hits / 67 misses (test-profile dev-dependencies and harness
units were not previously built); the subsequent targeted test execution ran 156 tests
successfully. Test-profile sharing is therefore narrower than `dev` dependency sharing.

### Representative crate (`cargo build -p nession-common --locked`, 66 cacheable units max)

| Mode | A cold | B different checkout | B delta | Interpretation |
|---|---|---|---|---|
| `CARGO_INCREMENTAL=0` | 23.57 s, 66 misses | 6.96 s | **66 hits, 0 misses** | full sharing; 70.5% wall reduction |
| default `SCCACHE_ALLOW_INCREMENTAL=1`, `CARGO_INCREMENTAL=1` | 14 s, 64 misses | 10 s | **64 hits, 0 misses** | 2 incremental workspace units uncached; 28.6% reduction |
| `NSESSION_BUILD_CACHE_INCREMENTAL=cache`, `CARGO_INCREMENTAL=1` | 16 s, 66 misses | 6 s | **66 hits, 0 misses** | experimental incremental output caching; 62.5% reduction |

`sccache --show-stats` for the default mode lists `incremental 2` under
`Non-cacheable reasons`, matching the 66 → 64 eligible-unit difference. A hit restores
outputs; it does not restore private incremental query state.

### Repeated-edit regression (real `nession-common`, default policy)

Five alternating edits, each followed by `cargo build -p nession-common`, with the file
restored from `HEAD` between runs:

| Condition | Samples (s) | Median |
|---|---|---|
| wrapper bypass (`NSESSION_DISABLE_SCCACHE=1`, plain rustc) | 0.404, 0.341, 0.339, 0.359, 0.335 | **0.341 s** |
| cache enabled (default incremental policy) | 0.361, 0.354, 0.367, 0.370, 0.369 | **0.367 s** |

Regression: **+7.6%**, within the proposed ≤10% threshold. This is a small representative
crate; it does not prove every edit path.

## Synthetic cross-checkout probe (`just build-cache-verify`)

Private disposable store/socket/daemon; two checkouts at different paths plus a same-path
control; `CARGO_INCREMENTAL=0` so every cacheable unit is eligible.

| Probe | Result |
|---|---|
| A cold | 0 hits, 3 misses; cli prints `124751 <A>/pathlib g0` |
| B different path, empty target | **+2 hits, +1 miss** (path-sensitive unit); cli prints value + **B's** path |
| Same-path control A | +3 hits, 0 misses |
| Producer checkout A deleted, B rebuilt | +3 hits, 0 misses; correct binary |
| `cargo clean -p app` in B | +1 hit, 0 misses; correct binary |
| Changed source input | +1 hit, +2 misses; cli prints the new value |
| Changed build-script generated input | +2 hits, +1 miss; cli prints `g1` |
| Changed `RUSTFLAGS` | +0 hits, +3 misses; correct binary |
| Private daemon restarted, B rebuilt | +3 hits, 0 misses; correct binary |
| Wrapper bypassed, empty target rebuilt | correct binary; cache counters unchanged |
| Four concurrent checkouts, one store | **+8 hits, +4 misses**; all four binaries correct |

The probe's path-sensitive crate bakes `env!("CARGO_MANIFEST_DIR")` into a constant and
includes a build-script `OUT_DIR` file. Without
`SCCACHE_BASEDIRS_VERBATIM_ENV_DEPS=CARGO_MANIFEST_DIR,CARGO_MANIFEST_PATH`, checkout B
would hit A's object and print A's path; the probe asserts it does not.

## Linux smoke

Ubuntu 24.04 / `rust:1.96.0-bookworm` container (arm64), real `rustc` 1.96.0, pinned Linux
`aarch64-unknown-linux-musl` sccache installed by `build-cache-setup.sh` (SHA-verified):

- `build-cache-setup.sh --check`: pinned version and provenance present.
- Synthetic A (3 misses) → B (different path, empty target): **2 hits, 1 path-sensitive
  miss**; A 1.22 s → B 0.12 s; B's cli prints `/work/b/pathlib`.
- Hermetic wrapper, setup, status and verifier selftests also pass on Ubuntu 24.04. The
  verifier selftest used a PATH `git rev-parse --show-toplevel` stub because the
  read-only container mount cannot expose the host linked-worktree gitdir; no compile
  assertion was simulated.

## Proposed thresholds (SC-04)

| Target | Result | Status |
|---|---|---|
| ≥90% eligible dependency hit rate on repeated identical cross-worktree builds | 100% (314/314 full workspace; 64/64 default crate; 66/66 full-share crate) | met |
| ≥50% new-worktree wall-time reduction vs cold baseline | full-share workspace 67.5%; full-share crate 70.5%; **default policy 28.6%** | not met by the conservative default on these builds |
| ≤10% repeated-edit regression vs current incremental baseline | +7.6% median | met on the representative crate |

The default policy deliberately preserves incremental workspace compilation; that is why
19 workspace members and non-cacheable link/bin work remain per-checkout. The full-share
mode exceeds the wall-time target on the representative crate, but it either disables
incremental or relies on the pinned tool's experimental incremental-output caching, whose
hit restores outputs but not incremental query state. **No default cutover and no seed
retirement follow from this record**; both require an explicit owner decision. The seed
base remains available.

## Limits and non-claims

- One host/user, one run per row; timings are wall-clock under other Agent load, not a
  statistically controlled benchmark. No median/spread for the full workspace (single
  run).
- Not evidence for CI cache policy: CI still bypasses the wrapper and keeps `rust-cache`.
- Not evidence that every rustc call is cacheable: bin/proc-macro crate types, linker
  steps, metadata-only calls, incremental units and untracked proc-macro/build-script
  inputs remain non-cacheable or per-checkout.
- Path-sensitive fixtures cover `CARGO_MANIFEST_DIR`, a build-script `OUT_DIR` file and
  `RUSTFLAGS`. `include_bytes!`/`include!` from other absolute paths, version generation
  and debug-path remapping are covered only insofar as they appear as tracked source
  inputs; no blanket guarantee.
- The cache is local disk only. Inherited remote backends are sanitized; no network cache
  is used.
- The Linux smoke exercises the wrapper/setup/key semantics with a synthetic workspace,
  not a full Nession workspace build.
