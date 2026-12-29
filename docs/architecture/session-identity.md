# Scoped Session identity (#4601)

> Requirement: [GitHub #4601](https://github.com/BestNathan/nession/issues/4601).
> Related owners: [protocol.md](protocol.md) (Protocol Kernel evolution),
> [session-tmux-sdk-ownership.md](session-tmux-sdk-ownership.md) (Session/tmux
> owner chain), [agent-tmux-test-isolation.md](agent-tmux-test-isolation.md)
> (the canonical Test Runtime exclusion this identity must never cross).

This document is the canonical owner of the **typed Session route** and its
wire/database compatibility rules. It does not own the tmux server probe (that
is the Agent `TmuxServerRegistry` and the SDK's read-only discovery) or the
per-server runtime routing (a later slice of #4601).

Status: slices B/C implemented — typed route, canonical codec, Agent/Server
resolver use, additive protocol fields and database columns. An admitted
external Session is published under its opaque scoped id and is attachable
through the verified registry (#4811); the legacy primary
`agent_id:session_name` projection is unchanged for primary Sessions.

## The route

`nession-protocol` `contracts::session::v1` owns one shape:

```text
SessionRoute {
    agent_id: String,
    session_name: String,                 // display label, not identity
    server_instance_id: Option<String>,   // opaque srv_…, verified by the probe
    native_session_id: Option<String>,    // tmux $N, scoped to the server
    session_instance_id: Option<String>,  // @nession_instance_id UUID
}
```

Two forms, exactly:

| Form | server/native scope | Meaning |
|---|---|---|
| **Legacy** | both absent | the primary Nession Session addressed by `agent_id:session_name` |
| **Scoped** | both present | one Session on one verified tmux server instance |

A half-scope is invalid. The server instance id must be the opaque
`srv_` + 32 lowercase-hex form the Agent probe derives; it is never a socket
path, PID or process-start value. The native id must be tmux's `$<digits>`.
The incarnation id, when present, must be a lowercase hyphenated UUID. Agent
ids and display names are bounded and must not contain control characters.

The display name is not identity. Two servers may hold the same name and even
overlapping native ids; only the route separates them.

## The codec

`encode_session_id` / `decode_session_id` are the only wire-id codec. Consumers
must not `split(':')` for routing.

- **Legacy** encodes exactly `agent_id:session_name`, preserving existing
  persistent ids and associations across upgrade. Decoding splits on the
  **first** colon only, so a Session name may contain colons.
- **Scoped** encodes a versioned compact JSON object in URL-safe base64 without
  padding, prefixed `s1_`. It is opaque to clients, deterministic for the same
  route, and distinct for equal display/native ids on different servers.
- A value in the scoped form (the prefix and no `:`) must decode completely.
  Bad base64, malformed JSON, an unknown field (including any path-like key),
  an unsupported version, an invalid or missing scope/incarnation is a **typed
  refusal** — never a fallback to the legacy split and never a silent
  rebinding.
- A legacy id without a colon is refused. A scoped id is never accepted by the
  legacy-only parser.
- The legacy alias resolves only the primary scope (`is_primary_alias_for`);
  it never falls back to a same-name foreign server.

The Agent adapter (`nession-agent` `session::identity`) resolves legacy ids.

A scoped id is never converted to a name by splitting. `agent.attach` and the
guarded kill resolve it through `tmux::external::resolve`, which:
re-reads the admitted registry record by instance id, re-runs mandatory test
exclusion, re-probes the server read-only, requires the same verified server
instance, and matches the encoded native id **and** derived incarnation against
a fresh inventory. The terminal lease is keyed by the opaque id, so two
servers' equal names cannot share a stream, controller or input sequence. The
legacy `extract_session_name` handler adapter still refuses a scoped id as the
empty name (legacy surfaces answer "not found" instead of inventing a target)
and keeps the bare-name tolerance for internal callers that already hold a tmux
name. The Server resolves attach/relay/kill from the admitted registry row, not
from `split(':')`; it forwards the opaque id to the Agent as the attach
identity.

## Protocol compatibility

The additions are **optional fields** on existing v1 contracts, so the unit
version does not change (see [protocol.md](protocol.md) *Publish a new Contract
Version*):

| Contract | Added |
|---|---|
| `SessionInfo` (P2P list) | `server_instance_id?`, `native_session_id?` |
| `WebSessionInfo` (Server projection) | `server_instance_id?`, `native_session_id?` |
| `AgentSessionUpdatePayload` | `server_instance_id?`, `native_session_id?` |
| `AgentSessionActivityPayload` | `server_instance_id?` |

The compatibility matrix is proven by fixtures in
`crates/nession-protocol/src/contracts/session/tests.rs`:
`an_older_p2p_session_info_without_scope_decodes`,
`an_older_web_session_info_without_scope_decodes`,
`an_older_inventory_and_activity_payload_without_scope_decodes`, and
`a_new_peer_omitting_the_fields_keeps_the_legacy_meaning_on_the_wire`.
Older peers ignore unknown optional fields; older Agents omit them. Generated
Web bindings are regenerated from the Rust contracts (`just codegen`), not
edited by hand.

The Server admits a scoped inventory/`gone` frame by deriving the canonical id
from the frame's `(agent_id, display name, server_instance_id,
native_session_id, instance_id)` through the codec. The display name is not in
the id; the incarnation is required. The scope pair is validated atomically and
a half-scope is refused whole — a partial row is worse than none. A legacy
frame keeps the alias key. Two servers' equal-name rows therefore stay distinct
rows in the registry and in the DB (the `session_id` primary key holds the
opaque id). The Agent's outbox coalesces each row under its opaque id, not its
display name, so equal-name rows cannot supersede each other.

A primary-only force-refresh reply (`agent.session.report`) covers only the
primary scope: scoped rows it does not mention are preserved in memory and in
the DB instead of being deleted. Their own server's complete enumeration or a
scoped `gone` frame is what removes them. An Activity level that names a server
scope is applied only to that exact scope — including a level held before its
inventory row is admitted; a legacy/primary level keeps the existing
incarnation fence.

## Database compatibility

Migration `m012` adds two nullable columns to the Server's `sessions` recovery
cache: `server_instance_id` and `native_session_id`. No backfill is attempted:
a server instance id is only meaningful with the verified live process evidence
that produced it, and inventing one would turn a cache row into an identity
claim. Legacy rows and primary-only inventory stay `NULL`. The existing
`session_id` primary key (the legacy alias) is unchanged, so persisted
memberships, desired Environment Bindings and history keep resolving.

Reopening an already-migrated database is a no-op and preserves the columns;
the migration is additive and its `down` only drops the two columns. A rollback
that disables scoped admission therefore keeps legacy rows and running servers
intact.

## Name-derived key inventory

This slice centralizes the wire identity codec; it does not yet migrate every
runtime key. That migration is the consumer slice of #4601. Audit baseline:

| Owner | Key today | Status |
|---|---|---|
| Agent `SessionRegistry` map, attach/input/resize | opaque id for a scoped Session, name for a legacy one | migrated for admitted external servers; Activity stays primary-only |
| Agent `SessionWatcher` previous/external maps | Session name (primary), opaque scoped id (external) | migrated; per-server enumeration is authoritative only for its server |
| Agent outbox Session inventory key | name (primary), opaque scoped id (external) | migrated |
| Agent `EnvManager` state directories | sanitized Session name | later slice; ambiguous legacy dirs stay read-only |
| Session metadata store | `@nession_instance_id` UUID | already instance-fenced |
| Claude binding/history files | Session name + instance UUID | already instance-fenced |
| Server `SessionRegistry` / DB primary key | legacy alias for a primary Session, opaque `s1_…` for a scoped one | migrated; scope columns additive; primary-only refresh preserves scoped rows |
| Server Activity commit/pending | `(session_id, instance_id, scope?)` + `ActivityFence` | scope fence added; held levels are scope-keyed |
| Server raw `split_once(':')` resolvers | attach, relay begin, kill migrated; env query, project set, capture-preview, processes, sandbox/metadata targets, create fallback | consumer slice (#4601 Slice D); a scoped id reaching an unmigrated resolver is refused, not rebound |
| Agent id construction | `format!("{agent_id}:{name}")` in websocket list/resize/create, activity, Server MCP | **unmigrated** (slice D) |
| Web runtime/terminal protocol name | opaque scoped id (`sessionWireNameAtom`), display name for UI | migrated; Web declares `session.scoped_id.v1` on `server.auth` and `client.auth` |
| CLI/MCP attach/kill/status | `session.scoped_id.v1` capability negotiation (#4832) | CLI negotiates on `sessions list/attach/kill` (refusing scoped ids if Server/Agent omits capability, passing `expected_instance_id` on kill); undeclared MCP hides external scoped rows and refuses `s1_…` ids with `Unsupported` / `scoped_session_capability_required` |
| Terminal stream/relay/P2P payloads | bare Session name | consumer slice |

## Consumer capability negotiation (#4832)

Scoped external Session ids (`s1_…`) are exposed and addressable only to
consumers that explicitly declare `session.scoped_id.v1`
(`CAPABILITY_SCOPED_SESSION_ID`) in `ClientAuthPayload.capabilities` during
`server.auth` or `client.auth`. Endpoints echo only supported negotiated
capabilities in `AuthResponsePayload.capabilities` (omitted when empty; unknown
future capabilities are ignored).

- **Undeclared consumers** keep legacy primary-only behavior:
  `server.session.list` (cached and `observe_live`), `server.sessions.changed`,
  P2P `client.sessions.list`, and `agent.session.list` omit external scoped
  rows; `server.session.attach`, `server.session.relay.begin`,
  `server.session.kill`, `client.session.attach`, `agent.attach`,
  `client.session.kill`, and `agent.session.kill` refuse decoded scoped ids with
  typed error kind/code `scoped_session_capability_required`
  (`SCOPED_SESSION_CAPABILITY_REQUIRED_CODE`).
- **Lookalike primary names** (such as `s1_lookalike_primary`) fail
  `decode_session_id` as scoped and continue to work on legacy primary paths.
- **Server relay** automatically declares `session.scoped_id.v1` on its
  internal `client.auth` attach/detach legs when relaying a decoded scoped id.
- **Declared consumers** (Web, updated CLI, and explicitly opted-in
  `nession-client` callers) receive canonical `s1_…` rows and may address them
  through the verified external resolver.
- **MCP** remains undeclared by default: inventory helpers omit external scoped
  rows unless explicitly opted in via `*_with_capability(..., true)`, and all
  MCP Session-addressing tools refuse decoded `s1_…` ids with
  `ToolErrorKind::Unsupported` and reason
  `scoped_session_capability_required`.

No code in this slice treats a client-supplied filesystem path as a target.
The scoped id contains no path field, and unknown fields are refused.

## Verification owners

- `crates/nession-protocol/src/contracts/session/tests.rs` — legacy round
  trip and name colons, stable/distinct scoped ids, malformed scoped ids with
  no fallback, unknown-field refusal, incomplete/invalid routes, no
  path/PID/socket field in the route JSON.
- `crates/nession-agent/src/session/identity.rs` — Agent legacy adapter,
  scoped refusal, primary alias.
- `crates/nession-agent/src/tmux/external.rs` — admitted inventory,
  deterministic incarnation, rename stability, stale-id refusal and guarded
  kill; proven by `tests/integration/tmux_discovery.rs`.
- `crates/nession-agent/tests/integration/server.rs` —
  `integration_scoped_attach_targets_only_the_admitted_external_server`
  (real disposable servers, input to the external pane, detach does not kill,
  equal-named primary untouched).
- `crates/nession-server/src/server/handler/tests/server_agent_session_update_v1.rs`
  — two same-name scopes stay distinct rows; half-scope refused.
- `crates/nession-server/src/registry/session.rs` — primary-only refresh
  preserves scoped rows.
- `crates/nession-server/tests/integration/db.rs` — scope round trip, legacy
  `NULL`, migration reopen idempotence.
- `crates/nession-server/tests/integration/session_registry.rs` —
  same-incarnation scope preservation, replacement inheritance refusal,
  Activity scope fence.
- `crates/nession-server/src/server/handler/mod.rs` — one canonical
  `session_agent_and_name` resolver over the protocol codec.
