---
name: nession
description: SOP for connecting to Nession's MCP endpoint — Bearer and OAuth/CIMD authentication, protocol eras, authoritative Tool discovery, catalog revisions, published product Skills, and stable result/error shapes.
---

# MCP

Nession's MCP surface exposes typed business capabilities over Streamable HTTP.
Treat `tools/list` as the sole authority for available Tools and schemas.

## Connect and authenticate

- **Transport**: Streamable HTTP `POST` to `/mcp` (unless configured
  otherwise). A wrong path returns `404`.
- **Static Bearer authentication**: send `Authorization: Bearer <token>`.
  Missing, malformed, or invalid credentials return `401` with
  `WWW-Authenticate: Bearer` and no diagnostic body.
  - Each surface has its own secret: a Server-embedded endpoint expects the
    Server token, an Agent-embedded endpoint expects that Agent's inbound
    token, and a standalone host expects its inbound MCP token. Inbound tokens
    are never forwarded to backends.
- **OAuth / CIMD authentication (standalone MCP)**: OAuth-capable clients
  (such as Codex or ChatGPT using the standard product plugin) discover OAuth
  metadata via the endpoint's `.well-known` discovery endpoints with scope
  `nession:mcp`.
  - Complete sign-in on the Standalone-hosted Nession authorization page using
    your Standalone inbound MCP token (never enter it in a static API-key
    field); Nession mints an ephemeral derived OAuth token and never returns
    the root token.
  - Derived OAuth tokens and refresh state are process-ephemeral: restarting or
    upgrading the standalone MCP host invalidates derived tokens, requiring
    reauthorization after `401` or failed refresh. Static Bearer clients
    continue working across restarts.
- **Query token opt-in (standalone only)**: `allow_query_token` (default off)
  permits `?token=<urlencoded>` for headerless clients. If both header and
  query credentials are supplied, they must match. Treat URL tokens as exposed
  to proxy logs and ensure HTTPS plus query-string redaction.
- **Origin, Host, and runtime bounds**: requests carrying an `Origin` header
  are refused unless explicitly listed in `allowed_origins` (default empty).
  Default limits are 4 MiB request bodies, 60 s per-call deadline, and 16
  concurrent executions.

### Protocol eras

- **`2026-07-28` (primary, stateless)**: no `initialize` or session ID;
  requests declare `MCP-Protocol-Version`, `Mcp-Method`, and `Mcp-Name` on
  `tools/call`. `GET`/`DELETE` return `405`. Published Skills are served in
  this era.
- **`2025-03-26` (legacy)**: `initialize` handshake with `Mcp-Session-Id`.
  Requests omitting `MCP-Protocol-Version` use this era.

## Discover Tools — schemas are authoritative

`tools/list` returns every advertised Tool with both `inputSchema` and
`outputSchema`, normalized into a strict connector-safe subset (all `$ref` /
`$defs` expanded inline, zero `const` or `oneOf`, uniform nullable `anyOf`,
documented properties, and closed `additionalProperties: false` on every input
object). Unlisted keys fail with `invalid_argument`.

Do not rely on static Tool counts or memorized lists. Discover baseline Tools
(`nession_server_*`, `nession_session_create`, `nession_agent_*`) and any
Extension-contributed Tools (such as Coding Agent, Claude, or Chrome Tools)
directly from `tools/list`.

## Catalog revisions, fingerprints, and deprecation hints

Tools and Skills belong to one immutable catalog generation:

- `tools/list`, `skills/list`, and `skills/get` return
  `_meta["nession/catalogRevision"]`.
- `tools/list` also returns a content-addressed
  `_meta["nession/catalogFingerprint"]` (`sha256:...`) derived from normalized
  tool names, schemas, deprecation metadata, and behavior annotations. It stays
  identical across restarts for unchanged catalogs and changes deterministically
  when any advertised definition changes.
- Only host reconfiguration (Extension install/enable/disable or canonical name
  set changes) advances the revision; Session creation or Agent reconnects do
  not.
- Deprecated compatibility aliases (such as
  `nession_server_project_session_create`, scheduled for removal in `1.11.0`)
  remain listed for their compatibility window with
  `_meta["nession/deprecation"]` and a `[DEPRECATED ...]` description prefix,
  route through the exact canonical resolver without bypassing authorization or
  scope, and return `_meta["nession/hints"]` plus a readable
  `[DEPRECATION NOTICE]` text block while keeping `structuredContent` pure
  business data.
- Re-read `tools/list` across long sessions rather than caching indefinitely.

## Published product Skills

Each capability owner publishes at most one product Skill (`nession` core plus
one per registered capability Extension):

- Discover via `skills/list` and `skills/get` (paginated with opaque
  `{revision}:{offset}` cursors; stale cursors require restarting without a
  cursor).
- Read Markdown payloads via `resources/read` using `skill://<root>/SKILL.md`
  and `skill://<root>/references/<name>.md`.
- Contested roots with conflicting bytes from different Agents are withheld
  and reported in `_meta["nession/skillExclusions"]` as `conflicting-claims`,
  while compatible Tools remain routable.
- A `sha256:` digest verifies content integrity only; it is not execution
  authorization.

## Result and error shapes

Consistent across all three hosting modes (standalone, Server-embedded,
Agent-embedded):

- **Success**: `isError: false`, pretty JSON text content, and matching
  `structuredContent` conforming to `outputSchema` (plus native text/image
  blocks where defined, such as terminal captures or Chrome screenshots).
- **Business refusal**: `isError: true` with no `structuredContent`.
- **Tool error**: `isError: true` with JSON body (always carrying lowercase
  `kind`, bounded `reason`, and actionable `message`; note some external
  wrappers may flatten MCP error codes, so read the JSON text payload):

```json
{"error":{"kind":"unavailable","reason":"unavailable","message":"one caller-facing sentence"}}
```

Stable error kinds: `invalid_argument`, `not_found`, `unavailable`,
`unsupported`, `timeout`, `conflict`, `backend`.

- `unsupported` includes a machine-readable `reason` (`tool_not_advertised`,
  `tool_contract_incompatible`, `manifest_unvalidated`, `tool_retired`, or
  `tool_not_approved`). Retired tools also return structured migration guidance
  in `_meta["nession/hints"]` (`replacement`, `since`, `removal_version`) and
  omit `structuredContent`. Do not retry an `unsupported` call against the same
  target.
- `conflict` indicates a stale `expected_instance_id` or `expected_revision`;
  re-read state before retrying.
- `timeout` means the deadline elapsed without an answer — a write may already
  have executed; inspect state before retrying.

## Extension-contributed Tools

- Per-Agent contributed Tools require an explicit non-empty `agent_id` and
  never fall back to another Agent.
- Resource-routed reads (where advertised by schema) may omit `agent_id` to
  search authorized reachable Agents and report completeness via `coverage`.
- Compatibility is evaluated per Tool and per target Agent; an older Agent
  keeps working for unchanged Tools and answers `unsupported`
  (`tool_contract_incompatible`) for changed contracts.
