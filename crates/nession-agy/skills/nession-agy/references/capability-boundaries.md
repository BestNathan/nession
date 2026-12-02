# Capability Boundaries (`nession-agy`)

## Supported MCP Tools (read-only)

1. `nession_agy_status` — Session-scoped runtime availability, probed CLI capabilities, process liveness, activity, and fail-closed Hook binding.
2. `nession_agy_list_conversations` — Native conversation index with explicit `complete | partial | unsupported | unknown` completeness.
3. `nession_agy_get_conversation` — Paginated semantic messages for one explicitly addressed full `conversation_id`, with source transcript provenance and stale-cursor detection.

## Explicitly excluded / out of scope

- **No authentication or Profile Tools**: Nession never probes login state, discovers credential files, persists/mounts tokens, switches accounts, or launches OAuth. Native AGY operation errors are redacted and surfaced safely without inferring auth state.
- **No ACP launch during history reads**: Listing or reading conversations/transcripts never starts `agy acp --stdio` or calls `session/load`.
- **No stdio MCP execution during read-only views**: Read-only observation never spawns user-configured stdio MCP servers.
- **TUI/ACP ownership fence**: Because upstream `agy 1.5.21` does not prove native TUI and ACP process co-presence, simultaneous same-conversation mutation or silent takeover is forbidden. An idle native TUI is not an ACP writer grant, and pending dangerous approvals are never auto-approved.
- **No foreign-target fallback**: Every Tool validates `agent_id` matches the owning Agent and `session_id` has prefix `agent_id:`. Mismatches fail immediately without rerouting.
