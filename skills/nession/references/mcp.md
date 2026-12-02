---
name: nession
description: How to connect to Nession's MCP endpoint and use it correctly — bearer authentication, protocol eras, Tool discovery, the published product Skills and when to read one, why Tool schemas are authoritative, the stable result and error shapes, extension-contributed Tools, catalog revisions, and why semantics are identical across all three hosting modes.
---

# MCP

Nession's MCP surface exposes **business capabilities**, not a mirror of the
internal Protocol endpoints (`docs/architecture/mcp.md:3-7`). What you can do is
exactly what this endpoint advertises — nothing more is implied by the product.

## Connect and authenticate

- Transport: Streamable HTTP, `POST` to the MCP path, `/mcp` unless configured otherwise (`crates/nession-mcp/src/protocol.rs:22-23`).
- Every request carries `Authorization: Bearer <token>`; auth is checked before
  protocol handling, a wrong path is `404`, and a missing, malformed or wrong
  credential is `401` with `WWW-Authenticate: Bearer` and **no diagnostic body**
  (`crates/nession-mcp/src/service.rs:796-834`).
- The token belongs to the endpoint you dial: a Server-embedded endpoint requires
  the Server's token, an Agent-embedded endpoint requires that Agent's durable
  token, and each refuses the other's credential. Your inbound token is **never**
  forwarded to a backend, and no Tool mints or returns a credential
  (`docs/architecture/mcp.md:580-601,447-448,650-651`).
- A standalone host may be opted into `?token=…` for headerless clients
  (`allow_query_token`, default off). `token` is case-sensitive and URL-form decoded
  (`+` as `%2B`, `&` as `%26`); empty, malformed or repeated values fail, and a
  supplied header must present the same credential — conflicting credentials are
  refused, never fallen back through. Treat a URL credential as leaked into proxy
  logs (`crates/nession-mcp/src/service.rs:70-72,856-878`).
- A request carrying an `Origin` header is refused unless listed (default list
  empty); ordinary MCP clients send no `Origin`. Enabling MCP with an empty token
  refuses to start. Bounds: 4 MiB request bodies, a 60 s default per-call deadline,
  at most 16 concurrent executions
  (`crates/nession-mcp/src/service.rs:266-279,110-114`;
  `docs/architecture/mcp.md:631-633`; `crates/nession-mcp/src/protocol.rs:28-32`).

Two protocol eras are served and only these (`crates/nession-mcp/src/protocol.rs:9-20`):

- **`2026-07-28`** (primary): stateless — no `initialize`, no session id; each request
  declares `MCP-Protocol-Version`, `Mcp-Method`, and `Mcp-Name` on `tools/call`. A
  mismatched header is `400`/`-32020`, an unsupported version `400`/`-32022`, and
  GET/DELETE on the endpoint are `405`.
- **`2025-03-26`** (legacy): the `initialize` handshake with `Mcp-Session-Id`. A
  request omitting `MCP-Protocol-Version` is treated as this legacy era.

The published-Skills surface exists only from `2026-07-28` up
(`docs/architecture/mcp.md:450-488`; `crates/nession-mcp/src/service.rs:723-733`).

## Discover Tools — the schema is the contract

`tools/list` returns every Tool with both an `inputSchema` and an `outputSchema`.
A **mandatory** `outputSchema` is Nession's own rule, derived from the same typed
contract the backend returns; a Tool without a real output contract cannot register
(`crates/nession-mcp/src/tool.rs:9-13`; `docs/architecture/mcp.md:113-150`).

Treat the advertised schemas as authoritative. Argument objects are closed —
`additionalProperties: false` comes from the same type that parses them, so an
unlisted key is refused as `invalid_argument` (`crates/nession-mcp/src/tool.rs:102-123`).
A Tool you did not see is a Tool you do not have: an unknown Tool is a tool-level
argument error, not a transport failure (`docs/architecture/mcp.md:352-353`). A
capability absent from `tools/list` is not available over MCP even if the product
describes it (`references/architecture.md`).

The nineteen baseline Tools in this build (`crates/nession-mcp/src/tools/mod.rs:75-95`):

```text
nession_server_list_agents
nession_server_project_list          nession_server_project_get
nession_server_project_session_list  nession_server_project_session_create
nession_server_env_list              nession_server_env_get
nession_server_env_write             nession_server_env_delete
nession_server_session_env_binding_get
nession_server_session_env_binding_set
nession_server_session_env_binding_reapply
nession_agent_list_sessions          nession_agent_create_session
nession_agent_kill_session           nession_agent_get_session_metadata
nession_agent_update_session_metadata
nession_agent_session_capture        nession_agent_session_input
```

