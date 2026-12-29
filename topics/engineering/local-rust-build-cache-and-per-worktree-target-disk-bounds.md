---
title: "Local Rust build cache and per-worktree target disk bounds"
description: "Per-worktree isolated target/ disk bounds via non-incremental test/Gate/hook defaults, stripped third-party debug info, and pinned private sccache 0.21.0 sharing"
topic: engineering
categories: ["architecture","build-cache","gates","rust","worktree"]
status: verified
created_at: 2026-12-25T11:43:18Z
updated_at: 2026-12-29T05:58:30Z
sources: ["https://github.com/BestNathan/nession/blob/7c60a78d1703c0739b2aa552de2b1221e92baf29/Cargo.toml","https://github.com/BestNathan/nession/blob/b8f4ecf172d9bca2b11c6683a0915739df691031/scripts/rustc-wrapper.sh","https://github.com/BestNathan/nession/blob/b8f4ecf172d9bca2b11c6683a0915739df691031/scripts/lib/local-build-cache.sh","https://github.com/BestNathan/nession/blob/b8f4ecf172d9bca2b11c6683a0915739df691031/scripts/build-cache-status.sh","https://github.com/BestNathan/nession/blob/b8f4ecf172d9bca2b11c6683a0915739df691031/scripts/check-coverage.sh","https://github.com/BestNathan/nession/blob/b8f4ecf172d9bca2b11c6683a0915739df691031/.claude/hooks/session-start.sh","https://github.com/BestNathan/nession/blob/b8f4ecf172d9bca2b11c6683a0915739df691031/docs/engineering/local-build-cache-qualification.md","https://github.com/BestNathan/nession/issues/5704","https://github.com/BestNathan/nession/issues/5762"]
---

# Local Rust build cache and per-worktree target disk bounds

## Decision

Every linked worktree keeps its own private, unshared `target/` directory (`#5192`) with no CoW target seeding (`#5193`). Reusable compilation outputs are shared only through a single project-local pinned `sccache 0.21.0` daemon and disk store scoped by the Git common directory.

To prevent unbounded per-hash `target/debug/incremental/` growth while restoring cross-worktree `sccache` sharing for workspace library units (`#5704`):

- **`Cargo.toml` profiles**:
  - `[profile.dev]` keeps `debug = "line-tables-only"` and `incremental = true` so direct human `cargo build/check` preserves file:line panic info and incremental compilation.
  - `[profile.dev.package."*"]` sets `debug = 0`, stripping debug line tables from third-party dependency `.rlib` archives while workspace crates retain `[profile.dev]` debug info.
  - `[profile.test]` sets `incremental = false` (keeping `debug = 0`, `opt-level = 0`).
- **Gates, `pre-push`, coverage, and test runner**:
  - `gates/checks/rust-clippy.sh`, `gates/checks/rust-test-unit.sh`, `gates/checks/rust-test-integration.sh`, `gates/checks/rust-coverage.sh`, `scripts/check-coverage.sh` (`#5762` M3), and `scripts/filtered-test.sh` export `CARGO_INCREMENTAL="${CARGO_INCREMENTAL:-0}"`.
  - `gates/lib/hook-impact.mjs` defaults `CARGO_INCREMENTAL ??= '0'` (clearing empty strings first) when executing `pre-push` content Gates directly in the clean linked worktree, restoring the `#5629` safeguard after `#5648` removed temporary clone snapshots.
  - `.claude/hooks/session-start.sh` (wired from `.claude/settings.json`, `#5762` M5) keeps `core.hooksPath .githooks` active and idempotently appends `export CARGO_INCREMENTAL=0` to `CLAUDE_ENV_FILE` **only** inside linked worktrees when `CARGO_INCREMENTAL` is unset, leaving the root checkout (`[profile.dev] incremental = true`) and explicit overrides untouched.
  - Explicit caller `CARGO_INCREMENTAL=1` overrides remain honored; GitHub Actions CI keeps `RUSTC_WRAPPER=""` and `rust-cache` unchanged; `NSESSION_BUILD_CACHE_INCREMENTAL=cache` remains off by default.
