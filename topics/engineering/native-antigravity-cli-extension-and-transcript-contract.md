---
title: "Native Antigravity CLI extension and transcript contract"
description: "Provider-native AGY extension ownership, Session-scoped discovery without auth management, fail-closed hook binding, single Raw Transcript Reader with generation/prefix cursors, MCP Tools, and TUI/ACP ownership fence (#4873)"
topic: engineering
categories: ["agent","architecture","protocol","session","identity","ownership","security","web"]
status: verified
created_at: 2026-12-02T09:10:00Z
updated_at: 2026-12-17T14:35:00Z
sources: ["https://github.com/BestNathan/nession/issues/4873","https://github.com/BestNathan/nession/pull/4879","https://github.com/BestNathan/nession/issues/5416","https://github.com/BestNathan/nession/pull/5418","https://github.com/BestNathan/nession/pull/5482","https://github.com/BestNathan/nession/blob/75aceb098c362ffe375a2cb23b749b49add562c0/crates/nession-agy/src/accounts.rs","https://github.com/BestNathan/nession/blob/75aceb098c362ffe375a2cb23b749b49add562c0/crates/nession-agy/src/transcript.rs"]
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

- **Standard Coding Agent Provider and file-backed account isolation (#5416).** `AgyProvider` implements all eight common `Provider` operations (`status`, `enter`, `submit`, `cancel`, `exit`, `conversations`, `messages`, `resolve_history_scope`) over the shared `AgyAgentExtension`. Default `Enter` preserves manual TUI; `NESSION_AGY_CONTROL_MODE=acp` explicitly selects Nession-managed `agy acp --stdio` without silent switching or PTY fallback. `AgyAccountStore` (`$NESSION_HOME/agent/plugins/agy/accounts/<alias>/native/`, `0700`/`0600`, `O_NOFOLLOW`, owner UID) supports `antigravity-oauth-token-unified` plus its required `0600` zero-byte `antigravity-oauth-token-unified-session` marker alongside legacy `antigravity-oauth-token` under `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=true`, enabling non-interactive ACP authentication without macOS Keychain session inheritance.

## Context and evidence

Pinned local `agy 1.5.21` (`darwin/arm64`, 2026-12-02) and `agy 1.5.32` (`darwin/arm64`, SHA-256 `1eb7aa7b5e2129b4a4996fef0f45466c6e371a3745833c6e1a222c8116b4c2c5`, 2026-12-17) observations:

- `agy conversations list --limit <N>` outputs `No saved conversations found.` when empty, or a table with full 36-character UUID `ID`, `SIZE`, `MODIFIED`, `STATUS`, and `TITLE`; `--limit 0` is documented as all.
- Native transcripts live at `.gemini/antigravity-cli/brain/<conversationId>/.system_generated/logs/{transcript.jsonl,transcript_full.jsonl}` with trajectory fields `step_index`, `source`, `type`, `status`, `created_at`, `content`, `thinking`, `tool_calls`, `truncated_fields`, and token counters.
- Isolated `agy acp --stdio --gemini-dir <dir> --app-data-dir <leaf>` isolates conversations, transcripts, logs, and file-backed OAuth storage strictly inside `<dir>/<leaf>`, while bare `agy` ignores `ANTIGRAVITY_GEMINI_DIR` / `ANTIGRAVITY_APP_DATA_DIR`.
- On `agy 1.5.32`, file-backed OAuth (`AGY_CLI_FORCE_FILE_TOKEN_STORAGE=true`) requires both `antigravity-oauth-token-unified` (`0600`) and the companion zero-byte `antigravity-oauth-token-unified-session` (`0600`) marker.

## Related knowledge

- [Coding Agent Runtime integration standard](coding-agent-runtime-integration-standard.md) — shared `Provider` contract, `RoutedHistoryScopeResolver`, and Codex/AGY adapter ownership.
- [Claude conversation identity resolution](claude-conversation-identity-resolution.md) — sibling provider identity resolution and instance-fencing pattern.
- [Session environment binding and effective observation](session-environment-binding-and-effective-observation.md) — Session environment ownership that `nession-agy` consumes without inventing a second ENV system.
- [Nession MCP access layer semantic tool ownership and protocol versions](nession-mcp-access-layer-semantic-tool-ownership-and-protocol-versions.md) — Agent-owned MCP ToolProvider and SEP-2640 Skill composition contract.

## Limits / when to revisit

- Manual TUI and Nession-managed ACP remain mutually exclusive on the same storage scope until an upstream `agy` release proves safe TUI + ACP co-presence on the same conversation.
- Bare `agy` CLI commands (outside `agy acp --gemini-dir/--app-data-dir`) still ignore `ANTIGRAVITY_APP_DATA_DIR` / `ANTIGRAVITY_GEMINI_DIR` on `agy 1.5.32`; revisit `probe_native_dir_isolation` when upstream adds bare-CLI directory override support.
