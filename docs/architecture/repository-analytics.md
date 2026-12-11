# Repository analytics facts, cache and daily records

Repository analytics is a deterministic Git-CAS fact pipeline, not a periodic
working-tree scan. Git commits, trees and blobs are the source facts; the Fact
Store is a disposable acceleration layer; the Metrics Store remains the only
owner of published daily records.

Executable owners live in `scripts/repository-analytics/`:

- `inventory.mjs`, `history.mjs`, `semantic-flow.mjs`, `stock-engine.mjs` —
  bounded Git reads, first-parent day resolution, flow hunks and incremental
  stock;
- `semantic.mjs`, `line-map.mjs` — path/line classification and the compact
  one-byte-per-line map;
- `fact-resolver.mjs`, `fact-store.mjs`, `parser-worker.mjs` — the one fact
  resolution path and its rebuildable cache;
- `pipeline.mjs` — production wiring for inventory, semantic and flow;
- `snapshot.mjs`, `record.mjs`, `series.mjs` — canonical daily payloads and
  their public projection;
- `benchmark.mjs`, `benchmark-scenario.mjs`, `benchmark-plan.mjs` — isolated
  resource and determinism evidence.

## Fact layers

1. **Physical** (`physical_facts`) — blob identity, byte length, encoding,
   line/blank counts and bounded header signals. Never source text.
2. **Syntax** (`syntax_facts`) — a compact line map plus parser status and
   diagnostics, keyed by the physical fact, language and parser bundle digest.
   Unsupported languages persist a null-parser map under a dedicated
   `none` language so flow can reuse it without reading the blob again.
3. **Path** (`path_facts`) — path classification keyed by physical fact, raw
   path identity, mode and the semantic rule generation. A rename therefore
   recomputes the path layer without touching syntax.

Every key is a canonical-JSON SHA-256 over its format version, layer, object
identity, policy/parser/rule digests. A row with an unknown format, bad
checksum, missing required field or corrupt payload is deleted and recomputed
as a cache miss; a transient parser failure is never cached as success. The
store never contains raw source, credentials or worktree state.

`createFactResolver` checks the store before deciding to read a blob. Inventory,
stock and flow consume the same physical/syntax/path facts; only misses read
blobs, in bounded `cat-file --batch` chunks sized by declared blob bytes.
Syntax analysis runs in a fresh child process per bounded batch (single
worker, no AST crossing the boundary), so native grammar memory is released at
a file boundary and the parent never accumulates a second AST.

## Stock and flow

The stock engine starts from a full snapshot (the oracle) and applies raw tree
deltas between successive day-end commits through a path index, reversible
counters and directory ancestor references. It must reconcile with a fresh full
snapshot; a non-ancestor or invalid chain rebuilds instead of inventing churn.
Flow is a separate first-parent owner: it resolves the old/new facts for raw
changes, aligns Git hunks to the compact line maps and counts additions,
deletions and classification migrations. Stock deltas never replace flow.

## Versioning

A semantic-rule, line-map or grammar change moves at least one versioned
identity, so old facts and records become unreachable rather than silently
mixed. The current production series is `semantic-history-preview-v2`
(`semantic-preview-v2` + `line-map-v1`); the physical-only inventory series
remains `inventory-history-preview-v1`. Record validation binds the series,
semantic identity, parser versions and payload digest.

## Publication boundary

`collectRange` writes only local previews. `reconcile.mjs` prepares bounded
missing closed days from pinned Git objects; `stage.mjs` validates complete
batches before the trusted main Metrics workflow writes the orphan Store
through its existing CAS/receipt path. Pages reads only the versioned public
projection and its pinned digest. Repository analytics never publishes raw
prompts, paths from an untrusted source or fabricated missing days.

## Resource contract

`benchmark.mjs` runs each scenario in a fresh process with an explicit Fact
Store lifecycle and samples the whole process tree (scenario, Git children and
parser workers), reporting simultaneous tree RSS separately from a single
process `maxRSS`. Hard budgets are 1 GiB process-tree peak and 5 minutes for a
cold single day; 15 s cold full semantic, 1 s warm stock and 30 s warm day are
optimization targets. The fixed scenario list, date batching and budget
verdicts are owned by `benchmark-plan.mjs`; a hard-budget breach fails closed
and must never be reported as a relaxed pass.

The ordinary Metrics reconciliation consumes pinned Git objects and prepares only missing closed-day records. Native grammar fixtures and the isolated benchmark run in the existing impacted Quality validation path (benchmark on relevant main pushes), not on every scheduled Metrics tick. The benchmark retains its hard budgets and artifact evidence.
