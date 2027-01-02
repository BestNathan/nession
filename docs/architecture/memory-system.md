# Nession Memory System Architecture (P0 / P1)

> **Upstream:** Parent [`#5859`](https://github.com/BestNathan/nession/issues/5859) (`SC-01..SC-05`, `SCN-08` specification artifact) ·
> Child P0 [`#5860`](https://github.com/BestNathan/nession/issues/5860) (merged via PR `#5868`, commit `d2c032a2401e313c114c1b91a8172d6f909d6774`) ·
> Child P1 [`#5861`](https://github.com/BestNathan/nession/issues/5861) (merged via PR `#5876`, commit `6ae658a17c`) ·
> Reused foundations: [`#5709`](https://github.com/BestNathan/nession/issues/5709) ([coding-agent.md](coding-agent.md)), `#5689`, `#5416`, `#5094`, `#5707`

> [!IMPORTANT]
> **Scope notice:** This document is the canonical offline technical architecture for the Nession Memory System (`SC-01..SC-05`), anchored to merged `crates/nession-memory` code on `main`. It authorizes **no** production deployment, credential provisioning, private repository creation, or historical conversation upload. **`SC-06`**, live remote sync, isolated private canary repository provisioning (Open Verification Item #5), and P1 extraction governance (Open Verification Item #6) remain **Pending** and gated. `ai:enabled` remains off.

Nession's Memory System provides durable, lossless-by-default, incremental multi-provider conversation archiving (**P0**) and tiered, versioned, provenance-backed structured long-term Memory (**P1**) across devices and compute nodes without mutating `BestNathan/nession`, forking provider transcript schemas, or coupling Nession to paid object storage.

---

## 1. Single-Owner Architecture Boundary (`SC-01`)

### 1.1 Single-owner responsibility matrix

| Component | Owns | Must NOT |
| --- | --- | --- |
| [`crates/nession-coding-agent`](../../crates/nession-coding-agent/src/lib.rs) (`#5709`) | Canonical conversation/message read model and pagination/coverage contracts: `ConversationRef`, `HistoryScope`, `SnapshotWatermark`, `RetentionBoundary`, `Coverage`, `ProjectionFilter`, `Completeness`, and `MessageRecord`. | Implement storage adapters, push to Git repositories, or duplicate Memory schemas. |
| Provider crates (`nession-claude-code`, `nession-codex`, `nession-agy`) | Provider-native transcript discovery, identity validation, and read containment. Specifically: [`crates/nession-codex/src/history.rs`](../../crates/nession-codex/src/history.rs) reads both plain `.jsonl` and zstd-compressed `.jsonl.zst` rollouts via `RolloutReader::{Plain, Zstd}` under `openat` + `O_NOFOLLOW` + UID verification; [`crates/nession-agy/src/security.rs`](../../crates/nession-agy/src/security.rs) owns `is_full_conversation_id`, `FORBIDDEN_CREDENTIAL_FILENAMES`, and `is_forbidden_credential_path`; `nession-claude-code` owns read-only Auto Memory and session transcript rules. | Upload transcripts, manage Memory repositories, or infer Git attribution from encoded directory names. |
| [`crates/nession-memory`](../../crates/nession-memory/src/lib.rs) | Single canonical owner of Memory P0/P1 contracts and engines: multi-provider discovery (`discovery.rs`: `discover_claude`, `discover_codex`, `discover_agy`), opt-in attribution (`config.rs`: `MemorySyncConfig`, `AttributionPolicy`, `ExclusionReason`), SQLite WAL checkpoints (`checkpoint.rs`: `CheckpointStore`, `CheckpointRecord`, `classify_source_delta`, `SourceDelta`), fail-closed redaction (`redaction.rs`: `RedactionGate`, `is_denied_credential_path`, `SecretKind`), immutable segmentation (`segmenter.rs`: `seal_delta_segments`, `SealedSegment`), pluggable storage adapters (`adapter/mod.rs`: `MemoryStorageAdapter`, `SegmentCompression`; `GitHubRepoAdapter`, `LocalCasAdapter`, `S3CompatibleAdapter`), abstract credentials (`credentials.rs`: `MemoryCredentialProvider`, `NoopLocalCredentialProvider`), rolling shard catalog (`shard.rs`: `ShardCatalog`, `ShardRolloverPolicy`), P1 record schema (`record.rs`: `MemoryRecord`, `MemoryKind`, `MemoryScope`, `MemoryStatus`, `MemoryProvenance`, `RecordRange`, `RetractionMetadata`), branch store and conflict/retraction state machine (`store.rs`: `CuratedMemoryStore`, `MemoryBranchLayout`, `verify_provenance_anchors`, `PhysicalPurgeReceipt`), tiered retrieval (`retrieval.rs`: `TieredRetriever`, `TieredRetrievalPolicy`, `ShardAdapterRegistry`, `ConversationCoverageState`), and offline SQLite FTS5 (`fts.rs`: `LocalMemoryFtsIndex`, `FtsSearchQuery`, `FtsRebuildReport`). | Fork `#5709` transcript parser schemas, leak raw credentials, or mutate `BestNathan/nession`. |
| [`crates/nession-agent`](../../crates/nession-agent/Cargo.toml) | Local runtime host linking `nession-memory`: discovery scheduler, active-time watcher, SQLite WAL checkpoint store (`$NESSION_HOME/agent/memory/`), redaction + immutable segment writer, hourly batch push to `refs/memory/nodes/<agent_id>`, and local SQLite FTS5 derived index. | Push directly to `BestNathan/nession` or silently upload unredacted/unscoped directories. |
| `crates/nession-server` | Per-Project Memory policy and opt-in configuration, shard catalog registry, cross-node sync status observability, and retrieval routing. Agent direct-push to `refs/memory/nodes/<agent_id>` is primary; Server is **not** a bulk transcript traffic relay. | Store raw provider credentials or bypass Agent read authorization. |

### 1.2 No duplicate transcript schemas and zero mutation of `BestNathan/nession`

`crates/nession-memory` reuses `#5709` types directly instead of defining a parallel transcript schema:

- [`CanonicalConversationIdentity`](../../crates/nession-memory/src/identity.rs) converts bidirectionally with `nession_coding_agent::ConversationRef` via `from_conversation_ref()` and `to_conversation_ref()`, embedding `HistoryScope`.
- [`ConversationManifest`](../../crates/nession-memory/src/identity.rs) embeds `nession_coding_agent::read_model::Coverage`, `read_pagination::SnapshotWatermark`, and `read_pagination::RetentionBoundary`.
- [`discovery.rs`](../../crates/nession-memory/src/discovery.rs) reuses `nession_agy::security::is_full_conversation_id` for AGY conversation ID validation rather than duplicating UUID rules.
- [`retrieval.rs`](../../crates/nession-memory/src/retrieval.rs) emits `ConversationRef`, `Coverage`, `ProjectionFilter`, `Completeness`, and `RetentionBoundary` directly across hot, cold, absent, and pruned states.
- All Memory data writes target dedicated **private** repository/shard URLs (or local bare/CAS fixtures in offline tests). `BestNathan/nession` is never mutated by Memory sync.

### 1.3 Trust-boundary separation from existing Nession surfaces

| Surface | Requirement / Owner | Storage & Trust Boundary | Writes / Sync / Indexing |
| --- | --- | --- | --- |
| **Nession Memory System** | `#5859` / `#5860` / `#5861` (`crates/nession-memory`) | Dedicated private `<owner>/nession-memory` repo plus rolling private `<owner>/nession-memory-raw-YYYYH1/H2` shard repos (or optional local CAS / S3). | Incremental P0 raw JSONL archive, P1 versioned Markdown records, SQLite WAL checkpoints, offline SQLite FTS5. |
| **Claude Code Auto Memory** | `#2689` / `#2742` ([claude-code-memory.md](claude-code-memory.md)) | Read-only view of the current Session's local `~/.claude/projects/<key>/memory` directory. | **Read-only.** Explicitly excludes writes, synchronization, index stores, and a separate Memory application. |
| **Public Project Knowledge Ledger** | `#2325` / `#3156` ([knowledge-ledger.md](../engineering/knowledge-ledger.md)) | Public engineering knowledge on `BestNathan/nession` orphan branch `refs/heads/knowledge` protected by dual rulesets and isolated `KNOWLEDGE_PUBLISHER_APP_ID`. | Public-safe curated engineering docs only. Must never receive private prompts, raw transcripts, or credentials. |

Defense-in-depth enforcement: [`MemoryBranchLayout::validate_isolation()`](../../crates/nession-memory/src/store.rs) rejects any `main_dir`, `staging_dir`, or `archive_dir` whose final path component is `knowledge` (case-insensitive) with `MemoryError::BranchPolicyViolation`.

---

## 2. P0 & P1 Data Contracts and Capacity Budgets (`SC-02`)

### 2.1 Canonical identity and multi-provider discovery parity

Every conversation is addressed by [`CanonicalConversationIdentity`](../../crates/nession-memory/src/identity.rs):

```text
(provider_id, storage_scope_id, conversation_id)
```

- Each component rejects empty values, traversal segments (`.` / `..`), `/`, `\`, and NUL bytes.
- `fanout_prefix()` emits a deterministic 2-hex-char SHA-256 prefix of `conversation_id` (`<= 256` buckets), bounding directory fanout.
- `storage_path_prefix(year, month)` formats `YYYY/MM/<provider_id>/<fanout_2hex>/<conversation_id>`.
- `scope_key_hash()` hashes `provider_id \0 storage_scope_id \0 conversation_id` with SHA-256 for flat CAS/tombstone addressing.
- [`LineageMetadata`](../../crates/nession-memory/src/identity.rs) preserves `TranscriptRole` (`primary`, `sidechain`, `subthread`), `parent_conversation_id`, `spawner_conversation_id`, `cwd`, and `git_origin_url`.

Provider parity and measured edge cases handled in [`crates/nession-memory/src/discovery.rs`](../../crates/nession-memory/src/discovery.rs):

| Provider | Function | Implemented Parity & Edge Cases |
| --- | --- | --- |
| Claude Code | `discover_claude` | Scans primary `<id>.jsonl` and sidechain `subagents/agent-*.jsonl` (`TranscriptRole::Sidechain` with parent/spawner lineage). `probe_claude_jsonl` resolves `cwd` strictly from JSONL record contents (never from encoded directory names; 3 mismatches measured in audit). Emits [`PruningGapMarker`](../../crates/nession-memory/src/identity.rs) for sessions referenced in `history.jsonl` or `known_binding_ids` whose backing file was purged (measured: 371/412 = 90.0% purged by default 30-day cleanup). |
| Codex | `discover_codex` + [`crates/nession-codex/src/history.rs`](../../crates/nession-codex/src/history.rs) | Walks `sessions/` and `archived_sessions/` for both `.jsonl` and `.jsonl.zst` rollouts (reconciling stale `state_5.sqlite` `.jsonl` pointers to `.jsonl.zst` files on disk; 117/142 measured). Opens `state_5.sqlite` strictly read-only (`SQLITE_OPEN_READ_ONLY \| SQLITE_OPEN_NO_MUTEX`) to read `thread_spawn_edges` (`TranscriptRole::Subthread`) and `threads.git_origin_url` / `cwd`. |
| AGY | `discover_agy` | Scans `<agy_root>/brain/<id>/`, validates full IDs with `is_full_conversation_id`, prefers `transcript_full.jsonl` over `transcript.jsonl`, skips and counts `logs/chunks/*`, `conversations/*.db`/`.sqlite`, and desktop `AgyDesktopSummaryRow` entries with zero physical overlap. Preserves `parent_conversation_id` / `spawner_conversation_id` and records 0-step conversations as `DiscoveryStatus::EmptyNoTranscript`. |

Cross-day activity discovery uses file `mtime` (`modified_since`) plus bounded head probes rather than scanning only "today's directory", capturing multi-day resumed conversations across midnight and month boundaries.

### 2.2 Incremental checkpointing (`SyncCheckpoint` / `CheckpointRecord`)

[`CheckpointStore`](../../crates/nession-memory/src/checkpoint.rs) persists local sync state in SQLite with `PRAGMA journal_mode = WAL`, `PRAGMA synchronous = FULL`, and `PRAGMA busy_timeout = 5000` across two tables:

- `conversation_checkpoints`: keyed by `(provider_id, storage_scope_id, conversation_id)`, storing `CheckpointRecord { identity, source_generation, byte_offset, prefix_sha256, line_count, last_activity_at, last_segment_seq, last_segment_sha256, status }`.
- `sealed_segments`: keyed by `(provider_id, storage_scope_id, conversation_id, source_generation, segment_seq)`, storing `segment_sha256`, `logical_bytes`, `line_count`, `byte_start`, `byte_end`, `confirmed_remote`, and `created_at`.

`CheckpointStatus` values: `active`, `synced`, `uploading`, `rewritten`, `empty_no_transcript`, `pruning_gap`, `blocked_redaction`.

Change classification in `classify_source_delta()`:

- `SourceDelta::Initial { generation: 1 }` — no prior checkpoint.
- `SourceDelta::Unchanged { generation }` — exact `prefix_sha256` matches and byte length equals `byte_offset`.
- `SourceDelta::Appended { generation, start_offset }` — exact `prefix_sha256` matches and new complete bytes follow `start_offset`.
- `SourceDelta::Rewritten { previous_generation, new_generation }` — file truncation or `prefix_sha256` mismatch (e.g., rewrite or compaction) opens `source_generation + 1` without mutating prior sealed segments.

`complete_newline_prefix()` in [`segmenter.rs`](../../crates/nession-memory/src/segmenter.rs) strips any incomplete trailing line (bytes after the final `\n`) so partially flushed records are never sealed. During upload, [`MemorySyncCoordinator::run_cycle()`](../../crates/nession-memory/src/sync.rs) records each sealed segment locally before upload, marks `confirmed_remote = 1` and updates the checkpoint to `CheckpointStatus::Uploading` immediately after each confirmed segment, and skips already-confirmed segments (`segments_skipped_resumed`) when resuming after a crash or mid-upload failure.

### 2.3 Immutable `<= 16 MiB` segmentation, lossless defaults, and idempotency

- **Segment size cap:** `DEFAULT_SEGMENT_MAX_BYTES = 16 * 1024 * 1024` (16 MiB uncompressed) in [`config.rs`](../../crates/nession-memory/src/config.rs), enforced in `seal_delta_segments()` ([`segmenter.rs`](../../crates/nession-memory/src/segmenter.rs)) with `MemoryError::SegmentSizeExceeded`. This eliminates GitHub's 50 MiB warn / 100 MiB `GH001` hard reject (already breached by a measured 294.95 MiB Claude file and 57.53 MiB Codex file).
- **Lossless by default:** `MemorySyncConfig::default()` sets `strip_telemetry = false` and `strip_encrypted_content = false` (recorded per manifest in `LosslessPolicySnapshot`), retaining Claude `api-request*` and Codex `item_completed` / `encrypted_content` verbatim unless explicitly opted in. Mandatory fail-closed secret redaction still runs before sealing.
- **Idempotency key:** [`SegmentIdempotencyKey`](../../crates/nession-memory/src/identity.rs) `(identity, source_generation, segment_seq, segment_sha256)` maps to `YYYY/MM/<provider_id>/<fanout_2hex>/<conversation_id>/gen-<generation>/seg-NNNN.jsonl`, accompanied by `.../manifest.json` (`ConversationManifest`).
- **Conflict vs replay:** Re-uploading the exact same `segment_sha256` returns `PutOutcome::AlreadyExists`; attempting to write a different digest at an existing `(identity, source_generation, segment_seq)` fails closed with `MemoryError::ImmutableSegmentConflict`.

### 2.4 `MemoryStorageAdapter` and adapter-owned compression policy

[`MemoryStorageAdapter`](../../crates/nession-memory/src/adapter/mod.rs) defines the single pluggable backend trait (`capabilities`, `put_segment`, `put_manifest`, `get_segment`, `head_segment`, `list_manifests`, `put_tombstone`, `flush_batch`). Compression format is owned strictly by each adapter via `SegmentCompression`:

| Adapter | Implementation | Default Encoding | Key Properties & Integrity Check |
| --- | --- | --- | --- |
| `GitHubRepoAdapter` (default, zero paid storage) | [`adapter/github_repo.rs`](../../crates/nession-memory/src/adapter/github_repo.rs) | `SegmentCompression::Identity` (`"identity"`) | Stores uncompressed readable `.jsonl` inside Git trees using bare Git plumbing (`read-tree`/`update-index`/`write-tree`/`commit-tree`) with zero 2× working-tree overhead. Git packfile (`zlib-6`) compresses storage and transport (~4.10× measured). Verifies `locator.expected_sha256` on `get_segment()`. |
| `LocalCasAdapter` | [`adapter/local_cas.rs`](../../crates/nession-memory/src/adapter/local_cas.rs) | `SegmentCompression::Zstd { level: 3 }` (optional `compact_segment()` to level 19) | Content-addressed `blobs/<sha[:2]>/<sha>.jsonl.zst` plus `segments/*.idx.json`. Decompresses and verifies exact logical SHA-256 on `get_segment()` against both index and `locator.expected_sha256`. |
| `S3CompatibleAdapter` (disabled by default) | [`adapter/s3.rs`](../../crates/nession-memory/src/adapter/s3.rs) | `SegmentCompression::Zstd { level: 3 }` | `S3AdapterConfig::enabled` defaults to `false`. Uses conditional `PUT` (`If-None-Match: *`), AWS SigV4 signing via `MemoryCredentialProvider`, `x-amz-meta-logical-sha256`, optional client-side AES-256-GCM AEAD envelope (`NMA1` magic + 12-byte nonce + ciphertext), and loopback `no_proxy()` handling. Verifies decoded logical SHA-256 against both metadata header and `locator.expected_sha256`. |

### 2.5 P1 structured Memory record contract and conflict state machine

Curated durable records are modeled by [`MemoryRecord`](../../crates/nession-memory/src/record.rs) (`MEMORY_RECORD_SCHEMA_VERSION = 1`) and serialized deterministically as YAML-frontmatter Markdown.

- **File-size caps on `main`:** `CURATED_FILE_MAX_BYTES = 350 * 1024` (358,400 bytes; enforced strictly as `len < CURATED_FILE_MAX_BYTES`, rejecting oversized files with `MemoryError::CuratedFileTooLarge` to stay within GitHub Blackbird's 350 KiB limit). Target size range: `CURATED_FILE_TARGET_MIN_BYTES = 2 * 1024` to `CURATED_FILE_TARGET_MAX_BYTES = 50 * 1024`.
- **Six first-class `MemoryKind` values:**

| Kind | Semantic Purpose |
| --- | --- |
| `fact` | Verified project, environment, or system facts. |
| `preference` | Explicit user workflow, coding, communication, or architecture preferences. |
| `technical_decision` | Durable decisions with rationale, rejected alternatives, and revisit triggers. |
| `domain_knowledge` | Business, protocol, or subsystem invariants and mental models. |
| `concept` | Canonical terminology and entity definitions. |
| `experience` | Lessons learned, incidents, root causes, and repeatable playbooks. |

- **Three `MemoryScope` values:** `project` (requires `project_id`), `user` (optional `project_id`), `global` (must omit `project_id`).
- **Mandatory `provenance[]`:** Every record promoted to `main` must carry at least one [`MemoryProvenance`](../../crates/nession-memory/src/record.rs) entry (`conversation_identity`, `source_generation >= 1`, `segment_seq`, `record_range: RecordRange { start_line >= 1, end_line >= start_line }`, 64-char lowercase hex `source_sha256`, `extracted_at`, non-empty `extractor_version`, finite `confidence` in `0.0..=1.0`, optional `year`, `month`, `shard_name`). `render_and_validate_for_branch(MemoryBranch::Main, ...)` rejects empty `provenance[]`; [`verify_provenance_anchors()`](../../crates/nession-memory/src/store.rs) confirms each referenced P0 segment exists (`head_segment()`) with an exact `source_sha256` match.
- **Four-state `MemoryStatus` conflict & lifecycle state machine** ([`CuratedMemoryStore`](../../crates/nession-memory/src/store.rs)):

```mermaid
stateDiagram-v2
    [*] --> staging: stage_candidate()
    staging --> active: promote_to_main() [no competing claim]
    active --> active: promote_to_main() [identical content -> Unchanged]
    active --> contested: promote_to_main() [competing (claim_key, scope, project_id)]
    contested --> active: resolve_conflict() [new memory_id, version = max + 1]
    active --> superseded: resolve_conflict() [prior archived to archive/]
    contested --> superseded: resolve_conflict() [prior archived to archive/]
    active --> retracted: retract_record() [RetractionMetadata + tombstone]
    contested --> retracted: retract_record() [RetractionMetadata + tombstone]
    superseded --> retracted: retract_record() [RetractionMetadata + tombstone]
    retracted --> [*]: physical_purge_record() [archive/purges/<id>.json]
```

- `promote_to_main()` never silently overwrites a competing claim sharing `(claim_key, scope, project_id)`. It transitions both existing and incoming records to `contested`, populates bidirectional `conflicts_with[]` links, and writes a review proposal to `staging/conflicts/<claim_sha12>-<memory_id>.md`.
- `resolve_conflict()` creates a new `active` record at `version = max + 1` with `supersedes` and `superseded_ids`, marks all prior versions `superseded` on `main`, and writes snapshots to `archive/<kind>/<scope>/<memory_id>-v<version>.md`.
- `retract_record()` sets `status: retracted`, attaches `RetractionMetadata` (`retracted_at`, `reason`, `retracted_by`, `purge_scheduled_at`, `physical_purge_required: true`), clears `conflicts_with`, optionally scrubs `body_md`, and writes tombstones to both `main` and `archive`.

### 2.6 Capacity budgets: measured vs estimated

All figures below strictly separate **measured** empirical audit data (`2026-12-31 23:00 CST` / `2026-12-31T15:00:00Z`) from **estimated** growth and traffic projections (anchored to `#5859`).

#### Measured empirical baseline (2026-12-31 read-only audit)

- **Scope:** Local read-only aggregation scripts and authorized Nession MCP list metadata (zero raw conversation text sent to models, zero credentials read, zero repo writes).
- **Node coverage:**
  - **HS Mac (`nathan-hs-mac.local`, primary):** full disk + SQLite (`?mode=ro`) + streaming compression measurement.
  - **openclaw (Linux amd64):** MCP list metadata only — 10 Claude Nession conversations (`2026-11-14..2026-11-25`, 0 overlap with HS Mac), 0 AGY, 0 Codex (byte/event counts unavailable via list API).
  - **k8s-agent (Linux amd64):** MCP list metadata only — 17 Claude Nession conversations (`2026-11-15..2026-11-27`, 0 overlap), 0 AGY, 0 Codex (byte/event counts unavailable via list API).
  - **Nathans-MacBook-Pro (macOS amd64):** 0 Nession conversations across 7 Claude / 8 Codex / 28 AGY (AGY returned `completeness=partial`).
  - **Uncovered:** offline/destroyed nodes, ephemeral CI runners/sandboxes, unattributed `$HOME` directories.
- **Deduplication & exclusions:** Excluded 17 ephemeral `/tmp` smoke/E2E tests (0.56 MiB logical), 1 `~/.nession` config conversation (0.008 MiB logical), other repos, and unattributed `$HOME` sessions. AGY Desktop (`~/.gemini/antigravity`) synced 198 summary DB entries with 0 physical overlap and 0 Nession conversations.

| Metric (**Measured**) | Claude Code | AGY (`antigravity-cli`) | Codex | Total (HS Mac) |
| --- | ---: | ---: | ---: | ---: |
| Conversations (root / child) | 44 primary (+17 sidechain) | 165 (146 root + 19 child; 1 empty) | 142 (59 root + 83 child) | **351** (249 root) |
| Logical transcript files | 61 | 164 | 142 (25 `.jsonl` + 117 `.jsonl.zst`) | **367** |
| Logical JSONL (uncompressed) | 1,129.97 MiB (1,184,861,364 B) | 299.63 MiB (314,186,029 B) | 846.79 MiB (887,926,060 B) | **2,276.40 MiB (2.22 GiB)** |
| Native physical footprint (non-overlapping) | 1,193.48 MiB (2,275 files) | 4,363.17 MiB (67,233 files; 14.56×) | ~687.80 MiB (365.07 MiB rollouts + DB shares) | **~6,244.45 MiB (~6.10 GiB)** |
| Per-conv MiB (mean / median / P90 / P95 / P99 / max) | 24.54 / 14.81 / 43.00 / 70.64 / 202.74 / **294.95** *(bundle 299.27)* | 1.82 / 1.14 / 3.71 / 5.32 / 7.62 / 16.72 | 5.96 / 1.65 / 17.86 / 25.28 / 39.50 / **57.53** *(bundle 69.48)* | — |
| Oversized files (≥50 MiB / ≥100 MiB) | 3 / 1 | 0 / 0 | 1 / 0 | **4 / 1** |
| JSONL lines / tool calls / tool results | 467,220 / 50,928 / 50,930 | 107,270 / 58,915 / 58,900 | 380,444 / 50,267 / 50,665 | **954,934 / 160,110 / 160,495** |
| User / assistant / thinking events | 1,538 / 100,723 / 44,909 | 853 / 38,293 / 13,744 | 1,007 / 4,319 / 39,723 | **3,398 / 143,335 / 98,376** |
| Disk span (UTC) & active days | `2026-11-26..12-31` (35.02d / 15d) | `2026-12-01..12-31` (30.04d / 21d) | `2026-09-02..12-31` (119.48d / 22d) | — |
| Key bloat / gap findings | `attachment` 215.62 + `api-request*` 245.75 MiB (40.8%); **371/412 (90.0%)** in `history.jsonl` purged by 30d cleanup | `conversations/*.db` 2,181.88 + `chunks/*` 477.98 + `transcript.jsonl` 178.35 + `steps/` 554.68 + `tasks/` 411.66 + `scratch/` 216.55 MiB | `item_completed` 265.36 MiB (31.3%); incompressible `encrypted_content` **201.07 MiB (23.7%)**; 117/142 already `.jsonl.zst` | `~/.nession/agent/agy-bindings`: 125.94 MiB |

**Active vs historical distribution (relative to `2026-12-31 23:00 CST`, Measured):**
- Live (active Nession binding): 5 AGY convs, 13.22 MiB (0.6%).
- Hot (`<= 7d`): 94 convs, 221.37 MiB (9.7%) → **Total `<= 7d` = 234.59 MiB (10.3%)**.
- Warm (`8–30d`): 170 convs, 1,783.16 MiB (78.3%).
- Cool (`31–90d`): 11 convs, 119.85 MiB (5.3%).
- Cold (`> 90d`): 71 convs, 138.80 MiB (6.1%).

**Full-corpus streaming compression benchmark (Measured, 100% of HS Mac Nession Core logical JSONL):**

| Corpus | Raw (MiB) | Single-blob Git `zlib-6` | Solid `gzip-6` | Single-file `zstd-3` | Solid `zstd-3` | Solid `zstd-19` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Claude Code | 1,129.97 | 212.83 (5.31×) | 212.79 (5.31×) | 132.18 (8.55×) | 131.80 (8.57×) | 73.49 (15.38×) |
| AGY | 299.67 | 63.61 (4.71×) | 63.49 (4.72×) | 52.30 (5.73×) | 51.13 (5.86×) | 33.58 (8.92×) |
| Codex | 846.79 | 278.29 (3.04×) | 278.31 (3.04×) | 242.59 (3.49×) | 239.28 (3.54×) | 215.28 (3.93×) |
| **Total logical** | **2,276.44** | **554.73 (4.10×)** | **554.60 (4.10×)** | **427.07 (5.33×)** | **422.21 (5.39×)** | **322.36 (7.06×)** |
| *(opt.)* AGY `steps/` + `tasks/` | 966.44 | — | 63.38 (15.25×) | — | 35.14 (27.50×) | 21.88 (44.17×) |
| *(opt.)* Claude `tool-results` | 29.54 | — | 3.78 (7.81×) | — | 1.88 (15.73×) | 1.23 (24.10×) |

*(AGY grew +43 KiB live during the streaming benchmark pass: 299.63 → 299.67 MiB.)*

**Measured `2026-12` single-month baseline:** 272 conversations, **2,024.38 MiB (~1.98 GiB/mo) raw** → ~487.8 MiB/mo Git `zlib-6` / ~374 MiB/mo `zstd-3` / ~280 MiB/mo `zstd-19`.

#### Estimated growth, upload traffic, and commit overhead

| Scenario (**Estimated**) | Monthly Raw | Monthly Git Pack | Annual Raw | Annual Git Pack (`zlib-6` + overhead) | Annual `zstd-3` / `zstd-19` | Time to GitHub 5 GiB Soft Cap |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| Low (AGY-dominant / stripped telemetry) | 0.8–1.0 GiB | 0.18–0.24 GiB | 9.6–12.0 GiB | 2.1–2.8 GiB | 1.5–2.0 / 1.1–1.5 GiB | ~20–28 months |
| **Baseline (2026-12 HS Mac steady state)** | **~1.98 GiB** | **~0.48–0.55 GiB** | **~23.7 GiB** | **~5.7–6.6 GiB** | **~4.4 / ~3.3 GiB** | **~8–10 months** |
| High (multi-node + Claude Nov peak + spill) | 3.5–5.5 GiB | 0.85–1.30 GiB | 42–66 GiB | 10.2–15.6 GiB | 7.2–10.8 / 5.2–8.0 GiB | ~4–6 months |

*Extrapolation error (±40%–100%):* driven by Claude 30-day truncation (Nov 2026 had 146 sessions, 4.1× Dec), ongoing Claude → AGY usage shift, heavy-tail single conversations (1 Claude session = 294.95 MiB = 26% of monthly Claude bytes), and unmeasured remote node bytes (`openclaw`, `k8s-agent`).

| Sync Strategy (**Estimated**) | Upload Traffic / Month | Commits / Year (per active node) | Git Object / Metadata Overhead |
| --- | ---: | ---: | --- |
| Naive whole-file re-upload (~6 syncs/conv) | ~6.9 GiB raw rewritten | High | Severe loose-object churn before GC |
| Per-turn commit on mutable JSONL | Very high (up to ~100× pre-GC) | ~1.7M (143k turns/mo) | Multi-GiB tree/commit bloat + ref lock collapse (**FORBIDDEN**) |
| **P0 immutable `<= 16 MiB` segments + hourly batch push (GitHub)** | **~525–585 MiB/mo** (~488 MiB `zlib-6` × 1.08–1.20× thin-pack/tree; ~17–20 MiB/day; ~0.7–1.5 MiB/push) | **2,400–4,200** (skip no-op hours) | **~18–36 MiB/yr (<0.6%)** with `YYYY/MM/<provider>/<fanout_2hex>/<id>/` fanout `<= 256` |
| **S3 / CAS `zstd-3` adapter** | **~375–400 MiB/mo** | N/A (object puts + CAS manifest) | Minimal; optional `zstd-19` cold compaction (~280 MiB/mo) |

---

## 3. Repository Topology, Rolling Shards & Dual Search (`SC-03`)

### 3.1 Private repository and branch layout

The default topology uses zero paid object storage:

- **Dedicated private repository:** `<owner>/nession-memory`, completely isolated from `BestNathan/nession`.
- **Shared object-store caveat:** Logical branches (`main`, `staging`, `archive`, `refs/memory/nodes/<agent_id>`) inside one GitHub repository share the **exact same `.git/objects` pack budget**. Moving cold segments to `archive` trims `main` checkouts and Code Search noise, **not** repository disk size.
- **Logical branch / ref roles:**

| Ref / Branch | Contents & Purpose |
| --- | --- |
| `main` (default branch) | P1 curated durable structured Memory (`memory/<kind>/<scope>/<id>.md`, strict `< 350 KiB`), `catalog/shards.json`, and compact `<= 7d` digests/manifests. |
| `staging` | Candidate extracted records (`staging/<kind>/<scope>/<id>.md`) and conflict review proposals (`staging/conflicts/<claim_sha12>-<memory_id>.md`). Never returned by default queries. |
| `archive` | Superseded/retracted snapshots (`archive/<kind>/<scope>/<id>-v<version>.md`), physical purge receipts (`archive/purges/<memory_id>.json`), and cold raw segments for low-volume projects while total packed size stays `< 3.5 GiB`. |
| `refs/memory/nodes/<agent_id>` | Lock-free per-node ingest stream eliminating cross-node `non-fast-forward` collisions across HS Mac, MBP, `openclaw`, and `k8s-agent`. |

- **Concurrency & CAS ([`adapter/github_repo.rs`](../../crates/nession-memory/src/adapter/github_repo.rs)):** `GitHubRepoAdapter::flush_batch()` pushes exclusively to `refs/memory/nodes/<agent_id>` with expected-OID CAS (`--force-with-lease=<ref>:<expected_oid>`, never blind `--force`) and bounded fetch-reconcile-retry (`max_push_retries`). A single deterministic promoter/merger (`promote_node_refs()`) combines all `refs/memory/nodes/*` trees onto a shared target ref without losing concurrent writes.
- **Hourly batch cadence ([`config.rs`](../../crates/nession-memory/src/config.rs), [`sync.rs`](../../crates/nession-memory/src/sync.rs)):** `DEFAULT_BATCH_INTERVAL_SECS = 3600` skips unelapsed intervals (`BatchOutcome::IntervalNotElapsed`) and emits zero commits/pushes on no-op cycles (`BatchOutcome::SkippedNoOp`).

### 3.2 Rolling shard strategy and sync-host disk hygiene

GitHub enforces a 50 MiB warn / 100 MiB hard single-file limit (`GH001`), a 2 GiB single-push limit, and a ~5 GiB strongly recommended repository soft cap (1 GiB ideal). [`crates/nession-memory/src/shard.rs`](../../crates/nession-memory/src/shard.rs) keeps every repository safely below the 5 GiB soft cap:

- **Naming:** `<repo_prefix>-raw-YYYYH1` / `<repo_prefix>-raw-YYYYH2` (overflow `-part2`, `-part3`, ...), defaulting to `repo_prefix = "nession-memory"`.
- **Thresholds:**
  - `DEFAULT_SHARD_SOFT_WARN_BYTES = 3 * 1024 * 1024 * 1024` (**3.0 GiB**) → `ShardAction::ContinueWithSoftWarn`.
  - `DEFAULT_SHARD_HARD_ROLLOVER_BYTES = 3_758_096_384` (**3.5 GiB**) → `ShardAction::Rollover` (seals active shard and opens next part/period).
  - `ShardCatalog::all_shards_within_hard_limit()` enforces `packed_bytes < hard_rollover_bytes` across shards.
- **Central catalog (`catalog/shards.json`):** Managed atomically via `ShardCatalog::{load_json, save_json, plan_write, record_packed_size, resolve_shards_for_date, resolve_shard_by_name}`.
- **Sync-host disk hygiene:** `GitHubRepoAdapter` uses a bare local staging repo and strips ambient `GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`, `GIT_OBJECT_DIRECTORY`, and `GIT_ALTERNATE_OBJECT_DIRECTORIES` (`GIT_CONFIG_NOSYSTEM=1`, `GIT_TERMINAL_PROMPT=0`). Reader/sync hosts MUST use bare repos, `--filter=blob:none`, or sparse-checkout to avoid the 2× local disk tax (~24 GiB/yr raw + ~6 GiB/yr pack).

### 3.3 Tiered retrieval policy

[`TieredRetriever`](../../crates/nession-memory/src/retrieval.rs) enforces progressive context disclosure:

- **Defaults (`TieredRetrievalPolicy`):** `DEFAULT_HOT_WINDOW_DAYS = 7`, `DEFAULT_MAX_HOT_BYTES = 256 * 1024` (256 KiB), `DEFAULT_MAX_HOT_TOKENS = 64_000`, `DEFAULT_MAX_CURATED_RECORDS = 50`.
- **Default query (`retrieve_default()`):** Returns **only** `active` curated Memory records from `main` plus bounded `<= 7d` hot-window conversation details (10.3% of the measured HS Mac corpus). Cold `> 7d` archive segments are **never** fetched automatically (`cold_segments_fetched == 0`); they are surfaced only as `ColdArchivePointer` entries.
- **On-demand cold fetch:** `fetch_cold_segment()` and `drill_down_provenance()` require an explicit `ColdFetchTrigger` (`ExplicitRequest { reason }` or `ProvenanceDrillDown { memory_id, provenance_index }`), resolve the target shard through [`ShardAdapterRegistry`](../../crates/nession-memory/src/retrieval.rs) backed by `catalog/shards.json`, and verify `expected_sha256`.
- **Explicit coverage states:** Every item reports `ConversationCoverageState::{Available, Absent, PrunedOrUnavailable, Filtered}` reusing `#5709` `Coverage` and `RetentionBoundary`.

### 3.4 GitHub Code Search limits vs local SQLite FTS5

| GitHub Code Search Constraint | Impact on Memory Design |
| --- | --- |
| Default branch only | Only `main` is indexed; `staging`, `archive`, and `refs/memory/nodes/*` are invisible. |
| Per-file cap: `< 350 KiB` (Blackbird) / `< 384 KiB` (legacy REST) | Raw `<= 16 MiB` JSONL segments are **never** indexed (even uncompressed); median Claude (14.81 MiB), Codex (1.65 MiB), and AGY (1.14 MiB) conversations all exceed 350 KiB. Only P1 curated Markdown (`2–50 KiB`, hard cap `< 350 KiB`) on `main` is eligible. |
| Chinese / CJK | UTF-8 literal and regex matching works without Chinese morphological/word segmentation. |
| Indexing lag & rate limits | Async indexing lag (seconds to minutes, longer after bulk pushes); REST Code Search API capped at **10 req/min** (1,000 results max). |
| **Architectural decision** | GitHub Code Search is a zero-cost **human/web fallback** over `main` curated Memory only. **Local SQLite FTS5** is the mandatory primary retrieval engine. |

[`LocalMemoryFtsIndex`](../../crates/nession-memory/src/fts.rs) implements the primary offline search engine:

- **Deterministic rebuild:** `rebuild_from_main_dir()` scans sorted `.md` files under `main/memory/`, enforces `< CURATED_FILE_MAX_BYTES` (`350 KiB`), validates schema + fail-closed redaction, rejects duplicate `memory_id`, and computes a deterministic `FtsRebuildReport.index_digest`.
- **Standalone FTS5 tables (no external-content corruption on deletion):** `memory_fts_unicode` (`tokenize='unicode61 remove_diacritics 2'`) for ASCII/Latin/digits and `memory_fts_trigram` (`tokenize='trigram'`) for `>= 3`-char CJK segments, both keyed by `rowid = memory_docs.doc_id`, plus `instr(...)` fallback for `1..=2`-char CJK terms.
- **Query semantics:** Deterministic AND intersection across mixed Chinese/English tokens, BM25 ranking, `DEFAULT_FTS_SEARCH_LIMIT = 20`, structured SQL filters (`kinds`, `scopes`, `project_id`, `updated_after`, `updated_before`), and zero GitHub API dependency. Empty `statuses` defaults strictly to `[MemoryStatus::Active]`; `MemoryStatus::Retracted` is never returned.

---

## 4. Privacy, Secret Redaction, ACLs, Tombstones & Emergency Purge (`SC-04`)

### 4.1 Credential deny-list

Before opening any source file, [`RedactionGate::ensure_source_path_allowed()`](../../crates/nession-memory/src/redaction.rs) checks `is_denied_credential_path()` (aligned with `nession_agy::security::FORBIDDEN_CREDENTIAL_FILENAMES`). Denied files include:

- Exact filenames (case-insensitive): `.credentials.json` (e.g. `~/.claude/.credentials.json`), `credentials.json`, `credentials`, `auth.json` (e.g. `~/.codex/auth.json`), `oauth_creds.json`, `application_default_credentials.json`, `token.json`, `tokens.json`, `.netrc`, `id_rsa`, `id_ed25519`, `id_ecdsa`, `id_dsa`.
- Prefix/suffix/substring matches: `antigravity-oauth-token*`, `*.token` (e.g. `~/.nession/*.token`), `*.pem`, `*.key`, `*.p12`, `*.pfx`, `*oauth_cred*`, `*secret_key*`.

Denials fail closed with `MemoryError::CredentialDenied` and increment `DiscoveryReport::skipped_credential_files` without reading file bytes.

### 4.2 Fail-closed two-phase pre-upload local redaction

Every P0 segment ([`segmenter.rs`](../../crates/nession-memory/src/segmenter.rs) `finalize_segment()`) and every P1 curated record ([`record.rs`](../../crates/nession-memory/src/record.rs) `sanitize_for_storage()` and `render_and_validate_for_branch()`) passes through [`RedactionGate::sanitize_segment()`](../../crates/nession-memory/src/redaction.rs):

1. **Deterministic replacement** across all 8 `SecretKind` categories (replacing with `[REDACTED:<KIND>]` while keeping JSONL structurally valid): `PemPrivateKey` (multiline raw and JSON-escaped), `Jwt`, `BearerToken`, `GitHubToken` (`ghp_`/`gho_`/`ghu_`/`ghs_`/`ghr_`/`github_pat_`), `AwsAccessKey` (`AKIA`/`ASIA`/`AROA`/`AIDA`), `AwsSecretKey`, `ProviderApiKey` (`sk-ant-`/`sk-proj-`/`sk-`/`AIza`/`xox[baprs]-`), and `SecretAssignment` (secret/token/password/api-key assignments).
2. **Independent post-redaction scanner** (`scan_unredacted_secret()`): verifies zero residual unredacted patterns remain.

Non-UTF-8 inputs, internal redactor errors, or any residual scanner match abort immediately with `MemoryError::FailClosedRedactorError` or `MemoryError::RedactionBlocked` — emitting zero bytes and recording only redacted category counts (never raw secret bytes). `MemoryCredential`, `S3Credential`, and `S3AdapterConfig` implement custom `Debug` formatting that masks secret fields as `[REDACTED]`.

### 4.3 Minimal-scope private repository ACLs and GitHub App selection

- **Offline credential boundary:** [`MemoryCredentialProvider`](../../crates/nession-memory/src/credentials.rs) abstracts remote Git/S3 credentials; `NoopLocalCredentialProvider` rejects `http://`, `https://`, `ssh://`, and `git@` URLs with `MemoryError::CredentialDenied` in offline local-fixture mode.
- **Owner-selected existing GitHub App** ([`#5859` comment `8270730122`](https://github.com/BestNathan/nession/issues/5859#issuecomment-8270730122) and [`#5859` comment `8272206533`](https://github.com/BestNathan/nession/issues/5859#issuecomment-8272206533)):
  - **Selected:** Reuse **`RUN_STORE_WRITER_APP_ID`** (`Contents: write` minimal-privilege data-store writer; see [run-store-governance-rollout.md](run-store-governance-rollout.md)), to be installed solely on the dedicated private `<owner>/nession-memory` repository (and rolling raw shards) when live remote sync is authorized.
  - **Avoided:** Do **not** reuse `PUBLISHER_APP_ID`, which owns code/PR/release publication authority.
  - **Strictly isolated:** **`KNOWLEDGE_PUBLISHER_APP_ID`** remains strictly scoped to the public `knowledge` orphan branch on `BestNathan/nession` (see [knowledge-writer-protection.md](../engineering/knowledge-writer-protection.md)) and must never be installed on or granted access to private Memory repositories.

### 4.4 Opt-in allowlisting and default-quiet scope

[`MemorySyncConfig`](../../crates/nession-memory/src/config.rs) defaults to `enabled = false` (`memory.sync.enabled = false`), `include_unattributed_home = false`, `include_ephemeral_tmp = false`, and `s3_enabled = false`. [`AttributionPolicy::evaluate()`](../../crates/nession-memory/src/config.rs) excludes by default with typed `ExclusionReason`:

- `EphemeralTmpPath` (`/tmp`, `/private/tmp`, `/var/tmp`)
- `NessionConfigDir` (`~/.nession` and any `.nession` path component)
- `UnattributedHomeDir` (exact `$HOME` match)
- `MissingAttribution` (neither `cwd` nor `git_origin_url`)
- `ScopeNotAllowlisted` / `RepoNotAllowlisted` (when allowlists are configured)

### 4.5 Logical tombstones, physical purge, and emergency leak purge

- **P0 tombstone:** `TombstoneRecord { identity, agent_id, reason, recorded_at }` written via `MemoryStorageAdapter::put_tombstone()`.
- **P1 logical retraction:** `CuratedMemoryStore::retract_record()` marks `status: retracted` with `RetractionMetadata` on `main` and `archive` (scrubbing `body_md` when `scrub_body = true`). [`LocalMemoryFtsIndex::apply_retraction()`](../../crates/nession-memory/src/fts.rs) immediately deletes the row from `memory_docs`, `memory_fts_unicode`, and `memory_fts_trigram` while preserving audit metadata in `memory_tombstones`.
- **Physical purge:** `CuratedMemoryStore::physical_purge_record()` fails closed unless the record is already `retracted`, deletes the `main` and matching `staging` files, and writes a non-sensitive [`PhysicalPurgeReceipt`](../../crates/nession-memory/src/store.rs) to `archive/purges/<memory_id>.json`.
- **TTL retention:** Sealed rolling shard repos (`<repo_prefix>-raw-YYYYH1/H2[-partN]`) can be retired or deleted as a unit at TTL expiry, updating `catalog/shards.json`.
- **Emergency secret leak purge:** If unredacted secret material ever reaches a private Memory remote:
  1. Immediately rotate/revoke the exposed credential before repository remediation.
  2. Record a logical tombstone (`status: retracted`, `physical_purge_required: true`) so local FTS5 drops it immediately.
  3. Either retire/delete the affected rolling shard repository or execute an isolated history rewrite (`git filter-repo` / equivalent) strictly inside the private Memory repository, then rebuild local `LocalMemoryFtsIndex` and emit a non-sensitive purge receipt. Never touch `BestNathan/nession` or the public `knowledge` branch.

---

## 5. Phase Decomposition & Pre-Live-Rollout Prerequisites (`SC-05`)

### 5.1 Non-overlapping phase breakdown

| Phase | Issue / PR | Scope | Current Acceptance Status |
| --- | --- | --- | --- |
| **Parent** | [`#5859`](https://github.com/BestNathan/nession/issues/5859) | Canonical architecture specification (`docs/architecture/memory-system.md`), empirical baseline, security/ACL boundaries, and phase decomposition. | `SC-01..SC-05` **Pass** (`SCN-08`); `SC-06` **Pending** (local bare Git + CAS E2E Acceptance Case `e2e/acceptance/cases/5859/SC-06` added; post-merge Acceptance pending merge). |
| **P0** | [`#5860`](https://github.com/BestNathan/nession/issues/5860) / PR `#5868` (`d2c032a240`) | Multi-provider discovery (incl. Codex `.jsonl.zst` parity in `nession-codex`), SQLite WAL checkpointing, immutable `<= 16 MiB` segments, `MemoryStorageAdapter` (`GitHubRepoAdapter` / `LocalCasAdapter` / `S3CompatibleAdapter`), per-node refs + hourly batching + `ShardCatalog`, fail-closed `RedactionGate`, and local bare Git/CAS/mock-S3 harness. | **CLOSED** — `SC-01..SC-06` **Pass** (post-merge Acceptance Case PR `#5880` verified and closed). |
| **P1** | [`#5861`](https://github.com/BestNathan/nession/issues/5861) / PR `#5876` (`6ae658a17c`) | Tiered retrieval (`<= 7d` hot default + on-demand cold fetch), 6-kind `MemoryRecord` with mandatory `provenance[]`, `main`/`staging`/`archive` store + conflict state machine, logical tombstones + physical purge receipts, and offline SQLite FTS5 (`unicode61` + `trigram` + short CJK `instr`). | `SC-01..SC-05` **Pass**; `SC-06` **Pending** (canary repo `BestNathan/nession-memory-canary` approved for GitHub Code Search proof). |
| **P2 (Deferred)** | Out of scope | Web/App Memory Explorer & conflict-review UI (requires its own Prototype and E2E scope), optional semantic embeddings, multi-user team sharing. | Deferred. |

### 5.2 Open Verification Items and remaining prerequisites before live rollout / `SC-06`

`ai:enabled` remains **off** on `#5859`, and zero live remote sync or real user conversation uploads are authorized until the remaining prerequisites below are explicitly resolved:

| Item | Status | Summary |
| --- | --- | --- |
| #1 Rolling repo naming & threshold | **Converged** | `<memory-repo>-raw-YYYYH1/H2` (overflow `-partN`), `3.0 GiB` soft warn / `3.5 GiB` hard rollover (`#5859` comment `8261538089`). |
| #2 Telemetry & `encrypted_content` policy | **Converged** | Lossless by default (`strip_telemetry = false`, `strip_encrypted_content = false`); optional stripping is opt-in only. |
| #3 Sync topology | **Converged** | Agent direct-push first to isolated `refs/memory/nodes/<agent_id>`; Server owns policy/config/metadata, not bulk transcript relay. |
| #4 GitHub credential model | **Selected (not yet installed)** | Reuse existing `RUN_STORE_WRITER_APP_ID` (`#5859` comment `8272206533`); avoid `PUBLISHER_APP_ID`; keep `KNOWLEDGE_PUBLISHER_APP_ID` isolated on public `knowledge`. Repository-scoped installation on private `<owner>/nession-memory` awaits live rollout authorization. |
| **#5 Private canary GitHub repo benchmark** | **Approved (canary repo `BestNathan/nession-memory-canary`)** | Owner approved disposable synthetic-only private repository `BestNathan/nession-memory-canary` (synthetic Chinese/English fixtures only; zero real conversation history), reusing existing `RUN_STORE_WRITER_APP_ID` (`5326063`), to execute `#5861 SC-06` GitHub Code Search indexing latency, CJK/English recall on `< 350 KiB` `main` files, and `staging`/`archive` non-indexing benchmarks (`#5859` comment `8285653253`). |
| **#6 P1 extraction governance** | **Approved (`enabled = false` default)** | Owner approved asynchronous batch extraction (post-session / daily over `<= 7d` deltas, opt-in `enabled = false` default), low-cost fast model with fail-closed monthly token/cost hard budget cap, automatic `staging` → `main` promotion only for non-conflicting records with verified P0 `provenance[]` and `confidence >= 0.85`, and mandatory human/owner review for all `contested` conflicts (never silently overwritten) (`#5859` comment `8285653253`). |

### 5.3 P1 Extraction Governance (Item #6)

Implemented offline in [`crates/nession-memory/src/extraction.rs`](../../crates/nession-memory/src/extraction.rs) for [`#5895`](https://github.com/BestNathan/nession/issues/5895) (owner decision recorded in `#5859` comment `8285653253`). Zero live LLM calls or real user conversation extraction run in CI/tests, and `ai:enabled` remains off.

- **`MemoryExtractionConfig` defaults:** `enabled = false` (opt-in), `cadence = post_session` (supported: `post_session` | `daily`, daily enforces `>= 24h` since `last_run_at`), `max_delta_window_days = 7` (bounded `1..=7`), `model_tier = "fast-low-cost"`, `monthly_token_budget = 2_000_000`, `monthly_cost_micros_budget = 5_000_000` ($5.00), and `auto_promote_min_confidence = 0.85`.
- **Fail-closed monthly budget ledger (`ExtractionBudgetLedger`):** SQLite WAL (`PRAGMA journal_mode = WAL`, `synchronous = FULL`, `busy_timeout = 5000`) keyed by UTC `YYYY-MM`. Preflight `ensure_budget_available()` blocks extractor calls before execution, and post-extraction `try_consume()` commits inside an `IMMEDIATE` transaction, failing closed with `MemoryError::BudgetExceeded` / `ExtractionCycleStatus::SkippedBudgetExceeded` whenever either the token cap or cost cap would be exceeded (leaving persisted state unchanged on rejection).
- **Pluggable `MemoryExtractor` & `ExtractionCoordinator` pipeline:** Filters input deltas to `<= 7d` deterministically, enforces fail-closed `RedactionGate` checks on both input deltas and emitted candidates, validates schema, mandatory non-empty P0 `provenance[]`, and strict `< 350 KiB` cap on every candidate before any write, and **always** stages every validated candidate to `staging/` first via `CuratedMemoryStore::stage_candidate()`.
- **`PromotionPolicy` auto-promotion and conflict governance:** Default `PromotionPolicy` (`auto_promote_min_confidence = 0.85`) auto-promotes `staging` → `main` **only** when (1) zero competing `(claim_key, scope, project_id)` claim exists, (2) `verify_provenance_anchors()` succeeds against the P0 store, (3) minimum `confidence >= 0.85` across all `provenance[]` entries, and (4) fail-closed redaction passes. Candidates with `confidence < 0.85` or unverified provenance remain in `staging/`. Any competing claim under `(claim_key, scope, project_id)` deterministically transitions both records to `contested`, attaches bidirectional `conflicts_with[]`, writes a `staging/conflicts/` review proposal, never auto-promotes, and resolves only via explicit `resolve_conflict()` creating `version + 1` and archiving superseded prior versions to `archive/`.

### 5.4 Agent Runtime Host (P2a)

[`crates/nession-agent/src/memory_runtime.rs`](../../crates/nession-agent/src/memory_runtime.rs) (`#5893`) hosts `nession-memory` inside `nession-agent` without altering the default-quiet posture or live rollout gates:

- **Default-quiet invariant (`config.memory.enabled == false`):** `MemoryRuntime::from_agent_config()` performs zero directory creation, zero SQLite opens, zero provider transcript scans, zero background task spawns (`start_background_scheduler()` returns `None`), and zero Git/network egress.
- **Persistent storage layout (`$NESSION_HOME/agent/memory/`):**
  - `checkpoints.sqlite`: SQLite WAL incremental checkpoint store and `sealed_segments.confirmed_remote` crash-safe resume ledger (`CheckpointStore`, `Send + Sync` via internal mutex).
  - `fts.sqlite`: offline derived SQLite FTS5 index (`LocalMemoryFtsIndex`, `Send + Sync`) rebuilt deterministically from local `< 350 KiB` `curated/main/memory/` Markdown files with zero GitHub API calls.
  - `staging.git`: bare local Git staging repository created lazily only after remote URL and credential checks succeed.
  - `curated/{main,staging,archive}` and `curated/main/catalog/shards.json`: curated Memory branch store and rolling shard catalog.
- **Sync lifecycle & fail-closed credential boundary:** When explicitly opted in, a periodic `tokio::spawn` scheduler (cadence `batch_interval_secs`, default `3600s`, skipping an immediate `t=0` eager sync) and manual `agent.memory.sync` calls serialize through `sync_gate` and `ResourceKey::Memory`. Before initializing `staging.git` or calling `git ls-remote`, `MemoryRuntime` rejects `BestNathan/nession` upstream URLs (`forbidden_remote`) and resolves credentials through `MemoryCredentialProvider` (defaulting to `NoopLocalCredentialProvider`, which rejects `http://`, `https://`, `ssh://`, and `git@` URLs with `credential_denied`). Writes target strictly `refs/memory/nodes/<agent_id>`. Interrupted multi-segment uploads resume via `sealed_segments.confirmed_remote` without re-uploading confirmed segments.
- **Typed Agent RPC contract (`crates/nession-protocol/src/contracts/memory/v1.rs`):** Registers four canonical Protocol Units served on the central control channel using `ExtensionCommandResponse<T>` (`#5885`) and typed `AgentCommandSpec` descriptors in `nession-server/src/server/agent_rpc.rs`: `agent.memory.status`, `agent.memory.sync`, `agent.memory.search`, and `agent.memory.retrieve`. Structured non-secret failures travel inside `AgentMemoryError { code, message }` (never bare string `result.error`), preserving error details across envelope unwrapping.

### 5.5 Server Memory Policy, Orchestration, and MCP Tools (P2b)

Implemented for [`#5894`](https://github.com/BestNathan/nession/issues/5894) atop P2a (`#5893`), typed `AgentCommandSpec` (`#5885`), and the Server Domain-to-MCP exposure ledger (`#5887`):

- **Per-Project opt-in policy & shard catalog (`m028_memory_policies`, `crates/nession-server/src/db/memory.rs`):** Persists non-secret `project_memory_policies` rows (`enabled = false` default when absent, CAS `revision`, `target_repo_url`, branch names, `hot_window_days <= 7`, `batch_interval_secs`, lossless flags, and `shard_catalog_json` metadata). Zero credential columns exist in Server SQLite.
- **Fail-closed isolation & non-bulk relay invariants:** `validate_memory_config_update()` rejects `BestNathan/nession` target repos/shard prefixes, the isolated public `knowledge` branch, embedded URL userinfo credentials or known token prefixes, and shard catalogs exceeding `hard_rollover_bytes`. `server.memory.retrieve` rejects `hot_window_days > 7` and `max_hot_bytes > 262_144` (256 KiB), ensuring the Server never relays bulk P0 transcript payloads.
- **Typed Protocol Units & cross-node orchestration:** Adds four Agent-served curated mutation units (`agent.memory.record.{stage,promote,resolve,retract}`) and nine Server-served units (`server.memory.config.{get,update}`, `server.memory.status`, `server.memory.search`, `server.memory.retrieve`, `server.memory.record.{stage,promote,resolve,retract}`). Server handlers delegate exclusively via `ConnectionHandler::call_agent_typed::<Spec>` over canonical `ExtensionCommandResponse<T>` with bounded fan-out (`<= 32` Agents, concurrency `8`, `5 s` per-Agent timeout).
- **Five first-party baseline MCP tools (`crates/nession-mcp`):** Registers `nession_memory_status`, `nession_memory_search`, `nession_memory_retrieve` (read-only), `nession_memory_curate` (non-destructive write enforcing `RedactionGate`, `< 350 KiB`, mandatory P0 `provenance[]` on `main`, and non-destructive `contested` conflict transitions), and `nession_memory_retract` (destructive logical tombstone immediately removing records from local SQLite FTS5 while preserving audit metadata). Registers the `memory` domain in `crates/nession-mcp/catalog/domain-mcp-exposure.v1.json` (with `server.memory.config.{get,update}` operator-only) and ships the baseline product SOP at `skills/nession/references/memory.md`.

---

## 6. `SC-01..SC-05` Traceability Matrix

| Criterion | Architecture Section | Key Code & Test Anchors on `main` |
| --- | --- | --- |
| `SC-01` | [Section 1](#1-single-owner-architecture-boundary-sc-01) | `crates/nession-coding-agent/src/lib.rs`, `crates/nession-codex/src/history.rs`, `crates/nession-agy/src/security.rs`, `crates/nession-memory/src/lib.rs`, `crates/nession-memory/src/discovery.rs`, `crates/nession-memory/src/store.rs` (`MemoryBranchLayout::validate_isolation`), `crates/nession-agent/Cargo.toml`; tests `sc01_discovery.rs` |
| `SC-02` | [Section 2](#2-p0--p1-data-contracts-and-capacity-budgets-sc-02) | `crates/nession-memory/src/identity.rs`, `checkpoint.rs`, `config.rs`, `segmenter.rs`, `adapter/{mod,github_repo,local_cas,s3}.rs`, `record.rs`, `store.rs`; tests `sc02_checkpoint_segments.rs`, `sc03_storage_adapters.rs`, `p1_sc02_schema_provenance.rs`, `p1_sc03_conflict_versioning.rs` |
| `SC-03` | [Section 3](#3-repository-topology-rolling-shards--dual-search-sc-03) | `crates/nession-memory/src/adapter/github_repo.rs` (`promote_node_refs`), `sync.rs`, `shard.rs` (`DEFAULT_SHARD_SOFT_WARN_BYTES`, `DEFAULT_SHARD_HARD_ROLLOVER_BYTES`), `retrieval.rs`, `fts.rs`; tests `sc04_concurrency_batching_shards.rs`, `p1_sc01_tiered_retrieval.rs`, `p1_sc05_sqlite_fts5.rs` |
| `SC-04` | [Section 4](#4-privacy-secret-redaction-acls-tombstones--emergency-purge-sc-04) | `crates/nession-memory/src/redaction.rs`, `credentials.rs`, `config.rs` (`AttributionPolicy`), `store.rs` (`retract_record`, `physical_purge_record`), `fts.rs` (`apply_retraction`); [run-store-governance-rollout.md](run-store-governance-rollout.md), [knowledge-writer-protection.md](../engineering/knowledge-writer-protection.md); tests `sc05_redaction_fail_closed.rs`, `p1_sc04_retraction_tombstone.rs` |
| `SC-05` | [Section 5](#5-phase-decomposition--pre-live-rollout-prerequisites-sc-05) | Child Issues `#5860` (PR `#5868`) and `#5861` (PR `#5876`); `#5859` comments `8261538089`, `8270730122`, `8272206533`; `sc06_e2e_local_harness.rs` (local offline harness only; live canary `SC-06` remains Pending) |
