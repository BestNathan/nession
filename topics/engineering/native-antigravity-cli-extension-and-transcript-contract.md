---
title: "Native Antigravity CLI extension and transcript contract"
description: "Provider-native AGY extension ownership, Session-scoped discovery without auth management, fail-closed hook binding, single Raw Transcript Reader with generation/prefix cursors, MCP Tools, and TUI/ACP ownership fence (#4873)"
topic: engineering
categories: ["agent","architecture","protocol","session","identity","ownership","security","web"]
status: verified
created_at: 2026-12-02T09:10:00Z
updated_at: 2026-12-02T09:10:00Z
sources: ["https://github.com/BestNathan/nession/issues/4873","https://github.com/BestNathan/nession/pull/4879","https://github.com/BestNathan/nession/blob/5d2895cd5cec71b4411a036aa5a5a51686e575aa/docs/architecture/agy-compatibility.md","https://github.com/BestNathan/nession/blob/5d2895cd5cec71b4411a036aa5a5a51686e575aa/crates/nession-agy/src/transcript.rs"]
---

# Native Antigravity CLI extension and transcript contract

## Decision

Antigravity CLI (`agy`) integrates into Nession as an independent, provider-native Extension (`crates/nession-agy`) with zero dependency on `nession-claude-code` or Codex crates (#4873):

- **User-owned authentication.** Nession has no AGY auth module, credential discovery, token persistence, login probe, or Profile registry. Users run unmodified `agy` inside a normal Session using the Session's existing `PATH`, `HOME`, `cwd`, OS user, and Sandbox unchanged. Native operation errors are redacted and surfaced safely without inferring auth state.
- **Session-scoped discovery.** Binary discovery and bounded non-mutating CLI probes (`--version`, `--help`, `conversations list --help`, `acp --help`) execute strictly in the Session's observed environment (`AvailabilityState`: `absent | unsupported | unobservable | available`) and never fall back to the Agent daemon's `PATH` or `HOME`.
- **Fail-closed binding.** Live binding correlates native hook evidence against the immutable Session `instance_id` and live process membership (`pid` + `start_time_ms`). `Stop` is activity evidence (`idle`), never process exit. Foreign, stale, PID-reused, or multi-process ambiguous observations fail closed; `cwd`, latest transcript, and native `active` status never bind a live conversation.
- **Single Raw Transcript Reader.** `crates/nession-agy/src/transcript.rs` is the sole file-read owner for `Standard` (`transcript.jsonl`), `Full` (`transcript_full.jsonl`), and `Unknown` variants. Semantic projection (`projection.rs`) consumes it rather than opening files independently, selects one preferred source without auto-concatenating `Standard` and `Full`, and maps to `web/src/shared/ai-conversation/` only via the AGY presentation adapter.
- **Continuity and completeness.** Opaque cursors bind `(resource_id, generation, offset, prefix_sha256)`, detecting append, partial tail (`partial_tail: true`), truncation, same-size in-place rewrite, compaction, and replacement as `stale_cursor` (`reload_required: true`). Completeness is never inferred as `complete` solely from `transcript_full.jsonl` or well-formed EOF.
- **MCP Tools, product Skill, and ACP ownership fence.** `AgyToolProvider` contributes three read-only typed MCP Tools (`nession_agy_status`, `nession_agy_list_conversations`, `nession_agy_get_conversation`) and one SEP-2640 product Skill (`nession-agy`). History reads never launch ACP; any live native `agy` TUI (even idle) blocks ACP mutations until upstream co-presence is proven, and dangerous approvals are never auto-approved.

## Context and evidence

Pinned local `agy 1.5.21` (`darwin/arm64`, 2026-12-02) observations recorded in `docs/architecture/agy-compatibility.md`:

- `agy conversations list --limit <N>` outputs `No saved conversations found.` when empty, or a table with full 36-character UUID `ID`, `SIZE`, `MODIFIED`, `STATUS`, and `TITLE`; `--limit 0` is documented as all.
- Native transcripts live at `.gemini/antigravity-cli/brain/<conversationId>/.system_generated/logs/{transcript.jsonl,transcript_full.jsonl}` with trajectory fields `step_index`, `source`, `type`, `status`, `created_at`, `content`, `thinking`, `tool_calls`, `truncated_fields`, and token counters.
- Isolated `agy acp --stdio` `initialize` responds with `protocolVersion: 1`, `agentInfo: { name: "Antigravity ACP Server", version: "1.5.21" }`, `loadSession: true`, and `sessionCapabilities: { list, load, resume, close, additionalDirectories }`.

## Related knowledge

- [Claude conversation identity resolution](claude-conversation-identity-resolution.md) — sibling provider identity resolution and instance-fencing pattern.
- [Session environment binding and effective observation](session-environment-binding-and-effective-observation.md) — Session environment ownership that `nession-agy` consumes without inventing a second ENV system.
- [Nession MCP access layer semantic tool ownership and protocol versions](nession-mcp-access-layer-semantic-tool-ownership-and-protocol-versions.md) — Agent-owned MCP ToolProvider and SEP-2640 Skill composition contract.

## Limits / when to revisit

- Native AGY Hook payload schemas remain `unobservable` until captured from an approved isolated live `SessionStart` execution lane.
- Staging runtime Cases (`SC-02`, `SC-05`, `SC-07`) and Chromium Playwright browser proof (`SC-08`) remain Pending until PR #4879 merges to `staging`.
- Revisit the TUI/ACP ownership fence only if an upstream `agy` release proves safe native TUI + ACP co-presence on the same conversation.
