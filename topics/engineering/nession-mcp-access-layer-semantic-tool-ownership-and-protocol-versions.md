---
title: "Nession MCP access layer semantic tool ownership and protocol versions"
description: "Server/Agent business Tools plus extension-contributed capabilities behind a flat startup registry, one source-pinned canonical contract per public Tool evaluated per target, bounded resource-first Agent routing, verified product-Skill publication, typed multimodal Session capture/input with native image content, 2-release compatibility window governance with non-business protocol hints envelope and content-addressed catalog fingerprints, and dual-era MCP 2026-07-28 / 2025-03-26 hosting"
topic: engineering
categories: ["architecture", "protocol", "agent", "integration", "ownership"]
status: verified
created_at: 2026-11-11T13:15:17Z
updated_at: "2026-12-29T08:55:23Z"
sources: ["https://github.com/BestNathan/nession/issues/3264", "https://github.com/BestNathan/nession/pull/3289", "https://github.com/BestNathan/nession/blob/a571cbc810e9ed6f9c3633ce4f0c0c02c70cefa6/docs/architecture/mcp.md", "https://github.com/BestNathan/nession/blob/a571cbc810e9ed6f9c3633ce4f0c0c02c70cefa6/crates/nession-mcp/src/tools/mod.rs", "https://github.com/BestNathan/nession/blob/2909dcbb0ad65c9e9bff4c874a36f2a8de29918f/docs/architecture/mcp.md", "https://github.com/BestNathan/nession/pull/3493", "https://github.com/BestNathan/nession/blob/e5284b019fd8d4b0206361dd53d206042a35bcc2/docs/architecture/claude-code-mcp.md", "https://github.com/BestNathan/nession/issues/4767", "https://github.com/BestNathan/nession/pull/4769", "https://github.com/BestNathan/nession/blob/862a25103e23e872d7a47a9451f497cba47d4495/docs/architecture/mcp.md", "https://github.com/BestNathan/nession/blob/862a25103e23e872d7a47a9451f497cba47d4495/crates/nession-mcp/src/distributed.rs", "https://github.com/BestNathan/nession/blob/862a25103e23e872d7a47a9451f497cba47d4495/crates/nession-protocol/src/contracts/mcp/v1.rs", "https://github.com/BestNathan/nession/issues/4768", "https://github.com/BestNathan/nession/pull/4770", "https://github.com/BestNathan/nession/blob/a5d353e8739fc99f2e9d6213f0569ee791d6c8b1/docs/architecture/mcp.md", "https://github.com/BestNathan/nession/issues/4729", "https://github.com/BestNathan/nession/pull/4805", "https://github.com/BestNathan/nession/blob/6bb97543747a0aec7d2574de448523ec186d4202/docs/architecture/mcp.md", "https://github.com/BestNathan/nession/issues/4825", "https://github.com/BestNathan/nession/pull/4849", "https://github.com/BestNathan/nession/blob/74b608ea3ee7bf669ee04e2b7a144d6beb0dd73f/docs/architecture/mcp.md", "https://github.com/BestNathan/nession/blob/74b608ea3ee7bf669ee04e2b7a144d6beb0dd73f/crates/nession-mcp/src/canonical.rs", "https://github.com/BestNathan/nession/blob/74b608ea3ee7bf669ee04e2b7a144d6beb0dd73f/crates/nession-mcp/catalog/mcp-owner-contracts.v1.json", "https://github.com/BestNathan/nession/blob/74b608ea3ee7bf669ee04e2b7a144d6beb0dd73f/crates/nession-mcp/src/distributed.rs", "https://github.com/BestNathan/nession/blob/74b608ea3ee7bf669ee04e2b7a144d6beb0dd73f/crates/nession-server/src/server/extension_tools.rs", "https://github.com/BestNathan/nession/blob/74b608ea3ee7bf669ee04e2b7a144d6beb0dd73f/crates/nession-protocol/src/contracts/mcp/v1.rs", "https://github.com/BestNathan/nession/issues/4860", "https://github.com/BestNathan/nession/pull/4866", "https://github.com/BestNathan/nession/blob/6f83473fa5c16d2a26a8485cf8664b45ade67059/docs/architecture/mcp.md", "https://github.com/BestNathan/nession/blob/6f83473fa5c16d2a26a8485cf8664b45ade67059/crates/nession-mcp/src/tool.rs", "https://github.com/BestNathan/nession/blob/6f83473fa5c16d2a26a8485cf8664b45ade67059/crates/nession-agent/src/session/capture/mod.rs", "https://github.com/BestNathan/nession/blob/6f83473fa5c16d2a26a8485cf8664b45ade67059/crates/nession-agent/src/session/scoped_input.rs", "https://github.com/BestNathan/nession/blob/6f83473fa5c16d2a26a8485cf8664b45ade67059/crates/nession-common/src/logging.rs", "https://github.com/BestNathan/nession/issues/5196", "https://github.com/BestNathan/nession/blob/d239d76297b9e68846e12abe221cddef60f71870/docs/architecture/mcp.md", "https://github.com/BestNathan/nession/issues/5677", "https://github.com/BestNathan/nession/pull/5684", "https://github.com/BestNathan/nession/blob/bdf1361cb8d42b4f57eba6099b4ab71e557f8be0/docs/architecture/mcp.md", "https://github.com/BestNathan/nession/blob/bdf1361cb8d42b4f57eba6099b4ab71e557f8be0/docs/architecture/protocol.md", "https://github.com/BestNathan/nession/blob/bdf1361cb8d42b4f57eba6099b4ab71e557f8be0/crates/nession-protocol/src/kernel/hints.rs", "https://github.com/BestNathan/nession/blob/bdf1361cb8d42b4f57eba6099b4ab71e557f8be0/crates/nession-mcp/catalog/mcp-tool-lifecycle.v1.json", "https://github.com/BestNathan/nession/blob/bdf1361cb8d42b4f57eba6099b4ab71e557f8be0/scripts/mcp-compat-gate.mjs", "https://github.com/BestNathan/nession/issues/5700", "https://github.com/BestNathan/nession/pull/5703", "https://github.com/BestNathan/nession/blob/8387d34c4b70b44193f8579b223f029d3142f7f0/crates/nession-mcp/src/service.rs", "https://github.com/BestNathan/nession/blob/8387d34c4b70b44193f8579b223f029d3142f7f0/crates/nession-mcp/tests/integration/skills.rs", "https://github.com/BestNathan/nession/issues/5712", "https://github.com/BestNathan/nession/pull/5716", "https://github.com/BestNathan/nession/blob/7de6e2b877706d1f72ae178c35a20528270d50af/docs/architecture/mcp.md", "https://github.com/BestNathan/nession/issues/5767", "https://github.com/BestNathan/nession/pull/5776", "https://github.com/BestNathan/nession/blob/339949b6b0a85c627b21176a8a32a1108c3e52ed/docs/architecture/chrome-runtime.md"]
---

