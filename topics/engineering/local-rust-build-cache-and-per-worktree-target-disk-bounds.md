---
title: "Local Rust build cache and per-worktree target disk bounds"
description: "Per-worktree isolated target/ disk bounds via non-incremental test/Gate/hook defaults, stripped third-party debug info, and pinned private sccache 0.21.0 sharing"
topic: engineering
categories: ["architecture","build-cache","gates","rust","worktree"]
status: verified
created_at: 2026-12-25T11:43:18Z
updated_at: 2026-12-28T10:58:00Z
sources: ["https://github.com/BestNathan/nession/blob/7c60a78d1703c0739b2aa552de2b1221e92baf29/Cargo.toml","https://github.com/BestNathan/nession/blob/7c60a78d1703c0739b2aa552de2b1221e92baf29/scripts/rustc-wrapper.sh","https://github.com/BestNathan/nession/blob/7c60a78d1703c0739b2aa552de2b1221e92baf29/gates/lib/hook-impact.mjs","https://github.com/BestNathan/nession/blob/7c60a78d1703c0739b2aa552de2b1221e92baf29/scripts/build-cache-status.sh","https://github.com/BestNathan/nession/blob/7c60a78d1703c0739b2aa552de2b1221e92baf29/.claude/skills/nession-development/references/local-build-cache.md","https://github.com/BestNathan/nession/blob/7c60a78d1703c0739b2aa552de2b1221e92baf29/docs/engineering/local-build-cache-qualification.md","https://github.com/BestNathan/nession/issues/5704"]
---

# Local Rust build cache and per-worktree target disk bounds

## Decision

Every linked worktree keeps its own private, unshared `target/` directory (`#5192`) with no CoW target seeding (`#5193`). Reusable compilation outputs are shared only through a single project-local pinned `sccache 0.21.0` daemon and disk store scoped by the Git common directory.

To prevent unbounded per-hash `target/debug/incremental/` growth while restoring cross-worktree `sccache` sharing for workspace library units (`#5704`):

- **`Cargo.toml` profiles**:
  - `[profile.dev]` keeps `debug = "line-tables-only"` and `incremental = true` so direct human `cargo build/check` preserves file:line panic info and incremental compilation.
  - `[profile.dev.package."*"]` sets `debug = 0`, stripping debug line tables from third-party dependency `.rlib` archives while workspace crates retain `[profile.dev]` debug info.
  - `[profile.test]` sets `incremental = false` (keeping `debug = 0`, `opt-level = 0`).
- **Gates, `pre-push`, and test runner**:
  - `gates/checks/rust-clippy.sh`, `gates/checks/rust-test-unit.sh`, `gates/checks/rust-test-integration.sh`, `gates/checks/rust-coverage.sh`, and `scripts/filtered-test.sh` export `CARGO_INCREMENTAL="${CARGO_INCREMENTAL:-0}"`.
  - `gates/lib/hook-impact.mjs` defaults `CARGO_INCREMENTAL ??= '0'` (clearing empty strings first) when executing `pre-push` content Gates directly in the clean linked worktree, restoring the `#5629` safeguard after `#5648` removed temporary clone snapshots.
  - Explicit caller `CARGO_INCREMENTAL=1` overrides remain honored; GitHub Actions CI keeps `RUSTC_WRAPPER=""` and `rust-cache` unchanged; `NSESSION_BUILD_CACHE_INCREMENTAL=cache` remains off by default.
- **Read-only observability**:
  - `scripts/build-cache-status.sh` reports checkout `target/` bytes, `target/debug/incremental` bytes and subdirectory count, effective `CARGO_INCREMENTAL`, and `Cargo.toml` profile policy without creating directories, starting a daemon, or resetting counters.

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

## Related knowledge

- [Nession instruction architecture and knowledge ownership](nession-instruction-architecture-and-knowledge-ownership.md)
- [Repository analytics fact pipeline and daily metrics publication](repository-analytics-fact-pipeline-and-daily-metrics-publication.md)

## Limits / when to revisit

- Direct human `cargo build/check` in a single worktree retains `[profile.dev] incremental = true`, so long-lived interactive dev worktrees may still grow `target/debug/incremental` outside Gates/tests/hooks.
- If the private `sccache` daemon is lazily started by a process using an ephemeral `TMPDIR` that is later deleted, stop only that project's Unix socket so the next compile restarts it under the normal `TMPDIR`.
- Measurements cover macOS ARM64 (`rustc 1.96.0`, `sccache 0.21.0`). Revisit if Cargo enables built-in incremental GC, `sccache` adds safe `clippy-driver` caching with `clippy.toml` hashing, or `web/node_modules` migrates to pnpm (`#2745`).

For the frontend dependency-store boundary, see [Frozen pnpm installs and cross-worktree store reuse](frozen-pnpm-installs-and-cross-worktree-store-reuse.md).
