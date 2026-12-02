# Architecture & Ownership (`nession-agy`)

## Provider-native domain

`crates/nession-agy` is an independent Nession Extension crate with zero dependency on `nession-claude-code` or Codex crates. It owns:

- P0 Session-scoped binary discovery and bounded non-mutating CLI probes (`compat.rs`).
- P1 process observation (`process.rs`) and fail-closed Hook identity correlation (`binding.rs`).
- P1-A native `agy conversations list` table parsing and auxiliary `history.jsonl` fallback (`conversations.rs`).
- P1-B canonical Raw Transcript Reader (`transcript.rs`) and symlink-contained artifact access (`artifacts.rs`).
- P1-C native semantic conversation projection (`projection.rs`) consuming the Raw Transcript Reader rather than opening files independently.
- Eight read-only Protocol Units (`agy.status`, `agy.conversations`, `agy.messages`, `agy.transcripts`, `agy.transcript-records`, `agy.transcript-record`, `agy.artifacts`, `agy.artifact-read`).
- Three read-only MCP Tools (`nession_agy_status`, `nession_agy_list_conversations`, `nession_agy_get_conversation`) and this single product Skill (`nession-agy`).

## Session execution context

The Agent host injects `AgySessionContext`, supplying each Session's own immutable `instance_id`, `cwd`, `HOME`, `PATH`, `USER`, observed processes, and optional Session-scoped hook events.

- If the Session's `PATH` or `HOME` is unobservable, `nession-agy` reports `unobservable` rather than falling back to the Agent daemon's environment.
- No wrapper, alias, PATH interception, global `HOME` rewrite, or automatic global hook mutation is performed.
