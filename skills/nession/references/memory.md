---
name: nession
description: SOP for inspecting, searching, retrieving, curating, and retracting Nession Memory records via the 5 first-party Memory MCP Tools.
---

# Memory System Operations

Nession separates durable P0 raw conversation archives from P1 curated structured Memory (`main`, `staging`, `archive`). Per-Project Memory policies default strictly to **`enabled: false`** (opt-in only). Operator-only policy writes (`server.memory.config.get` and `server.memory.config.update`) stay on Web/CLI and are never exposed over MCP.

## Available Memory MCP Tools

Read-only (`readOnlyHint: true`, `destructiveHint: false`, `openWorldHint: false`):

- `nession_memory_status` — inspect per-Project opt-in Memory policy, rolling shard catalog metadata (`catalog/shards.json`), and online/offline Agent Memory runtime sync and FTS5 status.
- `nession_memory_search` — run offline SQLite FTS5 search over `active` curated Memory records (supports English and Chinese/CJK). Retracted records are excluded immediately.
- `nession_memory_retrieve` — tiered progressive retrieval returning `active` curated records plus bounded `<= 7d` hot-window conversation slices (`<= 256 KiB`). Cold `> 7d` archive segments are **never** fetched automatically (`cold_segments_fetched: 0`). Pass an explicit `cold_fetch` trigger (`explicit_request` or `provenance_drill_down`) for bounded on-demand drill-down.

Non-destructive write (`readOnlyHint: false`, `destructiveHint: false`, `openWorldHint: false`):

- `nession_memory_curate` — `stage`, `promote`, or `resolve` curated Memory records on an explicit `agent_id`:
  - `stage` writes a candidate to `staging/` (not returned by default search).
  - `promote` writes to `main/` and enforces fail-closed `RedactionGate` scanning, strict `< 350 KiB` file cap, and mandatory non-empty P0 `provenance[]`. Competing `(claim_key, scope, project_id)` claims are **never silently overwritten**: both records transition to `contested`, a review proposal is written to `staging/conflicts/`, and a conflict error is returned.
  - `resolve` explicitly resolves contested/active claims into a new `version = max + 1` active record while archiving prior versions as `superseded`.

Destructive write (`readOnlyHint: false`, `destructiveHint: true`, `openWorldHint: false`):

- `nession_memory_retract` — writes a logical retraction tombstone on `main` and `archive`, optionally scrubs `body_md` (`scrub_body: true` by default), and immediately removes the record from the Agent's local SQLite FTS5 index so subsequent searches exclude it.

## Examples

Inspect Memory status for one Project:

```json
{
  "tool": "nession_memory_status",
  "arguments": {
    "project_id": "project-123e4567-e89b-42d3-a456-426614174000"
  }
}
```

Search active curated Memory across nodes:

```json
{
  "tool": "nession_memory_search",
  "arguments": {
    "text": "SQLite WAL",
    "limit": 10
  }
}
```

Retrieve default `<= 7d` hot context without automatic cold archive fetch:

```json
{
  "tool": "nession_memory_retrieve",
  "arguments": {
    "query_text": "WAL",
    "hot_window_days": 7
  }
}
```

Drill down explicitly into one provenance-anchored cold segment:

```json
{
  "tool": "nession_memory_retrieve",
  "arguments": {
    "agent_id": "agent-1",
    "cold_fetch": {
      "trigger_kind": "provenance_drill_down",
      "memory_id": "mem-wal-1",
      "provenance_index": 0
    }
  }
}
```

Stage a candidate record before promotion:

```json
{
  "tool": "nession_memory_curate",
  "arguments": {
    "action": "stage",
    "agent_id": "agent-1",
    "memory_id": "mem-wal-1",
    "kind": "technical_decision",
    "scope": "global",
    "claim_key": "memory.sqlite.journal_mode",
    "title": "Use SQLite WAL mode",
    "tags": ["sqlite"],
    "body_md": "Checkpoints use SQLite WAL with synchronous FULL."
  }
}
```

Retract a record immediately from default search:

```json
{
  "tool": "nession_memory_retract",
  "arguments": {
    "agent_id": "agent-1",
    "memory_id": "mem-wal-1",
    "reason": "superseded by policy update",
    "retracted_by": "operator",
    "scrub_body": true
  }
}
```

## Privacy and Conflict SOP

1. **Check policy and status first.** Call `nession_memory_status` before querying or curating. Expect `memory_policy_disabled` when a Project has not opted in.
2. **Respect tiered context budgets.** Default `nession_memory_retrieve` stays within `<= 7d` and `<= 256 KiB`. Request cold segments only with an explicit `cold_fetch` trigger.
3. **Never bypass redaction or size limits.** Keep curated Markdown bodies strictly `< 350 KiB`, never include secrets or raw credentials, and always supply P0 `provenance[]` when promoting or resolving on `main`.
4. **Never overwrite contested claims silently.** When `nession_memory_curate` (`action: "promote"`) returns `conflict` / `contested_claim`, review both records and call `action: "resolve"` with a new `memory_id` and verified provenance.
5. **Retract instead of deleting history.** Call `nession_memory_retract` to hide invalid or sensitive curated records from default search while keeping audit tombstone metadata.
