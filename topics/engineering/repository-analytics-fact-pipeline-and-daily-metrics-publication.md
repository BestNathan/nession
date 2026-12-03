---
title: "Repository analytics fact pipeline and daily metrics publication"
description: "Git-CAS physical/syntax/path facts, a rebuildable SQLite cache, incremental stock plus first-parent flow, versioned daily records and the trusted main-only Metrics publication boundary"
topic: engineering
categories: ["architecture", "metrics", "git", "cache", "pages", "workflow"]
status: candidate
created_at: 2026-12-03T05:40:00Z
updated_at: 2026-12-03T06:30:00Z
sources: ["https://github.com/BestNathan/nession/blob/fb631da127520d9303cfb65799dec647c591f610/docs/architecture/repository-analytics.md", "https://github.com/BestNathan/nession/blob/fb631da127520d9303cfb65799dec647c591f610/scripts/repository-analytics/fact-resolver.mjs", "https://github.com/BestNathan/nession/blob/fb631da127520d9303cfb65799dec647c591f610/scripts/repository-analytics/fact-store.mjs", "https://github.com/BestNathan/nession/blob/fb631da127520d9303cfb65799dec647c591f610/scripts/repository-analytics/stock-engine.mjs", "https://github.com/BestNathan/nession/blob/fb631da127520d9303cfb65799dec647c591f610/scripts/repository-analytics/benchmark.mjs", "https://github.com/BestNathan/nession/blob/fb631da127520d9303cfb65799dec647c591f610/scripts/repository-analytics/verify-real.mjs", "https://github.com/BestNathan/nession/issues/4867", "https://github.com/BestNathan/nession/pull/4894", "https://github.com/BestNathan/nession/pull/4916"]
---

# Repository analytics fact pipeline and daily metrics publication

## Decision

Repository analytics is a deterministic Git-CAS fact pipeline, not a periodic
working-tree scan. Git commits, trees and blobs are the source facts; a local
SQLite Fact Store is a disposable acceleration layer; the Metrics Store remains
the only owner of published daily records. The implementation lives in
`scripts/repository-analytics/` and is documented by
`docs/architecture/repository-analytics.md`.

Facts have three layers. **Physical** facts hold blob identity, byte length,
encoding, line/blank counts and bounded header signals. **Syntax** facts hold a
compact path-independent line map keyed by the physical fact, language and
parser-bundle digest. **Path** facts hold classification keyed by the physical
fact, raw path identity, mode and semantic rule generation. Every key is a
canonical-JSON SHA-256 over its format version, layer, object identity and
policy/parser/rule digests. A corrupt, stale or schema-invalid row is deleted
and recomputed as a miss; a transient parser failure is never cached as
success. The store never contains raw source, credentials or worktree state.

Resolution checks the store before deciding to read a blob. Inventory, stock and
flow consume the same physical/syntax/path facts; only misses read blobs, in
bounded `cat-file --batch` chunks sized by declared blob bytes. Syntax analysis
runs in a fresh child process per bounded batch (one worker, no AST crossing the
boundary), so native grammar memory is released at a file boundary. Unsupported
languages persist a null-parser line map under a dedicated `none` language so
flow can reuse it without reading the blob again.

## Stock and flow

The stock engine starts from a full snapshot (the oracle) and applies raw tree
deltas between successive day-end commits through a path index, reversible
counters and directory ancestor references. A non-ancestor or invalid chain
rebuilds instead of inventing churn; incremental results must match a fresh
full snapshot. Flow is a separate first-parent owner: it resolves the old/new
facts for raw changes, aligns Git hunks to the compact line maps and counts
additions, deletions and classification migrations. Stock deltas never replace
flow.

## Versioning and publication

A semantic-rule, line-map or grammar change moves at least one versioned
identity, so old facts and records become unreachable rather than silently
mixed. The current semantic series is `semantic-history-preview-v2`
(`semantic-preview-v2` + `line-map-v1`); the physical-only inventory series
remains `inventory-history-preview-v1`. `collectRange` writes only local
previews. `reconcile.mjs` prepares bounded missing closed days from pinned Git
objects; `stage.mjs` validates complete batches before the trusted main Metrics
workflow writes the orphan Store through its existing CAS/receipt path. Pages
reads only the versioned public projection and its pinned digest. A feature PR
or another untrusted source never gains direct Store write authority.

## Resource evidence

`benchmark.mjs` runs each scenario in a fresh process with an explicit Fact
Store lifecycle and samples the whole process tree (scenario, Git children and
parser workers), reporting simultaneous tree RSS separately from a single
process `maxRSS`. On fixed main SHA
`0579a3613f8a967cb64fea839d816f32192582e1`, the warm persistent cache reduced a
full stock pass to 359 ms with zero blob reads and zero parser calls; a warm
single day took 2.5 s; cold full semantic collection took 27.8 s and 766 MiB
process-tree peak RSS; a 90-day backfill in thirteen 7-day batches stayed at
695 MiB per batch. The 15 s cold-full target was missed and remains an explicit
optimization target, not a relaxed budget. Hard budgets are 1 GiB process-tree
peak and 5 minutes for a cold single day. The sanitized report set is committed
at `docs/engineering/receipts/4867-repository-analytics-evidence.md`, and the
analyzed code was accepted as SC-02/SC-03/SC-05 Pass in Acceptance run
47048074540 at `9ebd1ec5135d0fe852fb83190ab58c080e267b9d`.

## Limits

The Fact Store is not a publication authorization source; a trusted main writer
revalidates records and exact Git bytes before publishing. Missing or partial
days remain explicit null/partial states rather than fabricated history, and a
semantic identity change invalidates old facts and records together. The
scheduled main-only publisher and the public Pages digest readback remain
separate runtime facts: this article can be candidate until those runs are
witnessed.

## Related knowledge

- [Nession public Pages source publication and orphan-branch signals](../workflows/nession-public-pages-source-publication-and-orphan-branch-signals.md) — trusted main Pages build, anonymous readback and orphan-branch signal boundaries.
- [Nession GitHub Actions workflow domains and trust boundaries](../workflows/nession-github-actions-workflow-domains-and-trust-boundaries.md) — workflow ownership and privilege routing.
- [Nession instruction architecture and knowledge ownership](nession-instruction-architecture-and-knowledge-ownership.md) — current code/Gates and owner decisions outrank this article.
