# Local Build Cache Across Worktrees

Decided and implemented in [#5192](https://github.com/BestNathan/nession/issues/5192),
which replaces the "worktrees never share compilation" model of
[#986](https://github.com/BestNathan/nession/issues/986)/#988.
[#5193](https://github.com/BestNathan/nession/issues/5193) retires the legacy CoW target
seed from [#4469](https://github.com/BestNathan/nession/issues/4469). The owner explicitly
accepted the measured tradeoff on 2026-12-10
([Issue comment 7584358587](https://github.com/BestNathan/nession/issues/5193#issuecomment-7584358587)):
sccache-only default is 11.7% slower for a new-worktree build than warm seed-only
(51.986 s vs 46.521 s, +5.465 s median; build-only +21.8%). That is an accepted measured
tradeoff, **not** a numeric threshold pass. SC-01 remains Pending until the merged-main
Acceptance records it. This document describes the post-retirement state.

## What is shared

```text
worktree A -> private target A ┐
worktree B -> private target B ├─ one pinned private sccache daemon + disk store
worktree C -> private target C ┘   (per repository identity, OS user and host)
```

Worktree creation is Git-only: no seed base, target clone or full-build prewarm. A new
worktree starts with an empty private target.

| Layer | Scope | Shared across worktrees? |
|---|---|---|
| `target/` | one per worktree | **No.** Private Cargo lock, fingerprints and incremental state |
| sccache | one private daemon + store per repository identity | **Yes**, for cacheable non-incremental compilations |
| incremental state | inside each private `target/` | **No**, never via the cache |

The cache is populated by normal `cargo build/check/test/clippy` and `just` recipes. No
root checkout build, branch name or commit namespace is required.

## Layout and identity

```text
~/.nession/build-cache/nession/
├── tool/v0.21.0/sccache           # pinned binary (argv[0] must be exactly `sccache`)
├── tool/v0.21.0/provenance        # version, platform, asset URL, SHA-256, install time
└── <scope>/v0.21.0/
    ├── artifacts/                 # disk backend (bounded, LRU eviction)
    ├── runtime/config.toml        # project-only disk config (SCCACHE_CONF)
    └── metrics/

/tmp/nession-build-cache-<uid>/<scope>.sock   # private Unix socket (short path)
```

The scope comes from the **Git common directory** of the worktree's repository, cached in
`nession-build-cache-scope-v2` inside that common directory. Linked worktrees of one
repository share the scope and store; unrelated repositories, OS users, hosts and pinned
tool versions do not. The checkout path and branch are deliberately not part of the
identity. After [#5648](https://github.com/BestNathan/nession/issues/5648), `pre-push`
(`gates/lib/hook-impact.mjs`) executes content Gates directly in the clean linked
worktree (no ephemeral `git clone --shared` snapshots). `NSESSION_BUILD_CACHE_COMMON_DIR`
remains supported for standalone verification snapshots that need to reuse the owning
repository's sccache scope and daemon while keeping their own isolated `target/` directory.
`NSESSION_BUILD_CACHE_HOME`, `NSESSION_BUILD_CACHE_SOCKET_DIR` and
`NSESSION_BUILD_CACHE_COMMON_DIR` are absolute test/advanced overrides; invalid values
fail closed to plain rustc.

The private socket is used instead of the machine-wide sccache server so that
cross-worktree normalization cannot leak into unrelated repositories and so the developer's
global daemon is never started, reset or stopped. The store is user-private (0700), the
config is 0600, and the wrapper sanitizes inherited remote-backend/daemon variables
(S3/GCS/Redis/Memcached/Azure/WebDAV/GHA/distributed and `SCCACHE_SERVER_PORT`).

## Setup, version and provenance

```bash
just build-cache-setup          # idempotent install of the pinned release
just build-cache-setup-check    # read-only version/provenance check
```

`scripts/build-cache-setup.sh` is the only command that downloads anything. It selects
the upstream release asset for the host, downloads it and its `.sha256`, verifies the
digest, checks that the extracted binary reports `sccache 0.21.0`, keeps any replaced
binary as `sccache.replaced.<timestamp>`, and writes the provenance file. It never edits
`PATH`, Homebrew or a global daemon, and it never starts or stops a daemon.

Normal builds never install or upgrade tools. The wrapper resolves only the pinned path:
a `sccache` on `PATH` (for example Homebrew 0.16.0) is **not** used.

If the pinned tool is missing, the wrapper prints one bounded notice per parent Cargo
process and runs plain `rustc`. Builds succeed; only the caching is absent. Repair with
`just build-cache-setup`.

## The transparent compiler entry

`.cargo/config.toml` selects `scripts/rustc-wrapper.sh` for every direct `cargo` and
`just` invocation. The wrapper preserves arguments, spaces, environment, exit codes and
signals.

- `CI=true` / `GITHUB_ACTIONS=true` → plain rustc. GitHub Actions keeps its existing
  `rust-cache` path; `RUSTC_WRAPPER=""` at workflow scope remains the reset. The wrapper
  never starts sccache in CI.
- `NSESSION_DISABLE_SCCACHE=1` → plain rustc (explicit opt-out/debugging).
- Invalid `NSESSION_BUILD_CACHE_{SIZE,INCREMENTAL,HOME,SOCKET_DIR,TOOL}` → one notice and
  plain rustc; never a failed build.
- `SCCACHE_IGNORE_SERVER_IO_ERROR=1` gives the pinned tool's supported fail-open: a
  compile that cannot reach its daemon runs the real compiler locally. Compiler errors
  are never retried or hidden.
- `NSESSION_BUILD_CACHE_DIAGNOSTICS=1` prints one line per compile with the effective
  version, scope, store, socket, basedirs and incremental policy.

`.cargo/config.toml` also publishes the canonical checkout through a Cargo `[env]` entry
(`relative = true, force = true`), because rustc's own cwd can be a registry crate or an
out-of-tree build directory.

## Cross-worktree keys and correctness

For each compile the wrapper exports:

```text
SCCACHE_BASEDIRS = <canonical workspace root>[:<absolute CARGO_TARGET_DIR>]
SCCACHE_BASEDIRS_VERBATIM_ENV_DEPS = CARGO_MANIFEST_DIR,CARGO_MANIFEST_PATH
```

sccache 0.21 reads `SCCACHE_BASEDIRS` from **each compile's environment**, so different
worktrees can use one daemon without a machine-global normalization. Basedirs are the
actual checkout and an explicitly qualified target, never the common parent. Source
paths, output paths and dependency paths under those roots normalize to the same key, so
a byte-identical workspace library can hit in another checkout.

Path-sensitive inputs stay per-checkout. `env!("CARGO_MANIFEST_DIR")` and
`CARGO_MANIFEST_PATH` values are hashed **verbatim** when listed in
`SCCACHE_BASEDIRS_VERBATIM_ENV_DEPS`; without that, the basedir stripping would make two
checkouts share a key even though the compiled binary embeds different absolute paths.
Build-script generated inputs under `OUT_DIR` are tracked as source inputs and are
revalidated when they change. The synthetic probe proves both behaviours, including a
stale-path check after the producer checkout is deleted.

## Incremental policy and target disk bounds

The Cargo profile and Gate/hook layers separate interactive single-worktree iteration
from automated verification ([#5704](https://github.com/BestNathan/nession/issues/5704)):

| Surface | Setting | Effect |
|---|---|---|
| `[profile.dev]` | `debug = "line-tables-only"`, `incremental = true` | Preserves workspace file:line panic info and incremental compilation for direct human `cargo build/check` in the root checkout |
| `[profile.dev.package."*"]` | `debug = 0` | Strips debug line tables from third-party dependency `.rlib` archives; workspace crates retain `[profile.dev]` debug |
| `[profile.test]` | `debug = 0`, `opt-level = 0`, `incremental = false` | Prevents unbounded per-hash `target/debug/incremental/` growth on direct `cargo test` runs |
| Gates, hooks, coverage, and test runner | `CARGO_INCREMENTAL="${CARGO_INCREMENTAL:-0}"` (and `env.CARGO_INCREMENTAL ??= '0'` in `gates/lib/hook-impact.mjs`) | Applies to `gates/checks/rust-{clippy,test-unit,test-integration,coverage}.sh`, `scripts/check-coverage.sh`, `scripts/filtered-test.sh`, and `pre-push` content Gates; honors explicit caller `CARGO_INCREMENTAL=1` and leaves CI `RUSTC_WRAPPER=""` / `rust-cache` untouched |
| Non-interactive linked-worktree sessions (`#5762`) | `.claude/hooks/session-start.sh` writes `export CARGO_INCREMENTAL=0` to `CLAUDE_ENV_FILE` when unset in a linked worktree | Root checkout remains untouched (`[profile.dev] incremental = true`); explicit `CARGO_INCREMENTAL=1` overrides |

The wrapper default preserves Cargo's incremental behavior when a developer enables it:

```text
SCCACHE_ALLOW_INCREMENTAL=1       # default (NSESSION_BUILD_CACHE_INCREMENTAL unset)
```

Eligible non-incremental units are shared. Workspace crates compiled with
`-C incremental` stay **uncached** — private, per-checkout incremental state is preserved,
and the cache never restores an object without its incremental query state. Because
Gates, `pre-push`, and `filtered-test.sh` now default `CARGO_INCREMENTAL=0`, workspace
library units compiled by those entrypoints are shared through the pinned sccache daemon
instead of writing 18–22 GB of un-GC'd per-hash directories into every linked worktree
while bypassing the cache.

Optional wrapper modes, only with evidence and an explicit owner decision:

| Setting | Effect | Measured on real `nession-common` |
|---|---|---|
| default (`SCCACHE_ALLOW_INCREMENTAL=1`) | share non-incremental units | 64 eligible units; B 64 hits, 0 misses |
| `NSESSION_BUILD_CACHE_INCREMENTAL=cache` | pinned tool's experimental incremental-output caching | 66 units; B 66 hits, 0 misses; a hit restores outputs, not incremental query state |
| `CARGO_INCREMENTAL=0` | disable incremental to maximize sharing | 66 units; B 66 hits, 0 misses |

`NSESSION_BUILD_CACHE_INCREMENTAL=cache` is not enabled by default, and direct human
`cargo build/check` outside Gates/hooks retains `[profile.dev] incremental = true`
(measured median 0.341 s with the wrapper bypassed vs 0.367 s with the cache enabled,
+7.6%, on the representative crate). Post-#5648, `pre-push` runs directly in the clean
linked worktree (`gates/lib/hook-impact.mjs`), so defaulting `CARGO_INCREMENTAL=0` there
restores the #5629 safeguard that had only existed inside deleted clone snapshots.

Known non-cacheable work (reported by `sccache --show-stats`): incremental units,
`crate-type (bin)`, `crate-type (proc-macro)`, linker-invoking steps, metadata-only calls,
`clippy-driver` workspace lints (sccache 0.21 rejects full-path `rustc` argv[1] and does
not hash `clippy.toml`, so workspace Clippy intentionally stays uncached while third-party
dependencies compiled by `rustc` during `cargo clippy` still hit the shared cache), and
untracked build-script/proc-macro inputs. A cache hit does not mean "nothing
compiled": Cargo still runs the compiler driver and links.

## Status, verification and diagnostics

```bash
just build-cache-status     # read-only: target/ and target/debug/incremental bytes,
                            # Cargo profile & CARGO_INCREMENTAL policy, identity, store,
                            # config, budget, tool/provenance, store bytes, volume
                            # headroom, daemon/stats (never starts one)
just build-cache-verify     # heavy diagnostic with a private disposable store/socket
just build-cache-setup-check
```

`build-cache-status` never creates directories, starts/resets/stops a daemon, or resets
counters. A stopped daemon is reported as `daemon: not running`; zero counters are not
presented as historical evidence. Missing `target/` and `target/debug/incremental/`
directories are reported as `0 B` without creating them.

`build-cache-verify` uses two byte-identical synthetic worktrees (plus same-path control)
and a private store/socket/daemon. It checks:

- cross-checkout hits for a workspace library, with a same-path positive control;
- a path-sensitive `CARGO_MANIFEST_DIR` crate misses across checkouts and prints the
  destination's path;
- changed source, generated build-script input and changed `RUSTFLAGS` recompile;
- `cargo clean -p` is restored from the cache;
- deleting the producer checkout and restarting the private daemon keep entries usable;
- cached and uncached (wrapper-bypass) binaries behave identically;
- four concurrent checkouts join one store and daemon without corruption.

It is a diagnostic, not a CI gate, and it only fails on a structural violation or a
proven stale/incorrect reuse. The fast Gate `rustc-wrapper` runs the hermetic wrapper and
setup selftests only; the compile probe is not part of the fast PR gate.

## Measured qualification

The current native matrix, commands and limitations are recorded in
[local-build-cache-qualification.md](../../../../docs/engineering/local-build-cache-qualification.md).
Headline on macOS arm64 / rustc 1.96.0 / sccache 0.21.0: a full-workspace build populated
314 cacheable units in 73.7 s; a different checkout with an empty target reused **314 /
314** eligible units and finished in 52.6 s (28.6% wall reduction under the conservative
default). With `CARGO_INCREMENTAL=0`, the same full workspace drops from 65.6 s to 21.3 s
(67.5%), and the representative crate from 23.57 s to 6.96 s (70.5%). The proposed 50%
wall-time target comes from that full-share mode; the default trades part of it for fast
repeated edits. No default cutover follows from this measurement without an explicit
owner decision. The #5193 seed-retirement decision is recorded separately in the
qualification record.

### Per-worktree target disk bounds (#5704)

Full controlled measurement tables, exact commands, and `build-cache-verify.sh` results
are recorded in
[local-build-cache-qualification.md](../../../../docs/engineering/local-build-cache-qualification.md#5704-per-worktree-target-disk-bounds-qualification-2026-12-25).

Measured on macOS arm64 (27.2) / `rustc 1.96.0` / pinned `sccache 0.21.0` on 2026-12-25:

- Baseline linked worktrees (before #5704): `target/debug/incremental` consumed 18–22 GB
  per worktree (26–27 GB total worktree footprint; sibling worktrees on the same host
  during verification held 32G–36G `target/`).
- After #5704 (`./gates/run rust-clippy rust-test-unit` from an empty `target/` in a
  fresh linked worktree, wall `390 s`):
  - `target/debug/incremental`: **`0 B`** (`0 KiB`, `0` subdirs; Cargo may leave an empty
    container directory).
  - Total `target/`: **`2.003 GiB`** (`2100028 KiB`: `deps` 1.9G, `build` 55M, `examples`
    28K) — well under the `10 GiB` bound.
  - `deps` breakdown: `.rlib` 367 files (`782.4 MiB`), `.rmeta` 786 files (`656.1 MiB`),
    executables 33 files (`444.6 MiB`), cdylib/proc-macro 27 files (`85.0 MiB`), `.d`
    846 files (`4.3 MiB`).
  - `sccache` counters during the run: `+349` Rust cache hits (`158 -> 507`), `+0` new
    `incremental` skips (`7 -> 7`), `0` cache errors.
- Real cross-worktree workspace library probe (`CARGO_INCREMENTAL=0 cargo build -p
  nession-common --lib` from an empty `target/` in a second linked worktree): `+156` Rust
  cache hits (`550 -> 706`), `+0` misses (`488 -> 488`, 100% hit rate), `0` cache errors,
  `target` `436.0 MiB`, `target/debug/incremental` `0 KiB (0 subdirs)`, `13.87 s`.
- Debug info verification: `dwarfdump --debug-line` on workspace dev
  `libnession_common` retained 991 `name:` entries (including `crates/nession-common/src`)
  with `-C debuginfo=line-tables-only`; third-party `libserde` and `libtokio` compiled
  with `-C strip=debuginfo` and `0` `debug_line` `name:` entries.
- Tradeoff: direct `cargo build/check` in a single worktree retains `[profile.dev]
  incremental = true`; the #5704 disk bound applies to `cargo test`, Gates, `pre-push`,
  `scripts/check-coverage.sh`, and `filtered-test.sh`. As of `#5762`,
  `scripts/rustc-wrapper.sh` pins a durable, short private `TMPDIR`
  (`$socket_dir/tmp`, `0700`, well under macOS `SUN_LEN`) before invoking the pinned
  `sccache`, so ephemeral `test-runtime` callers can no longer poison the shared daemon
  with a deleted `TMPDIR`.

## Seed retirement and migration

The #5193 owner decision is recorded in
[Issue comment 7584358587](https://github.com/BestNathan/nession/issues/5193#issuecomment-7584358587).
The source retirement lands through normal review; SC-01 remains Pending until merged-main
Acceptance records it. No existing machine data is deleted by the source change.

- The WorktreeCreate hook is Git-only and never invokes a seed. The dedicated
  `.claude/worktrees/_seed-base`, `.target-seed-backup.*` directories, existing seeded
  targets, dirty worktrees and backups are **not** deleted by the source change.
- Existing worktrees keep their private `target/` and continue to build. No migration
  step is required, and no Cargo profile, target layout or CI cache behavior changes.
- Verify a migration with `just build-cache-verify` and a normal build in a fresh
  worktree: independent private targets, shared cache, no seed path. The
  `worktree-target-seed` Gate ID is retained by the protected Quality catalog as the
  retirement guard; it now runs the post-retirement worktree selftest and fails if a
  retired seed entrypoint or hook seed block returns.
- Rollback is the source revert of the retirement commit. The seed scripts, hook block
  and recipes return; the Gate stays in the catalog and reverts to its pre-retirement
  body with the rest of the source. Machine state was never modified.
  `just seed-worktree-base` can then reconstruct or refresh the base explicitly. Stale
  target output is never restored automatically.
- Machine cleanup is a separate, owner-authorized operation. Confirm the target is
  registered, clean and not building; preserve dirty worktrees and backups; use
  `git worktree remove` for the base if appropriate. Never blanket `rm -rf`; no CI or
  Agent hook performs cleanup.

## Rollback and maintenance

- Disable locally: `NSESSION_DISABLE_SCCACHE=1` (or CI-style `RUSTC_WRAPPER=""`).
- The pinned store is bounded by `NSESSION_BUILD_CACHE_SIZE` (default `25G`, raised
  from `10G` in `#5762` after measuring `682 MiB/SHA` across `dev+test+clippy` and
  `+124.5 MiB` per `nession-common` edit); sccache evicts LRU entries. `build-cache-status`
  reports utilization %, emits a warning at `>=90%`, counts legacy `source-*.sock`
  leftovers read-only, and summarizes cacheable hit rate and non-cacheable share.
- To stop only this project's daemon, use the socket printed by `build-cache-status`:
  `SCCACHE_SERVER_UDS=<socket> SCCACHE_DIR=<store>/artifacts SCCACHE_CONF=<config> <tool>
  --stop-server`. Never stop or reset the machine-wide sccache daemon.
- The store can be removed manually only after that daemon is stopped. The wrapper never
  deletes private targets or other caches.
- Scope identity is versioned (`nession-build-cache-scope-v2`); a future identity change
  must use a new store generation rather than rewriting an active cache.