- **Local daemon hardening & budget (`#5762` M1–M2, local-only, zero remote cache)**:
  - `scripts/rustc-wrapper.sh` and `scripts/lib/local-build-cache.sh` pin a durable short private `TMPDIR` (`$socket_dir/tmp`, `0700`, staying well under macOS `SUN_LEN` 104 bytes for `sccache`'s startup-notify socket) before invoking `sccache`, preventing `scripts/test-runtime.sh` / `e2e/runner/runtime/test-runtime.js` from poisoning the shared daemon with a deleted ephemeral `TMPDIR`. Bypass paths preserve caller `TMPDIR`.
  - `NSESSION_BUILD_CACHE_DEFAULT_SIZE` is raised from `10G` to `25G` (with `NSESSION_BUILD_CACHE_SIZE` override and invalid-size fallback retained) to eliminate continuous LRU saturation observed at `10.01 GiB / 10G`.
- **Read-only observability (`#5704` + `#5762` M4)**:
  - `scripts/build-cache-status.sh` reports checkout `target/` bytes, `target/debug/incremental` bytes and subdirectory count, effective `CARGO_INCREMENTAL`, `Cargo.toml` profile policy, store utilization % (with a `>=90%` warning), legacy pre-#5648 `source-*.sock` stale socket count (never auto-deleted), and `cacheable hit rate` / `non-cacheable share; cache errors` without creating directories, starting a daemon, or resetting counters.

## Context and evidence

Before `#5704`, Cargo never garbage-collected per-hash subdirectories under `target/debug/incremental/`, causing active linked worktrees on macOS ARM64 (2026-12-25) to accumulate `18–22 GB` of incremental state (`26–27 GB` total per worktree; `32–36 GB` live on sibling worktrees). Under the default `SCCACHE_ALLOW_INCREMENTAL=1`, `-C incremental` also forced `sccache 0.21.0` to skip workspace library crates.

Controlled measurement after `#5704` (PR `#5705`, merge commit `7c60a78d1703c0739b2aa552de2b1221e92baf29`) on macOS Darwin 27.2 arm64 / `rustc 1.96.0` / pinned `sccache 0.21.0`:

- Fresh linked worktree running `./gates/run rust-clippy rust-test-unit` from an empty `target/` (`390 s`):
  - `target/debug/incremental`: **`0 B`** (`0 KiB`, `0` subdirs; Cargo may leave an empty container directory).
  - Total `target/`: **`2.003 GiB`** (`2,100,028 KiB`: `deps` `1.9G`, `build` `55M`, `examples` `28K`), well under the `<= 10 GiB` bound (`2.88 GiB` / `0 KiB` incremental after a full 21-gate `pre-push`).
  - `deps`: `.rlib` `367` files (`782.4 MiB` vs `3.69 GB` baseline), `.rmeta` `786` files (`656.1 MiB` vs `1.83 GB`), executables `33` files (`444.6 MiB` vs `2.14 GB`), loose `.o` `0` files (vs `13,467` files / `866 MB`).
  - `sccache` delta: `+349` Rust cache hits (`158 -> 507`), `+0` new `incremental` skips (`7 -> 7`), `0` cache errors.
- Real cross-worktree probe (`CARGO_INCREMENTAL=0 cargo build -p nession-common --lib` from an empty `target/` in a second detached linked worktree): `+156` Rust cache hits (`550 -> 706`), `+0` misses (`488 -> 488`, `100.0%` hit rate), `0` cache errors, `target` `436.0 MiB`, `target/debug/incremental` `0 KiB (0 subdirs)`, `13.87 s`.
- `scripts/build-cache-verify.sh` passed all cross-checkout, `CARGO_MANIFEST_DIR` path-sensitivity, changed-input, `RUSTFLAGS`, daemon-restart, producer-removal, `cargo clean -p`, bypass, and 4-concurrent-checkout probes.
- Profile & DWARF check: clean `env -u CARGO_INCREMENTAL cargo test -p nession-common --no-run` left `0 KiB / 0 subdirs` in `target/debug/incremental/`; dev `libnession_common` retained `-C debuginfo=line-tables-only` (`991` `debug_line` `name:` entries including `crates/nession-common/src`), while third-party `libserde` and `libtokio` compiled with `-C strip=debuginfo` (`0` `debug_line` entries).

### `#5762` controlled cross-worktree benchmark & hardening (2026-12-29)

Measured at `origin/main` `9791b4185ae21e32d7d9bf06f8d90a5279727ba0` (implemented in PR `#5765`, merge commit `b8f4ecf172d9bca2b11c6683a0915739df691031`) on Apple M5 (`10` cores, `24 GiB`), macOS Darwin 27.2 arm64, `rustc 1.96.0`, pinned `sccache 0.21.0`, `CARGO_BUILD_JOBS=4`, isolated disposable stores (3 repeats per condition; Cargo `Fresh` never counted as hits):

- **`build --workspace` (`CARGO_INCREMENTAL=0`)**: cold `153.855 s` → warm cross-worktree empty target **`39.070 s`** (`-74.6%`, **`359/359 = 100.0%`** cacheable hits, `19.4%` non-cacheable, `inc=0`, `store=395 MiB`).
- **`build --workspace` (default `incremental=true`)**: cold `162.357 s` → warm cross-worktree **`134.228 s`** (`3.44×` slower than `CARGO_INCREMENTAL=0`, `21` workspace libs skipped, `inc=2.52 GiB`, `store=198 MiB`).
- **Same-worktree edit tradeoff**: leaf edit (`nession-cli`) is parity (`1.720 s` vs `1.651 s`); shared edit (`nession-common`) is `14.213 s` with `incremental=true` (`+1.12 GiB` incremental growth) vs `65.497 s` with `CARGO_INCREMENTAL=0` (adding **`+124.5 MiB/edit`** to the sccache store across 11 downstream libs).
- **Gate workload ceilings (`CARGO_INCREMENTAL=0`, warm cross-worktree empty target)**:
  - `test --workspace --no-run`: `198.804 s` (pop `306.944 s`), **`369/369 = 100.0%`** cacheable hits, **`32.7%` non-cacheable** (driven by `92` `--test` harnesses).
  - `clippy --workspace --all-targets`: `186.931 s` (pop `210.419 s`), **`358/358 = 100.0%`** cacheable hits, **`36.2%` non-cacheable** (driven by `133` workspace `clippy-driver` calls).
- **Cumulative single-SHA store**: `dev 395 MiB` → `+test 624 MiB` → `+clippy 682 MiB`. Benign debug-log probes confirmed (`missing input: 2` = `rustc -vV`, `missing output_dir: 2` = `clippy-driver <rustc> -vV`, `Compilation failures: 5` = `E0554 #![feature]` probes); isolated runs had `0` cache errors.
- Live pre-change audit found the shared store saturated at `10.01 GiB / 10G` (`100.1%`, continuous LRU eviction) and `189` stale pre-#5648 `source-*.sock` files.

## Related knowledge

- [Nession instruction architecture and knowledge ownership](nession-instruction-architecture-and-knowledge-ownership.md)
- [Repository analytics fact pipeline and daily metrics publication](repository-analytics-fact-pipeline-and-daily-metrics-publication.md)

## Limits / when to revisit

- Direct human `cargo build/check` in the root checkout retains `[profile.dev] incremental = true`, so long-lived interactive dev worktrees may still grow `target/debug/incremental` outside Gates/tests/hooks/linked-worktree `SessionStart` sessions.
- Short private `$socket_dir/tmp` (`#5762` M1) prevents ephemeral `test-runtime` `TMPDIR` poisoning without tripping macOS `SUN_LEN` (104 bytes) on `sccache`'s startup-notify socket.
- `dev`, `test --no-run`, and `clippy --all-targets` already hit `100.0%` of cacheable units; further speedup requires reducing test-binary count and `33` duplicate dependency families (`#5762` M6, deferred).
- Measurements cover macOS ARM64 (`rustc 1.96.0`, `sccache 0.21.0`). Revisit if Cargo enables built-in incremental GC, `sccache` adds safe `clippy-driver` caching with `clippy.toml` hashing, or `web/node_modules` migrates to pnpm (`#2745`).

For the frontend dependency-store boundary, see [Frozen pnpm installs and cross-worktree store reuse](frozen-pnpm-installs-and-cross-worktree-store-reuse.md).