Most Tools return their structured reply as both text and `structuredContent`.
`nession_agent_session_capture` additionally appends native content blocks: a
readable text block for the captured screen/history and, for image modes, a
native MCP `ImageContent` PNG block. The base64 never appears in
`structuredContent`; the `image` descriptor carries only MIME, geometry and
byte length (`references/session.md`).

## Catalog revisions

Tools and Skills live in **one immutable catalog generation**, revision 1 upward
(`crates/nession-mcp/src/catalog.rs:1-30,154-210`):

- `tools/list`, `skills/list` and `skills/get` carry
  `_meta["nession/catalogRevision"]` (`crates/nession-mcp/src/service.rs:512-515,602-608,650-653`).
- Only an explicit host reconfiguration — an Extension install/enable/disable or
  a change to the advertised canonical name set — advances it. A Session being
  created, an Agent reconnecting, an Extension going idle, or a target merely
  becoming compatible/incompatible is **not** a catalog event: the public
  descriptor is the canonical one either way
  (`crates/nession-mcp/src/catalog.rs:17-21`; `docs/architecture/mcp.md:580-593`).
- `tools/list` and the Skill listings carry `ttlMs` 300000 and a private cache
  scope, so re-read rather than caching across a long task. A legacy session may
  receive `notifications/tools/list_changed`; a stateless modern client simply
  sees the new revision on its next `tools/list`
  (`crates/nession-mcp/src/protocol.rs:34-49`; `service.rs:348-359,506-508,599-601`).

## The published product Skills

A Tool is an operational interface; a **Skill is a capability's cognitive entry
point**. The endpoint publishes one product Skill per capability owner — the core
`nession` bundle plus at most one per registered Extension (for example
`nession-claude`) — never one per Tool, Agent, Session or project
(`crates/nession-mcp/src/skills.rs:1-8`; `lib.rs:39-51`).

- Capabilities advertise Tools, Resources and the Skills extension keyed
  `io.modelcontextprotocol/skills`; directory reads are deliberately **not** declared,
  because the manifest is static (`service.rs:440-473`).
- `skills/list` and `skills/get` return the same entry shape: the entry `uri`, the
  `name`/`description` frontmatter, and the file list with each `uri`, its
  `sha256:…` digest and byte size (`skills.rs:398-429`). `resources/list` and
  `resources/read` serve the packaged Markdown behind each URI as `text/markdown`
  (`skills.rs:76-78,416-438`). URIs are `skill://nession/SKILL.md` and
  `skill://nession/references/<name>.md`, readable through this endpoint with no
  source checkout.
- Listing is paginated (`page_size` default 32) with an opaque `{revision}:{offset}`
  cursor; a cursor from an older generation is refused with an explicit "restart
  the listing without a cursor" error, never silently reinterpreted
  (`protocol.rs:51-55`; `skills.rs:518-637`).
- A withheld bundle is observable: `_meta["nession/skillExclusions"]` names the
  contested root, its claimants and the reason `conflicting-claims`, and the
  capability's Tools stay advertised. There is no filesystem fallback —
  `skills/get` on an unpublished URI is refused, and `resources/read` answers
  "is not a published Nession knowledge file".
- The repository's development-time instruction assets, and the Skills belonging
  to the Agent you run inside, are a different surface and are not published here
  (`lib.rs:49-51`; `skill_assets.rs:9-15`).

## Where a capability Skill comes from

The endpoint publishes what it has **verified**, not what it was told. A
capability owner (an Extension running on an Agent) keeps the immutable Markdown
package and advertises only its identity in the contribution manifest: owner,
root, version, `sha256:` content digest, file count and byte size.

- A Server-hosted or standalone endpoint obtains those exact bytes over an
  authenticated internal lane from the owner (`agent.mcp.skill.fetch`) or, for a
  standalone host, from the Server's verified store (`server.mcp.skill.get`).
  There is no capability-specific Server build, no filesystem or URL source and
  no pre-installed bundle: nothing is published from a path you could point
  somewhere else.
- Before publishing, the receiver re-checks identity, the recomputed byte
  digest, the file count and size, and re-runs the package validator (paths,
  frontmatter, Markdown-only, reference closure). A digest is an integrity
  claim, never trust on its own.
