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
hit restores outputs but not incremental query state. **No default cutover follows from
this record alone**; it still requires an explicit owner decision. The matched #5193
retirement qualification below records the seed-vs-sccache tradeoff. The owner explicitly
accepted the seed retirement on 2026-12-10 (Issue comment 7584358587); that is a
measured-tradeoff decision, not a numeric gate pass. Default Cargo incremental remains
unchanged.

## #5193 retirement qualification (2026-12-10)

Matched comparison at source `940497dca5217169455c67f2b9566d743986266a` on the same
macOS host, with a private disposable sccache store/socket, a private warm seed source
and a private target per destination. "New worktree" = `git worktree add --detach` +
optional seed step + `cargo build --workspace --locked`. Five samples for the gate rows;
medians reported.

| Mode | Build median | New-worktree median | Cache per run |
|---|---|---|---|
| Warm seed-only | 41.971 s | 46.521 s | — |
| sccache-only, default incremental | 51.111 s | 51.986 s | 314 hits / 0 misses / 99 non-cacheable |
| sccache-only, `CARGO_INCREMENTAL=0` | 23.808 s | 24.585 s | 332 / 0 / 81 |
| seed + sccache, default | 41.057 s | 45.300 s | 0 / 0 / 32 |
| seed + sccache, `CARGO_INCREMENTAL=0` | 9.201 s | 13.414 s | first 1/17/14, then 18/0/14 |

Gate: sccache-only median new-worktree ≤ 1.10 × warm seed-only.

- Default: `51.986 / 46.521 = 1.1175` — 11.7% slower; **absolute median delta 5.465 s**.
  Build-only: `51.111 / 41.971 = 1.2178` — 9.140 s. **Gate unmet.**
- Seed clone physical allocation: median 7,480 KiB for 4,348,644 KiB logical; seed step
  median 3.799 s.
- `CARGO_INCREMENTAL=0` meets the number (0.5285) but is not the default and regressed
  steady-state repeated edits to 0.561 s vs 0.378 s (+48–55%). The combined default
  gives no material gain (0.9738, 0 hits). The experimental
  `NSESSION_BUILD_CACHE_INCREMENTAL=cache` policy was not adopted or re-measured for the
  retirement because it changes #5192's cache policy and remains experimental.
- Correctness: `build-cache-verify` all probes ✓; producer deletion and daemon restart
  314 hits / 0 misses; CI bypass 0 cache requests; canonical test runtime 156 passed /
  0 failed in both modes.
- Disk: seed clone median 7.3 MiB physical; worktree targets ~4.17 GiB (seed), ~4.02 GiB
  (sccache default), ~2.47 GiB (full share); private sccache store ~700 MiB.

**Decision status: owner accepted the measured tradeoff on 2026-12-10 (Issue comment
7584358587); SC-01 remains Pending until the merged-main Agent acceptance records the
retirement.** The gate itself is numerically **unmet**: sccache-only default is 1.1175x
warm seed-only (+5.465 s median; build-only 1.2178x). The owner accepted that tradeoff for
maintenance/simplicity. Default Cargo incremental remains unchanged. No machine cleanup is
part of the source change; `_seed-base`, targets, backups and dirty worktrees are
preserved. The protected Quality catalog retains the `worktree-target-seed` Gate ID as a
retirement guard; it no longer invokes a seed script and fails if a retired seed
entrypoint or hook seed block returns.

**Limits:** single host under ambient load; 5 samples for gate rows, 3 for other rows;
macOS APFS only; repeated edits covered `nession-common`; CoW physical allocation is a
`df`-delta approximation.

## #5704 per-worktree target disk bounds qualification (2026-12-25)

