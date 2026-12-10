# Local Build Cache Across Worktrees

Decided and implemented in [#5192](https://github.com/BestNathan/nession/issues/5192),
which replaces the "worktrees never share compilation" model of
[#986](https://github.com/BestNathan/nession/issues/986)/#988. The CoW seed base from
[#4469](https://github.com/BestNathan/nession/issues/4469) still exists and is **not
retired**; retiring it requires a separate owner decision based on measured evidence.

## What is shared

```text
worktree A -> private target A ┐
worktree B -> private target B ├─ one pinned private sccache daemon + disk store
worktree C -> private target C ┘   (per repository identity, OS user and host)

CoW seed base / main -> new worktree target   (optional warm start, unchanged)
```

| Layer | Scope | Shared across worktrees? |
|---|---|---|
| `target/` | one per worktree | **No.** Private Cargo lock, fingerprints and incremental state |
| CoW seed | dedicated base (main fallback) → new worktree, at creation | One-way, one-time clone of *unmodified dependency blocks* |
| sccache | one private daemon + store per repository identity | **Yes**, for cacheable non-incremental compilations |
| incremental state | inside each private `target/` | **No**, never via the cache |

The cache is populated by normal `cargo build/check/test/clippy` and `just` recipes. No
seed worktree, root checkout build, branch name or commit namespace is required.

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
identity. `NSESSION_BUILD_CACHE_HOME` and `NSESSION_BUILD_CACHE_SOCKET_DIR` are absolute
test/advanced overrides; a relative value fails closed to plain rustc.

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

## Incremental policy

The selected default preserves Cargo's dev/test incremental behaviour:

```text
SCCACHE_ALLOW_INCREMENTAL=1       # default (NSESSION_BUILD_CACHE_INCREMENTAL unset)
```

Eligible non-incremental units are shared. Workspace crates compiled with
`-C incremental` stay **uncached** — private, per-checkout incremental state is preserved,
and the cache never restores an object without its incremental query state. This is the
main coverage limit in day-to-day `dev` builds.

Optional modes, only with evidence and an explicit owner decision:

| Setting | Effect | Measured on real `nession-common` |
|---|---|---|
| default (`SCCACHE_ALLOW_INCREMENTAL=1`) | share non-incremental units | 64 eligible units; B 64 hits, 0 misses |
| `NSESSION_BUILD_CACHE_INCREMENTAL=cache` | pinned tool's experimental incremental-output caching | 66 units; B 66 hits, 0 misses; a hit restores outputs, not incremental query state |
| `CARGO_INCREMENTAL=0` | disable incremental to maximize sharing | 66 units; B 66 hits, 0 misses |

`cache` and `CARGO_INCREMENTAL=0` are not forced on developers. The default keeps
repeated-edit behaviour: measured median 0.341 s with the wrapper bypassed vs 0.367 s with
the cache enabled (+7.6%) on the representative crate.

Known non-cacheable work (reported by `sccache --show-stats`): incremental units,
`crate-type (bin)`, `crate-type (proc-macro)`, linker-invoking steps, metadata-only calls
and untracked build-script/proc-macro inputs. A cache hit does not mean "nothing
compiled": Cargo still runs the compiler driver and links.

## Status, verification and diagnostics

```bash
just build-cache-status     # read-only: identity, store, config, budget, tool/provenance,
                            # store bytes, volume headroom, daemon/stats (never starts one)
just build-cache-verify     # heavy diagnostic with a private disposable store/socket
just build-cache-setup-check
```

`build-cache-status` never starts, resets or stops a daemon and never resets counters. A
stopped daemon is reported as `daemon: not running`; zero counters are not presented as
historical evidence.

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
repeated edits. No default cutover or seed retirement follows from this measurement
without an explicit owner decision.

## Rollback and maintenance

- Disable locally: `NSESSION_DISABLE_SCCACHE=1` (or CI-style `RUSTC_WRAPPER=""`).
- The pinned store is bounded by `NSESSION_BUILD_CACHE_SIZE` (default `10G`); sccache
  evicts LRU entries. The wrapper does not raise the cap automatically.
- To stop only this project's daemon, use the socket printed by `build-cache-status`:
  `SCCACHE_SERVER_UDS=<socket> SCCACHE_DIR=<store>/artifacts SCCACHE_CONF=<config> <tool>
  --stop-server`. Never stop or reset the machine-wide sccache daemon.
- The store can be removed manually only after that daemon is stopped. The wrapper never
  deletes private targets, seed data or other caches.
- Scope identity is versioned (`nession-build-cache-scope-v2`); a future identity change
  must use a new store generation rather than rewriting an active cache.
