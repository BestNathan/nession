---
name: nession-agy
description: Observable contract for AGY conversation history, Standard vs Full transcripts, completeness limits, opaque cursors, and malformed or truncated records.
---

# AGY History and Transcripts

## Observable storage and listing contract

- Native transcript files live under the Session user's AGY brain logs
  (`~/.gemini/antigravity-cli/brain/<conversationId>/.system_generated/logs/`):
  `transcript.jsonl` (Standard) and `transcript_full.jsonl` (Full).
- Listing uses native `agy conversations list` (or auxiliary `history.jsonl`
  fallback when applicable) without launching `agy acp --stdio`.
- Native hook correlation remains `unobservable` until a live Session hook
  event is captured for the current Session incarnation.

## Transcript provenance and completeness

- **Standard vs Full**: `transcript.jsonl` (`Standard`, which may contain
  `truncated_fields`) and `transcript_full.jsonl` (`Full`) are distinct
  sources and are never auto-concatenated. `nession_coding_agent_get_conversation`
  (with `provider_id = "agy"`)
  prefers `Full` when present, falls back to `Standard`, and reports
  `source_transcript`.
- **Completeness**: neither the presence of `transcript_full.jsonl` nor clean
  EOF proves `complete`. Records with `truncated_fields`, compaction markers,
  or an incomplete trailing JSONL line (`partial_tail: true`) report `partial`;
  otherwise `unknown`.
- **Opaque cursors and rewrites**: cursors bind the resource generation,
  offset, and prefix digest. Truncation, in-place rewrite, compaction, or file
  replacement returns `stale_cursor` with `reload_required: true`. Restart
  pagination from `cursor: null`.
- **Oversized and malformed records**: records exceeding inline byte limits
  appear as placeholders (`oversized: true`) with an opaque `record_ref`.
  Malformed JSONL lines are preserved with `parse_diagnostic` rather than
  silently dropped.
- **Truncated IDs**: if an upstream CLI outputs display-truncated conversation
  IDs, `id_complete` is `false` and resource reads refuse those IDs rather than
  guessing.