Controlled native measurement for Requirement
[#5704](https://github.com/BestNathan/nession/issues/5704) at implementation commit
`d0bc86395141a3ae84b7f495f54aa58b74bc6790` (PR #5705).

### Environment

| Fact | Value |
|---|---|
| Host | macOS Darwin 27.2, arm64, OS user `admin` |
| Rust | `rustc 1.96.0 (ac68faa20 2026-05-25)`, `cargo 1.96.0 (30a34c682 2026-05-25)` |
| sccache | pinned `0.21.0`, `sha256=64d017986906adbec6cadbae46d3c43ede9ce9a330c5a79fc4f00aaa80abecb1` |
| Scope identity | Git common dir `nession-1187071682` (private store budget `10G`) |
| Measurement timestamp | `2026-12-25T09:35:12Z` |
| Measured commit | `d0bc86395141a3ae84b7f495f54aa58b74bc6790` (linked worktree `.claude/worktrees/feat-5704-worktree-target-size`) |

### Exact reproducible commands

```bash
# Fresh linked worktree gate measurement
rm -rf target && ./gates/run rust-clippy rust-test-unit

# Read-only status and disk breakdown
bash scripts/build-cache-status.sh
du -sk target && du -sh target target/debug/*

# Synthetic cross-checkout & stale-path probe (private disposable store)
bash ./scripts/build-cache-verify.sh

# Real cross-worktree Nession library hit probe (second detached linked worktree, empty target)
CARGO_INCREMENTAL=0 cargo build -p nession-common --lib

# Profile / DWARF verification
env -u CARGO_INCREMENTAL cargo test -p nession-common --no-run
dwarfdump --debug-line <extracted-obj>
```

### Before vs after (`target/` disk footprint)

| Worktree / run | Total `target/` | `target/debug/incremental` | `target/debug/deps` | Notes |
|---|---|---|---|---|
| `feat-5670-app-sessions` (baseline, 2026-12-25) | 27 GB (live during verify: 36G) | 22 GB (325 subdirs) | 4.2 GB | Issue #5704 baseline |
| `feat-p3-claude-stream-json-provider` (baseline) | 26 GB | 21 GB | 5.1 GB | Issue #5704 baseline |
| `feat-5700-skill-discovery` (baseline, <1h old) | 26 GB (live during verify: 32G) | 18 GB | 8.4 GB | Issue #5704 baseline |
| `feat-5660-agent-lifecycle` (baseline, no inc) | 10 GB | 0 B | 9.5 GB | Issue #5704 baseline |
| **`feat-5704-worktree-target-size` (after `#5704`)** | **2.003 GiB** (`2,100,028 KiB`) | **0 B** (`0 KiB`, `0` subdirs) | **1.9G** | `./gates/run rust-clippy rust-test-unit` from empty `target/`, wall `390 s` (`build` 55M, `examples` 28K) |
| **`feat-5704-worktree-target-size` (post-`pre-push`)** | **2.88 GiB** | **0 KiB** (`0` subdirs) | — | After 21 content Gates (`rust-clippy`, `rust-test-unit`, `protocol-codegen-drift`, etc.) |

### `target/debug/deps` breakdown (after `./gates/run rust-clippy rust-test-unit`)

| File class | After `#5704` count | After `#5704` size | Baseline (`feat-5700-skill-discovery`) |
|---|---|---|---|
| `.rlib` | 367 files | 782.4 MiB | 1,037 files / 3.69 GB |
| `.rmeta` | 786 files | 656.1 MiB | 1,490 files / 1.83 GB |
| executables | 33 files | 444.6 MiB | 54 files / 2.14 GB |
| cdylib / proc-macro | 27 files | 85.0 MiB | — |
| `.d` | 846 files | 4.3 MiB | — |
| loose `.o` | 0 files | 0 B | 13,467 files / 866 MB |

### `sccache --show-stats` counters

| Run | Rust cache hits | Rust cache misses | `incremental` skips | Cache errors | Target / incremental |
|---|---|---|---|---|---|
| `./gates/run rust-clippy rust-test-unit` (empty `target/`, `390 s`) | `158 -> 507` (**+349**) | `144 -> 469` (+325) | `7 -> 7` (**+0**) | 0 | `2.003 GiB` / `0 KiB` (`0` subdirs) |
| Real cross-worktree `tmp-5704-cross-probe`: `CARGO_INCREMENTAL=0 cargo build -p nession-common --lib` (empty `target/`, `13.87 s`, removed afterward) | `550 -> 706` (**+156**) | `488 -> 488` (**+0**, **100.0% hit rate**) | `7 -> 7` (**+0**) | 0 | `436.0 MiB` / `0 KiB` (`0` subdirs) |

### Synthetic cross-checkout probe (`bash ./scripts/build-cache-verify.sh`)

| Probe | Result |
|---|---|
| `checkout A` (cold, incremental off) | hits `+0`, misses `+3`; `cli` prints `124751 <A>/pathlib g0` |
| `checkout B` (different path, empty target) | hits **`+2`**, misses `+1`; `cli` prints `124751 <B>/pathlib g0` |
| `control A` (same path, empty target) | hits `+3`, misses `+0` |
| Producer `A` deleted, `B` rebuilt | hits `+3`, misses `+0`; `B` binary correct |
| `cargo clean -p app` in `B` | hits `+1`, misses `+0`; `B` binary correct |
| Changed source input | hits `+1`, misses `+2`; `cli` prints `4712` |
| Changed build-script generated input | hits `+2`, misses `+1`; `cli` prints `g1` |
| Private daemon restart | hits `+3`, misses `+0`; `B` binary correct |
| Changed `RUSTFLAGS` | hits `+0`, misses `+3`; `B` binary correct |
| Wrapper bypass (`NSESSION_DISABLE_SCCACHE=1`) | binary agrees; cache counters untouched |
| Four concurrent checkouts, one store | hits `+8`, misses `+4`; all four binaries correct |
| Verdict | `build-cache-verify: no structural violations ✓` |

### Profile & DWARF line-table verification (SC-01)

- Clean `env -u CARGO_INCREMENTAL cargo test -p nession-common --no-run`: `target/debug/incremental/` contained **0 subdirs, 0 KiB** (empty container directory only).
- Workspace `dev` build (`libnession_common-29046b9aea82ec0f.rlib`): compiled with `-C debuginfo=line-tables-only -C split-debuginfo=unpacked`; `dwarfdump --debug-line` found **991** `name:` entries across 251 `.o` files (including `crates/nession-common/src`).
- Third-party crates (`libserde-a7825615861976e9.rlib`, `libtokio-458610a5835728ac.rlib`): compiled with `-C strip=debuginfo`; `dwarfdump --debug-line` found **0** `name:` entries.

### SC-03 threshold verdict

| Criterion | Target | Measured | Status |
|---|---|---|---|
| `target/debug/incremental` after `./gates/run rust-clippy rust-test-unit` | `0 B` | **`0 B`** (`0 KiB`, `0` subdirs) | **met** |
| Total `target/` after `./gates/run rust-clippy rust-test-unit` | `<= 10 GiB` | **`2.003 GiB`** (`2.88 GiB` after 21-gate `pre-push`) | **met** |
| Cross-worktree `sccache` workspace library hits & zero stale-path regressions | positive hits, 0 stale hits | **`+349`** hits in gate run; **`156/156 = 100.0%`** real cross-worktree `nession-common`; `build-cache-verify.sh` all probes ✓ | **met** |

*Operational note*: During SC-01 setup, the pre-existing private `sccache` daemon had inherited a deleted test-runtime `TMPDIR` (`/private/tmp/nession-test-runtime.gK0KaK/tmp`), causing `Failed to create temp dir`; stopping only the project socket let the daemon restart cleanly with the normal `TMPDIR`.

## #5762 local `sccache` optimization and controlled cross-worktree benchmark (2026-12-29)

Controlled 3-repeat native benchmark for
[#5762](https://github.com/BestNathan/nession/issues/5762) at `origin/main`
`9791b4185ae21e32d7d9bf06f8d90a5279727ba0` (full report in
[Issue comment #8173070592](https://github.com/BestNathan/nession/issues/5762#issuecomment-8173070592)).
**Local cache only — zero remote backend.**

### Host and isolation

- Apple M5 (10 cores, 24 GiB RAM), macOS Darwin 27.2.0 `arm64`, `rustc 1.96.0`,
  `cargo 1.96.0`, pinned `sccache 0.21.0`, `CARGO_BUILD_JOBS=4`.
- 22 workspace members (21 lib, 12 bin, 1 build-script, 59 integration tests;
  `33` duplicate dependency families via `cargo tree --locked -d`).
- Disposable isolated `NSESSION_BUILD_CACHE_HOME` / `SOCKET_DIR` / `CARGO_TARGET_DIR`
  per group; live shared store (`10246.7 MiB / 10 GiB`, 100% saturated) and sibling
  worktrees untouched. Available disk remained `522–543 GiB`; ambient load `8.3–23.3`.

### Summary table (3 repeats per condition; Cargo `Fresh` never counted as hits)

| Condition | Median (s) | Range (s) | Cacheable hits | Non-cacheable (%) | `target` (MiB) | `inc` (MiB) | `store` (MiB) |
|---|---:|---|---:|---:|---:|---:|---:|
| C1 cold isolated `build --workspace` (`inc=0`) | 153.855 | 143.84–168.44 | 0/359 (0.0%) | 89 (19.4%) | 3728–3739 | 0 | 395 |
| C2 warm cross-wt empty target (`inc=0`) | **39.070** (-74.6%) | 38.20–39.25 | **359/359 (100.0%)** | 89 (19.4%) | 3281 | 0 | 395 |
| C3-pop cold default `incremental=true` | 162.357 | — | 0/338 (0.0%) | 110 (24.0%) | 5732 | 2578 | 198 |
| C3 warm cross-wt empty target (`inc=true`) | **134.228** (3.44× slower) | 129.25–144.49 | 338/338 (100.0%) | 110 (24.0%, `inc:21`) | 5727–5732 | 2574–2579 | 198 |
| C4a same-wt leaf edit (`nession-cli`, `inc=0` / `inc=true`) | 1.720 / 1.651 | 1.34–2.22 / 1.41–3.68 | n/a (1 bin) | 1 (100.0%) | 3281 / 5742 | 0 / 2588 | 395 / 198 |
| C4b same-wt shared edit (`nession-common`, `inc=0`) | 65.497 | 63.42–69.27 | 0/11 (0.0%) | 8 (42.1%) | 3615–3683 | 0 | **+124.5/edit** |
| C4b same-wt shared edit (`nession-common`, `inc=true`) | **14.213** (4.6× faster) | 12.89–15.37 | n/a (11 inc skipped) | 19 (100.0%) | 6867–6890 | **3712–3735** | 198 |
| C5a cross-wt empty target leaf edit (`inc=0`) | 35.380 | 35.14–38.91 | 359/359 (100.0%) | 89 (19.4%) | 3281 | 0 | 768 |
| C5b cross-wt empty target shared edit (`inc=0`) | 83.925 | 76.96–101.38 | 348/359 (96.9%) | 89 (19.4%) | 3603–3613 | 0 | **+124.5/edit** |
| C6a warm cross-wt `test --no-run` (`inc=0`) | 198.804 (pop 306.944) | 189.82–296.00 | **369/369 (100.0%)** | **184 (32.7%)** | 4031–4111 | 0 | 373 |
| C6b warm cross-wt `clippy --all-targets` (`inc=0`) | 186.931 (pop 210.419) | 184.37–202.82 | **358/358 (100.0%)** | **209 (36.2%)** | 548 | 0 | 432 |

Cumulative single-SHA store (`dev -> +test --no-run -> +clippy --all-targets`,
`CARGO_INCREMENTAL=0`): `395 MiB -> 624 MiB -> 682 MiB`. Six independent
`nession-common` edits each added `+124.5 MiB` across 11 downstream workspace libs.

### Debug-log non-cacheable attribution (`C7`)

- `crate-type (bin)` (`dev`: 52 = 40 `build_script_build` + 12 workspace bins),
  `crate-type (proc-macro)` (27), `crate-type` with no flag (`test`: 92 `--test`
  harnesses), and `multiple input files` (`clippy`: 133/133 workspace `clippy-driver`
  calls across 22 crates) are `sccache 0.21.0` structural boundaries.
- Benign probes: `missing input: 2` (`rustc -vV`), `missing output_dir: 2`
  (`clippy-driver <rustc> -vV`), `-: 5` (Cargo print + 4 `autocfg`), `-o: 3` (`rustix`
  stdin probes), `Compilation failures: 5` (`E0554 #![feature]` probes).
- Isolated runs had `0` cache errors across all phases; live daemon's `2` errors align
  with ephemeral `TMPDIR` inheritance from `scripts/test-runtime.sh` /
  `e2e/runner/runtime/test-runtime.js`.

### Implemented decisions (M1–M5; M6 deferred)

- **M1**: `scripts/rustc-wrapper.sh` + `scripts/lib/local-build-cache.sh` pin a durable,
  short private `$socket_dir/tmp` (`0700`, staying well under macOS `SUN_LEN` for
  sccache's startup-notify socket) before invoking `sccache`; bypass paths preserve
  caller `TMPDIR`.
- **M2**: `NSESSION_BUILD_CACHE_DEFAULT_SIZE` raised from `10G` to `25G`
  (`NSESSION_BUILD_CACHE_SIZE` override and invalid-size fallback retained).
- **M3**: `scripts/check-coverage.sh` defaults `CARGO_INCREMENTAL="${CARGO_INCREMENTAL:-0}"`
  (matching `scripts/filtered-test.sh` and `gates/checks/rust-coverage.sh`).
- **M4**: Read-only `scripts/build-cache-status.sh` reports store utilization % with
  `>=90%` warning, legacy `source-*.sock` stale socket count (pre-#5648 leftovers, never
  auto-deleted), and cacheable hit rate / non-cacheable share.
- **M5**: `Cargo.toml` `[profile.dev] incremental = true` stays unchanged;
  `.claude/hooks/session-start.sh` (from `.claude/settings.json`) idempotently exports
  `CARGO_INCREMENTAL=0` via `CLAUDE_ENV_FILE` only inside linked worktrees when unset.
- **M6 (deferred)**: Test-binary reduction and `33` duplicate dependency families stay a
  separate follow-up; no remote cache is introduced.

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