- A capability whose package is not verified yet keeps its **Tools**: the Tool
  routing is independent of Skill publication. An announced-but-unavailable
  Skill simply does not appear, and a later refresh publishes it.
- A running standalone host re-reads the Server's manifest on a bounded interval
  (60 s by default; `[backend.server] skill_refresh_secs`, minimum 10 s, `0`
  disables) and republishes only when the Server's advertised state changed. An
  upgrade, uninstall or re-registration reaches it **without a restart**, and a
  package it cannot re-fetch stays on the copy it already verified.
- Several Agents advertising one identical package publish one Skill. Two
  different versions of one root publish neither — the contested root is
  withheld and reported as `conflicting-claims` — while every compatible Tool
  from both Agents keeps working. The core `nession` Skill is baseline
  knowledge: an Extension cannot claim or contest it.
- Removing the last registration that claims a package revokes it immediately,
  even though its bytes were cached and verified. A transfer that completes after
  that removal is discarded rather than republished.

**When to read one.** Read `skill://nession/SKILL.md` before operating a capability
you have not used, then the one reference that matches your task — not all of them
(`crates/nession-mcp/src/service.rs:460-466`). A `sha256:` digest proves
**integrity** only: the bytes you read are the bytes that were advertised. It is
not source trust and never authorizes executing what the content describes (`skills.rs:56-59`).

## Result and error shapes

One shape, in every hosting mode (`crates/nession-mcp/src/service.rs:753-784`):

- **Success:** `isError: false`, one text content block holding the reply as
  pretty JSON, and `structuredContent` carrying the same value conforming to that
  Tool's `outputSchema`.
- **A business refusal delivered as a reply** — `success: false`,
  `status: "error"`, or a non-empty top-level `error` — sets `isError: true` and
  carries **no** `structuredContent` (`crates/nession-mcp/src/tool.rs:136-153`).
- **Tool failure:** `isError: true` and the text body is exactly
  `{"error":{"kind":"…","message":"…"}}`; a tool-level failure is a `tools/call`
  result, not a JSON-RPC transport error (`error.rs:1-7`).

