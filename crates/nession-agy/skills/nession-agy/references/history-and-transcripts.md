# History, Transcripts & Observed Compatibility (`agy 1.5.21`)

## Observed pinned binary (`agy 1.5.21`, darwin/arm64, 2026-12-02)

- `agy --version`: `1.5.21`
- `agy conversations list --limit <N>`: emits `No saved conversations found.` when empty, or `Saved conversations: <N> (total <size>)` followed by `ID  SIZE  MODIFIED  STATUS  TITLE` with full 36-character UUIDs.
- `agy conversations list --help`: confirms `--limit` supports `0` for all.
- `agy acp --stdio`: `initialize` returns `protocolVersion: 1`, `agentInfo: { name: "Antigravity ACP Server", version: "1.5.21" }`, `loadSession: true`, `sessionCapabilities: { list, load, resume, close, additionalDirectories }`. Not launched for history reads.
- Native transcript layout: `~/.gemini/antigravity-cli/brain/<conversationId>/.system_generated/logs/{transcript.jsonl,transcript_full.jsonl}`.
- Native hooks: `unobservable` until verified from a captured live `SessionStart` event.

## Transcript provenance & completeness limits

- **Standard vs Full**: `transcript.jsonl` (`Standard`, may contain `truncated_fields`) and `transcript_full.jsonl` (`Full`) are exposed as separate resources and never auto-concatenated. Semantic reads (`nession_agy_get_conversation`) select `Full` when present, else `Standard`, and report `source_transcript`.
- **Completeness**: Neither the filename `transcript_full.jsonl` nor a well-formed EOF proves `complete`. Records with `truncated_fields`, compaction markers, or an incomplete trailing JSONL line (`partial_tail: true`) report `partial`; otherwise `unknown`.
- **Opaque cursors & rewrites**: Cursors bind `(resource_id, generation, offset, prefix_sha256)`. Truncation, same-size in-place rewrite, compaction, or file replacement returns `stale_cursor` with `reload_required: true`. Restart pagination from `cursor: null`.
- **Oversized & malformed records**: Records exceeding inline byte limits appear as placeholders (`oversized: true`) with an opaque `record_ref`. Malformed JSONL lines are preserved with `parse_diagnostic` rather than silently dropped.
- **Truncated IDs**: If an upstream version emits truncated/display-only conversation IDs, `id_complete` is `false` and resource access refuses those IDs rather than guessing.