# Nession MCP access layer semantic tool ownership and protocol versions

## Decision

MCP is an **application access layer** that exposes business capabilities to
AI, not a 1:1 projection of Nession Protocol endpoints. The semantic owner of a
Tool is the owner of the authoritative state or action, independent of where
the endpoint runs or how a request routes.

- **Catalog:** the Server/Agent business Tools (seventeen at the #3264
  baseline, nineteen with the #4860 Session capture/input pair) plus explicitly
  composed Extension contributions. `tools/list` and
  the validated manifest are authoritative; documentation does not fix the
  count. Per-Agent contributed Tools require an explicit non-empty `agent_id`.
  A read Tool may instead declare `routing: resource_search` or
  `resource_list`, which makes `agent_id` optional for that Tool (#4767). The
  eight #565 Protocol-mirror projections were removed from MCP; their Protocol
  routes and Web/CLI behavior remain.
- **One canonical contract per Tool (#4825):** every public Tool name has
  exactly one approved typed input/output contract, selected by the generated,
  source-pinned owner inventory
  (`crates/nession-mcp/catalog/mcp-owner-contracts.v1.json`, embedded as data)
  rather than by registration order or Agent version. Compatibility is evaluated
  **per Tool and per target** — owner, name and routing must match and the
  normalized input/output schemas must be equal (annotation-only metadata is
  ignored) — so an unchanged Tool stays usable on an older Agent while a changed
  Tool is `unsupported` (`tool_contract_incompatible`) only on the target that
  advertises it. This supersedes #3778's whole-manifest same-name equality
  rejection while keeping its authorization, typed-contract and one-semantic-owner
  invariants. A malformed manifest is `unsupported` (`manifest_unvalidated`); an
  unknown or offline Agent is `unavailable`; a per-Agent call executes once, on
  its explicit owner, with no cross-Agent fallback, no replay of a rejected or
  timed-out mutation, and no release-version gate.
- **Product Skills (#4579/#4768):** the same immutable catalog generation also
  publishes one product Skill per capability owner — the core `nession` bundle
  plus at most one per registered Extension. The bytes stay with the owner; the
  Server and standalone hosts obtain, verify and cache them over authenticated
  internal lanes, without adding a public Tool. The model is
  [Capability Skill publication and cross-host distribution](nession-mcp-capability-skill-publication-and-cross-host-distribution.md).
- **Structure:** one `crates/nession-mcp/src/tools/<tool_name>.rs` per Tool,
  flat with no nested owner directories. Each module owns its name,
  description, typed `serde` arguments, emitted JSON Schema (generated from the
  same type, including `additionalProperties: false`) and focused tests.
  `tools/mod.rs` only declares modules and registers handlers with one
  `ToolRegistry` built once at service startup; duplicates fail startup and
  there is no central `match name` dispatch.
- **Routing:** the Agent owns Session lifecycle and live state even when the
  caller arrives through the Server. The Server owns Agent discovery,
  authorization and routing through its command broker. Standalone hosts route
  Agent Tools through the Server's canonical route by default; an explicit
  direct-Agent mode may be configured, with a target check and no implicit
  fallback. Agent-embedded hosts use their local SessionManager and refuse any
  other Agent id.
- **Resource-first extension reads (#4767):** a resource-routed Tool may be
  called without `agent_id`. A named Agent remains the only target; a canonical
  `agent_id:session_name` routes directly. Without an Agent, the routing host
  owns a bounded fan-out (at most 32 Agents, online first; 8 concurrent, 5 s
  per Agent, 15 s total), merges a stable source-scoped listing, and reports
  provider-neutral `state`, `candidates` and typed `coverage`. Each in-scope
  Agent gets a coverage row with a bounded reason (`searched`, `unsupported`,
  `unavailable` or `error`); `complete` is true only when every candidate
  answered, and the legacy `searched_agents` / `unavailable_agents` lists remain
  the compatible projection. Duplicate matches are `ambiguous`; unsupported,
  unknown, offline, timeout or errored Agents make a search incomplete, never a
  false global `not_found`, and resource absence is `not_found` only when a
  searched owner says the resource is missing; a changed provider revision is a
  conflict. A
  client-supplied cursor is untrusted and is bounded/deduplicated. The catalog
  refuses a resource-routed descriptor whose closed output schema cannot carry
  the envelope, so `structuredContent` cannot leave the advertised contract.
  The owning Agent still validates arguments and enforces its authorized
  filesystem roots; the routing layer does not become a second resource owner.
- **Session parent (#4729):** both existing create Tools
  (`nession_agent_create_session`, `nession_server_project_session_create`)
  accept the same optional typed `parent: { session_id, instance_id }`, and
  both existing list Tools project it with the instance identity. It is
  creation-time context, not authority; a requested parent missing from the
  Agent-confirmed reply is a readback-before-retry partial outcome. No new Tool
  or CLI command is introduced.
- **Session observation and input (#4860):** two Agent-owned Tools expose the
  existing terminal without creating a second terminal authority.
  `nession_agent_session_capture` requires `agent_id`, `name` and the
  caller-observed `expected_instance_id` and serves `mode: text | image | both`
  (default `text`) from one immutable active-pane snapshot. `image` and `both`
  return a native MCP `ImageContent` PNG rendered deterministically from the
  styled grid; `structuredContent` carries only typed metadata and never base64.
  Capture is a read-only Observer — no attach, lease acquisition or resize — and
  bounded `history_lines` is text-only, dropped oldest-first at a row boundary
  rather than cropping the visible screen. `nession_agent_session_input` writes
  an ordered literal-text and allowlisted-key batch through the existing Session
  writer under the ControlLease. A competing controller is refused by default;
  `take_control=true` uses the canonical acquisition and fences the previous
  generation. Without an attached Web client the Agent temporarily attaches at
  the observed geometry and releases only its own lease generation. `applied`
  means the bytes reached the PTY, never that a command ran. Both Tools use a
  typed `ToolReply` envelope: legacy value replies keep their text and
  structured shape, and a native image is appended as a content block while
  `structuredContent` remains the declared outputSchema value. The Server relay
  owns `server.session.capture` / `server.session.input`; Agent-embedded and
  direct standalone hosts use `agent.session.capture` /
  `agent.session.input`. An unsupported target is an explicit `unavailable`, not
  a local fallback. The shipped logging filter caps the `rmcp` SDK target at
  INFO so Tool payloads never enter diagnostics.
- **Protocol:** the endpoint is dual-era and claims exactly two revisions.
  `2026-07-28` is stateless: `server/discover`, per-request `_meta` version and
  client identity, `MCP-Protocol-Version` / `Mcp-Method` / `Mcp-Name`
  consistency (mismatch is `400`/`-32020`), unsupported versions as `-32022`
  with the supported list, no `initialize` and no `Mcp-Session-Id`.
  `2025-03-26` keeps the legacy `initialize` handshake, session lifecycle, GET
  SSE stream and `DELETE` termination. The wire grammar is owned by the
  official Rust `rmcp` SDK, driven through hyper on a host's already-accepted
  connection; Nession keeps its own ToolHandler/ToolRegistry.
- **Security and limits:** inbound bearer auth is endpoint-owned and
  fail-closed (#3440): a Server-hosted MCP verifies the Server Token, an
  Agent-hosted MCP verifies that Agent's durable Agent Token, and each refuses
  the other value. A request presenting a browser `Origin` is refused unless it
  matches `[mcp] allowed_origins` (empty by default). The Host allowlist derives
  from the listener bind and is disabled for an unspecified bind, where bearer
  auth and the Origin policy remain the boundary. Request bodies (4 MiB),
  header read time, tool deadlines and concurrent executions are bounded. No
  MCP Tool mints or returns a P2P credential.

## Context and evidence

The contract landed with #3264 (PR #3289, merged to main as `a571cbc`; staging
`00fd6c62`). `docs/architecture/mcp.md` owns the current architecture and the
removed-Tool migration table. Acceptance evidence: SC-01/SC-08 were recorded by
the trusted Agent acceptance at the exact PR head; SC-02 through SC-07 are
source-aligned Cases at the exact merged staging SHA, including an official
`rmcp` client in both protocol eras, real Server/Agent/Standalone routing,
Origin/auth/timeout negatives and SIGTERM shutdown.

#4825 (PR #4849, merged to staging as `74b608ea3`) replaced the #3778
whole-manifest same-name equality rule with the source-pinned canonical owner
catalog. The catalog is generated from the owning `ToolHandler` descriptors
into `crates/nession-mcp/catalog/mcp-owner-contracts.v1.json`, checked in, and
embedded as data by `CanonicalOwnerCatalog::builtin()`; `canonical.rs`
normalizes annotation-only metadata and fingerprints every contract,
`extension_tools.rs` evaluates each registered target per Tool with a
registration generation and refuses a superseded generation before dispatch,
and `distributed.rs` maps those capability facts to typed per-Agent coverage
while preserving the legacy projections. The canonical narrative is
`docs/architecture/mcp.md` sections "The source-pinned canonical owner catalog
(#4825)" and "Per-Agent capability facts and dispatch". Acceptance: SC-01 and
SC-04 were re-attested by the trusted read-only Agent at the exact PR head
`46c3dbd12` (run 46699738978). SC-02 and SC-03 passed as staging Cases at
`74b608ea3` (run 46701332611): SC-02 downloaded the public v1.1.0 linux-amd64
release asset, verified its pinned SHA-256, and ran it beside the candidate
Agent in both registration orders through reconnect, upgrade and downgrade;
SC-03 proved the typed coverage, ambiguity and not-found boundaries.

The Session authority used by the Agent-owned Tools is described by
[Session metadata and display identity ownership](session-metadata-and-display-identity-ownership.md):
both the Server and MCP route Session work to the owning Agent rather than
creating a second authority. The bearer each host verifies is described by
[Endpoint-owned Server and Agent tokens](endpoint-owned-server-and-agent-tokens.md).

#4860 (PR #4866, exact head `6f83473fa`) added the two Agent-owned Session
Tools and the typed multimodal result boundary. They reuse the existing Agent
Session runtime, ControlLease generations and durable tmux instance fencing
rather than opening a private tmux path; real private-tmux tests prove text
normalization, bounded and alternate-screen history, PNG/text snapshot
agreement, explicit Enter, invalid-batch refusal, stale-incarnation conflict
and competing-controller handoff/fencing. A cross-host wire test exercises the
Server-embedded, Agent-embedded, Server-routed standalone and explicit
direct-Agent standalone clients, including native image content and the
diagnostics cap. Its source-aligned SC-06 staging Case
(`e2e/acceptance/cases/4860/SC-06/`) runs that proof at the exact merged staging
SHA.

The product-Skill cognitive surface (`skills/list`, `skills/get` and file reads
from `2026-07-28` up) and the verified package distribution that feeds every
hosting mode are described by
[Capability Skill publication and cross-host distribution](nession-mcp-capability-skill-publication-and-cross-host-distribution.md).
It publishes first-party capability packages only; Agent-runtime and development
instruction Skills are a different surface.

Claude Code's own MCP client configuration is a **separate owner**. The
Session-scoped inventory, explicit bounded discovery, local/project mutation and
one-click Nession registration are described by
[Claude Code MCP configuration and Nession onboarding](claude-code-mcp-configuration-and-nession-onboarding.md).
That integration reads and writes Claude's configuration; it does not add to or
change the Tool catalog owned here, and the Nession endpoint keeps its own
inbound authentication.

The [Coding Agent Runtime integration standard](coding-agent-runtime-integration-standard.md) applies this
ownership model to the proposed provider-neutral Session extension in #4949.

## Standard MCP Apps and explicit behavior metadata (#5196)

The owner approved the three read-only embedded views in the published
prototype. The source-pinned implementation under PR review extends the
existing Agent list, Agent-scoped Session list and Session capture Tools
with optional standard MCP Apps resource metadata. Tool annotations carry
four explicit standard booleans and are reviewed against reachable handler
effects. Annotations do not grant authorization.

A read-only capture observes existing durable tmux identity; it never
initializes a missing identity. A Server-routed Session observation uses
the existing scoped query without registry reconciliation or ENV binding
cleanup. The prior force-reconciliation behavior remains available to
existing Web and Project callers. Older Servers that cannot acknowledge
the read-only live observation are reported unavailable.

The same Web installation builds three independently inlined HTML
resources. The complete manifest ties the bytes to the source SHA; the
MCP binary embeds only the matching verified build. Artifact-free source
builds advertise no Apps resources. Standard host capability negotiation,
resource MIME/CSP and content-addressed URIs govern optional UI. A view
uses the same original Tools for local navigation and refresh, preserving
exact Session identity and discarding state on teardown.

The [canonical architecture](https://github.com/BestNathan/nession/blob/d239d76297b9e68846e12abe221cddef60f71870/docs/architecture/mcp.md#mcp-apps-and-behavior-annotations-5196)
records the handler inventory, build ownership and source proof boundaries.
The implementation is under PR review. Real ChatGPT compatibility requires
separate authorized staging host evidence and has not been established.

## Compatibility window governance, envelope hints and discovery refresh (#5677)

Merged to `main` via [PR #5684](https://github.com/BestNathan/nession/pull/5684)
(`bdf1361cb8d42b4f57eba6099b4ab71e557f8be0`), this adds durable lifecycle
governance, non-business protocol envelope hints, and deterministic discovery
refresh across both MCP eras:

- **2-release minimum deprecation compatibility window:** replacing, renaming,
  or retiring any public MCP Tool keeps a deprecated compatibility alias for at
  least 2 consecutive minor releases (`v1.N` deprecated, `v1.(N+1)` retained,
  `v1.(N+2)` eligible for retirement). Accelerated removal requires an explicit
  `security_exception` citing an approved security Issue or GHSA advisory.
  `crates/nession-mcp/catalog/mcp-tool-lifecycle.v1.json` is the checked-in
  lifecycle ledger (`active` / `deprecated` / `retired`) enforced fail-closed by
  `mcp-tool-compatibility` and its 10-fixture selftest
  (`scripts/mcp-compat-gate.mjs`).
- **Single canonical resolver (zero bypass) and retired tombstones:** deprecated
  aliases route through the exact same canonical resolver, validation pipeline,
  Project Context Resolver, and authorization checks as their replacement (for
  example, `nession_server_project_session_create`, deprecated `1.6.0` →
  scheduled removal `1.8.0`, delegates directly to `nession_session_create`).
  Retired identities remain in the ledger (`nession_agent_create_session` under
  security exception `#5546`, `nession_claude_get_transcript` under `#4767`, and
  pre-1.0 `#3264` removals); calling one returns `isError: true`,
  `kind: "unsupported"`, `reason: "tool_retired"`, structured
  `_meta["nession/hints"]`, and omits `structuredContent` instead of returning
  an opaque `"unknown tool"`.
- **Non-business protocol envelope hints:** canonical `snake_case`
  `ProtocolHint` and `DeprecationNotice` types in
  `crates/nession-protocol/src/kernel/hints.rs` attach additively on
  `ContractSupport`, `McpToolDescriptor`, and `McpToolCallReply`, leaving
  `Message<T>` framing pinned at 4 fields (`msg_type`, `id`, `timestamp`,
  `payload`), `outputSchema` / `structuredContent` pure business data, and
  JSON-RPC top-level keys strictly standard (`jsonrpc`, `id`, `result`,
  `error`). Standard MCP projections carry `_meta["nession/deprecation"]` and
  a `[DEPRECATED since <ver>; use \`<replacement>\`; scheduled removal in <ver>]`
  description prefix on `tools/list`, and `_meta["nession/hints"]` plus an
  appended `[DEPRECATION NOTICE]` `ContentBlock::Text` on `tools/call`.
- **Dual-era discovery refresh and cold-boot convergence:** stateful
  `2025-03-26` advertises `capabilities.tools.listChanged: true`, registers the
  session peer on `initialize` (so catalog swaps before the first `tools/list`
  still notify), tolerates broadcast lag, and emits SSE
  `notifications/tools/list_changed`. Stateless `2026-07-28` serves bounded
  `ttlMs` (`60_000`) with `CacheScope::Private` and a content-addressed
  `_meta["nession/catalogFingerprint"]` (`sha256:...` over sorted tool names,
  normalized schemas, deprecation metadata, and behavior annotations, stable
  across restarts). Standalone cold-boot uses bounded backoff (`1s, 2s, 4s, 8s`)
  before settling to steady-state `skill_refresh_secs` polling.

See the canonical
[MCP compatibility window architecture](https://github.com/BestNathan/nession/blob/bdf1361cb8d42b4f57eba6099b4ab71e557f8be0/docs/architecture/mcp.md#compatibility-window-governance-envelope-hints--refresh-5677)
and
[protocol envelope hints section](https://github.com/BestNathan/nession/blob/bdf1361cb8d42b4f57eba6099b4ab71e557f8be0/docs/architecture/protocol.md#non-business-envelope-hints-and-deprecation-metadata-5677).

## MCP Resources discovery and entry Tool pointers (#5700)

Merged to `main` via [PR #5703](https://github.com/BestNathan/nession/pull/5703) (`8387d34c4b70b44193f8579b223f029d3142f7f0`), `initialize.instructions` for `2026-07-28`-era peers directs standard MCP clients to `resources/list` and `resources/read` (`skill://...`) and dynamically enumerates active published `skill://<name>/SKILL.md` entry URIs from the catalog snapshot (keeping `skills/list` only as an optional extension mention). Seven entry Tools (`nession_session_create`, `nession_agent_session_input`, `nession_coding_agent_enter`, `nession_coding_agent_list_providers`, `nession_claude_enter`, `nession_chrome_start`, `nession_chrome_navigate`) cite concise canonical `skill://...` URIs validated deterministically against the published catalog. Legacy `2025-03-26` peers receive strictly Tools-only capabilities and instructions. By owner decision, `tools/list` exposes zero skill-reading, docs, or help MCP tools (asserted deterministically across both baseline tools and `mcp-owner-contracts.v1.json`), with no workarounds for clients lacking MCP Resources support.

## Browser-level remote access MCP boundary (#5712, updated by #5767)

With PR [#5716](https://github.com/BestNathan/nession/pull/5716) (`7de6e2b877706d1f72ae178c35a20528270d50af`), Chrome briefly exposed 25 `nession_chrome_*` MCP tools (adding `nession_chrome_auth_status` and `nession_chrome_auth_request`). With [#5767](https://github.com/BestNathan/nession/issues/5767) (PR [#5776](https://github.com/BestNathan/nession/pull/5776), `main` `339949b6b0a85c627b21176a8a32a1108c3e52ed`), `nession_chrome_auth_request` is retired as a tombstone (`status: "retired"`, `replacement: "nession_chrome_tab_open"`, `since: "1.6.0"`, `removal_version: "1.8.0"`, `security_exception: "https://github.com/BestNathan/nession/issues/5767"`) in `crates/nession-mcp/catalog/mcp-tool-lifecycle.v1.json`, bringing active Chrome tools to **24** (39 baseline + 24 Chrome = 63 dynamic total in standalone discovery tests). `chrome.auth-decide` and `chrome.auth-revoke` are retired, and `crates/nession-server/src/server/handler/relay.rs` no longer stamps `browser_client_id` as `authenticated_principal`.

The packaged MCP Apps inventory retains 7 standalone single-file HTML resources with `ui://nession/chrome-auth.html` bound to `nession_chrome_auth_status`. The simplified read-only `chrome-auth` view displays synced `readiness`, `default_profile`, `owned_tab_count`, and optional domain allowlist state/entries (`domain_allowlist_enabled`, `allowed_domains`) with zero approval/deny/revoke buttons or `handoff_url_path` queue.

Related knowledge:
- [Nession Agent-owned Chrome runtime and attachment generations](nession-agent-owned-chrome-runtime-and-attachment-generations.md)
- [Chrome Workspace application and shared remote page control](../web/chrome-workspace-application-and-shared-remote-page-control.md)

## Limits and when to revisit

- The service publishes first-party Skill resource files and the optional MCP Apps resources described above. Prompts, Tasks, MRTR, subscriptions, live terminal PTY streaming and attach flows remain outside the MCP surface.
  Only the base semantics of the two claimed versions are supported.
- The `Mcp-Param-{Name}` header mechanism (from `x-mcp-header` schema
  annotations) is implemented and tested, but no baseline Tool annotates a
  parameter today; adding one is a Tool-local schema change plus header tests.
- Legacy `2025-03-26` sessions use the SDK's in-memory session manager; there
  is no cross-instance session store. Modern requests are stateless.
- The published product Skills are first-party capability packages only; user,
  project and Agent-runtime Skills are not published through MCP, and one
  transferred package must fit one internal message.
- There is no multiple-contract versioning or owner-authored adapter (Phase 2).
  A target advertising a changed contract must upgrade before it can serve that
  Tool; its unchanged Tools stay routable meanwhile, and compatibility never
  depends on comparing release versions.
- Real external MCP client cache refresh behavior after production rollout requires separate post-deploy observation.
- Revisit if a future revision adds required discovery/header semantics, if a
  Server-owned cluster-index Tool is approved as a separate need, or if the
  Host allowlist policy changes for non-loopback deployments.