Stable `kind` spellings (`error.rs:26-40`): `invalid_argument`, `not_found`,
`unavailable`, `unsupported`, `timeout`, `conflict`, `backend`. `unsupported`
means the named target cannot serve this Tool under the approved public
contract; its `reason` distinguishes `tool_not_advertised`,
`tool_contract_incompatible`, `manifest_unvalidated`, `tool_retired` and
`tool_not_approved`. Do not retry an `unsupported` call against the same target:
either name a target whose contract is compatible, or wait for the owner to
publish and the target to adopt a new approved contract. `not_found` stays an
actual missing resource (or an unknown target of a baseline `nession_agent_*`
Tool), never "this Agent cannot serve this Tool". `conflict` means a precondition you
supplied is stale — a replaced Session incarnation or an old revision; re-read
instead of blind-retrying (`tools/nession_agent_get_session_metadata.rs:68-87`).
Executor limits: saturation returns `timeout` ("the MCP tool executor is saturated;
retry later"), a shutting-down executor returns `unavailable` (`service.rs:528-541`).
An execution timeout states the rule directly: a write may already have started or
completed, so inspect the affected state before retrying, and the timeout does not
imply rollback (`service.rs:747-751`).

## Three hosting modes, identical semantics

You cannot tell from a Tool result which host served it, by design
(`crates/nession-mcp/src/lib.rs:55-65`):

| Host | Cluster reads | Agent operations |
|---|---|---|
| Standalone | the configured Server | Server-routed by default, or one explicitly configured Agent in direct mode — never an implicit switch between them |
| `nession-server` embedded | the Server's registry and Project store | brokered to the named Agent, which must be online |
| `nession-agent` embedded | the Server this Agent reports to, else `unavailable` | this Agent only |

A temporarily offline target keeps its Tools listed and answers a truthful
`unavailable`; the endpoint never drops them or swaps in a weaker schema, and a
Server-owned Tool on a Server-less Agent answers `unavailable` rather than
substituting local state (`docs/architecture/mcp.md:353-356,603-605`).

## Extension-contributed Tools

An Extension's Tools are composed into the same catalog and advertised after the
baseline under the same typed contract (`crates/nession-mcp/src/tools/mod.rs:36-41`).

- **One public contract per name.** A public Tool name is approved once by the
  source-pinned canonical owner catalog
  (`crates/nession-mcp/catalog/mcp-owner-contracts.v1.json`), independent of
  registration order, node count or Agent version. `tools/list` advertises that
  canonical input/output schema, never a target's copy
  (`crates/nession-mcp/src/canonical.rs:121`; `docs/architecture/mcp.md:491-520`).
- **Compatibility is per Tool, per target.** Same owner, name and routing plus
  input and output schemas equal after normalization (object key order and
  `description`/`title`/`$schema`/`$comment`/`examples` are ignored) is
  compatible. A changed input/output/routing/owner, a retired name or an
  unvalidated manifest is not; none of them makes the Tool public under a
  different contract, and none makes it disappear from a compatible target
  (`crates/nession-mcp/src/canonical.rs:251-257`).
- **Every call executes on an explicitly resolved owner.** A per-Agent
  contributed Tool requires a non-empty `agent_id`
  (`catalog.rs:82-91,133-152`; `provider.rs:168-188`); a resource-routed read
  may omit it and let the routing host search the authorized Agents (#4767). An
  explicitly named Agent is never substituted, and there is **never** a
  cross-Agent fallback.
- A routing host executes nothing itself; it forwards to the owning Agent(s)
  after validating arguments against the canonical schema
  (`provider.rs:129-135`). A per-Agent call is dispatched exactly once to the
  Agent named; a resource-routed read may fan out to its authorized candidates.
  A rejected or timed-out mutation is never replayed.
- Refusals are explicit: an unknown Agent is `unavailable` (`agent_unknown`),
  an offline Agent is `unavailable` (`agent_offline`), a manifest this host
  cannot validate is `unsupported` (`manifest_unvalidated`), a Tool the target
  does not advertise is `unsupported` (`tool_not_advertised`), a different
  semantic contract is `unsupported` (`tool_contract_incompatible`), a retired
  name is `unsupported` (`tool_retired`), and a foreign owner claiming the name
  is `unsupported` (`tool_not_approved`). A registration that changes between
  the compatibility check and the send is `unavailable`
  (`capability_generation_changed`). None of these is `not_found`
  (`docs/architecture/mcp.md:522-572`).
- Contributions reach other hosts through a typed Tool manifest carrying the
  provider identity and both schemas at manifest version 1
  (`crates/nession-protocol/src/contracts/mcp/v1.rs:17,23-105`). A standalone host
  adopts the Server's validated manifest at startup; a Server that cannot supply
  it leaves the baseline catalog only — contributed Tools are never invented
  (`crates/nession-mcp/src/standalone.rs:255-303`).
- The retired raw transcript Tool remains retired: an old Agent announcing it
  does not make it public or routable through a new host
  (`docs/architecture/mcp.md:505-508`).
- Providers are never enumerated by `tools/list` or `tools/call`, and a rejected catalog
  update keeps the previous generation (`lib.rs:27-35`).

## Not provided

No Resources beyond the published Skill files, and no Prompts, Tasks, subscriptions,
terminal PTY streaming, previews or attach flow over MCP: attaching to a terminal is
an interactive action, not a Tool (`docs/architecture/mcp.md:644-651`).

## Provenance and version scope

Read in this tree: `crates/nession-mcp/src/lib.rs`, `service.rs`, `catalog.rs`,
`provider.rs`, `protocol.rs`, `tool.rs`, `error.rs`, `skills.rs`,
`skill_assets.rs`, `standalone.rs`, `tools/mod.rs`,
`crates/nession-protocol/src/contracts/mcp/v1.rs`,
`crates/nession-agent/src/server/mcp.rs`, `crates/nession-claude-code/src/tools/mod.rs`,
`docs/architecture/mcp.md`, `skills/nession/SKILL.md`, and the packaged
`rmcp-3.9.0` model for the extension identifier.

Verified against workspace version `1.2.0` (`Cargo.toml:23`), newest observed
release tag `v1.2.0`; the endpoint reports that version in `initialize`
(`crates/nession-mcp/src/service.rs:467-472`). The nineteen baseline Tools and the
Skills wire surface (`skills/list`, `skills/get`, `resources/read`,
`extensions["io.modelcontextprotocol/skills"]`) are this build's; any
extension-contributed Tool you see is owned by one registered Agent and is
versioned separately from this bundle. The canonical owner catalog and the
per-Tool compatibility resolver landed with `#4825`.
