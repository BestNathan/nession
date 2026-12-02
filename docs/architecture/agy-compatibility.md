# Antigravity CLI (`agy`) Native Extension Architecture & Compatibility Matrix

> Tracking Requirement: `#4873`
> Crate Owner: `crates/nession-agy`
> Scope: P0 (Runtime Discovery & Compatibility) and P1 (Read-Only Observation, Binding, Conversation Index, Raw Transcript Reader, Semantic Projection, Artifacts, Protocol Units).

## 1. Ownership and Boundaries

- **Provider-native Domain, Nession-owned Experience**: `crates/nession-agy` is an independent Extension crate with zero dependency on `nession-claude-code` or Codex crates.
- **User-owned Authentication**: Authentication and credential storage are exclusively AGY/user-owned. `nession-agy` has no auth module, credential discovery, token persistence, login probe, or Profile registry.
- **Session Execution Context**: Binary discovery and read-only CLI queries execute strictly in the Session's observed `PATH`, `HOME`, `cwd`, effective OS user, and Sandbox context — never falling back to the Agent daemon's `PATH` or `HOME`.
- **Single Raw Transcript Reader**: `crates/nession-agy/src/transcript.rs` is the sole file-read owner for AGY JSONL transcripts. Semantic projection (`src/projection.rs`) consumes it and never opens transcript files independently.

## 2. Observed Compatibility Matrix

| AGY Version | Observation Source | `agy --version` | `agy conversations list` | `agy conversations list --limit 0` | `agy acp --stdio` | Native Transcript Layout | Native Hooks |
|---|---|---|---|---|---|---|---|
| `1.5.21` | Pinned local binary (`darwin/arm64`, 2026-12-02) | Available (`1.5.21`) | Available (table with full 36-char UUID `ID`, `SIZE`, `MODIFIED`, `STATUS`, `TITLE`; empty output `No saved conversations found.`) | Available (`--limit` documents `0 for all`) | Available (help confirms `--stdio`; **not** launched during P0/P1 reads) | `.gemini/antigravity-cli/brain/<conversationId>/.system_generated/logs/{transcript.jsonl,transcript_full.jsonl}` | Unobservable until captured from live `SessionStart` event |

### Observed `1.5.21` Transcript Record Schema

Observed physical JSONL records in `transcript.jsonl` carry:
- `step_index` (`u64`)
- `source` (`USER_EXPLICIT`, `MODEL`, ...)
- `type` (`USER_INPUT`, `PLANNER_RESPONSE`, `GENERIC`, ...)
- `status` (`DONE`, ...)
- `created_at` (ISO-8601 timestamp)
- `content`, `thinking`, `tool_calls`, `model`, `input_tokens`, `output_tokens`, `cache_read_tokens`
- `truncated_fields` (list of truncated field names in compact `transcript.jsonl`)

Unrecognized fields and types are preserved verbatim in Raw Inspector (`agy.transcript-records`) and surfaced via `unknown_fields` in semantic projection (`agy.messages`).

## 3. Transcript Continuity & Completeness Limitations

- **Opaque Cursors**: Cursors bind `(resource_id, generation, byte_offset, prefix_sha256)`. Truncation, same-size in-place rewrite, compaction, and file replacement all trigger `stale_cursor` (`reload_required: true`) even when size, mtime, and inode are unchanged.
- **Partial Tails**: Incomplete trailing JSONL lines (missing `\n`) are withheld (`partial_tail: true`) and never emitted as complete records.
- **Completeness**: Neither the filename `transcript_full.jsonl` nor well-formed EOF is treated as proof of `Complete`. Records with `truncated_fields`, compaction markers, or partial tails are marked `Partial`; otherwise `Unknown` unless authoritative proof exists.
- **No Auto-Concatenation**: `Standard` and `Full` transcripts remain separate raw resources; semantic projection selects one preferred source (`Full` over `Standard`) and exposes its provenance.

## 4. Provider-Owned Protocol Units (P1 Read-Only)

- `agy.status` (v1)
- `agy.conversations` (v1)
- `agy.messages` (v1)
- `agy.transcripts` (v1)
- `agy.transcript-records` (v1)
- `agy.transcript-record` (v1)
- `agy.artifacts` (v1)
- `agy.artifact-read` (v1)

## 5. Observed ACP `initialize` & Ownership Fence (P2)

Observed via isolated non-mutating `agy acp --stdio` `initialize` probe (`agy 1.5.21`, darwin/arm64, 2026-12-02, zero credentials):

- `protocolVersion`: `1`
- `agentInfo`: `{ name: "Antigravity ACP Server", version: "1.5.21" }`
- `agentCapabilities`: `loadSession: true`, `promptCapabilities: { image: true, audio: false, embeddedContext: true }`, `sessionCapabilities: { list, load, resume, close, additionalDirectories }`
- `authMethods` / `auth`: intentionally ignored by Nession (authentication is exclusively native and user-owned).

**Ownership fence (`crates/nession-agy/src/acp.rs`)**:
- History browsing never launches ACP or calls `session/load`.
- Because upstream `agy 1.5.21` does not prove native TUI/ACP co-presence, any live native `agy` TUI process (even idle) blocks ACP mutations (`BlockedNativeTuiLive`).
- Pending dangerous approvals are never auto-approved (`AcpPermissionPolicy::NeverAutoApprove`).

## 6. Agent-Owned MCP Tools & Product Skill (`SC-06`)

`AgyToolProvider` (`crates/nession-agy/src/tools/`) is registered in `nession-agent` beside `ClaudeCodeToolProvider` and contributes:

- **Three typed read-only MCP Tools** (one file per Tool, delegating to `AgyAgentExtension`, zero credential/auth Tools, catalog independent of runtime activity):
  - `nession_agy_status`
  - `nession_agy_list_conversations`
  - `nession_agy_get_conversation`
- **One product Skill**: `nession-agy` (`crates/nession-agy/skills/nession-agy/` embedded via `crates/nession-agy/src/skill_assets.rs`), covering architecture, capability boundaries, observed `1.5.21` history/transcript limitations, and troubleshooting.

P3 (Workspace/Peek UI + required clickable Prototype review) and staging runtime Cases (`SC-02`, `SC-05`, `SC-07`, `SC-08`) remain staged follow-ups.
