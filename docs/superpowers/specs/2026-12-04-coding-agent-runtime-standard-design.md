# Coding Agent Runtime integration standard

This design records the original delivery and acceptance. The current provider
contract and history ownership are in the [Coding Agent architecture](../../architecture/coding-agent.md).

Design for review under [Requirement #4949](https://github.com/BestNathan/nession/issues/4949). The first native provider is tracked in [#4950](https://github.com/BestNathan/nession/issues/4950).

## Ownership and dependency direction

The owning Nession Agent executes each common operation through one Coding Agent Service. The new `nession-coding-agent` crate owns the domain, adapter contract, service, Protocol Unit DTOs, and MCP Tool contributions. The Agent composition root supplies Session admission, local process and pane evidence, authorized execution context, and registered provider adapters. Those adapters translate native facts into the common model. A native provider depends on the common contract, and the common crate depends on no concrete provider or Agent binary.

WebSocket dispatch and MCP ToolHandlers call the same service. The Server and standalone MCP hosts use existing discovery, authorization, manifest resolution, and forwarding. The Protocol Kernel owns envelopes, descriptors, and version negotiation. The existing Session runtime owns terminal capture, input, and control leases. Agent-side service admission is shared across transport entry points, including paths that enter below the relayed WebSocket scheduler.

This adds an extension to the [Session-first product model](../../design/product-model.md). The existing [AIConversation projection](../../architecture/ai-conversation.md) remains the Web presentation model. A consumer translates the common page into that projection and preserves unknown item kinds and completeness. Native records remain provider-owned. Existing [Claude Code MCP](../../architecture/claude-code-mcp.md) and [AGY staging contracts](https://github.com/BestNathan/nession/issues/4873) continue through their own extensions. ACP is an optional implementation choice within a native adapter.

## Targets, observation, and capability

- A Session target carries an explicit `agent_id` and Session name. Mutation DTOs use the top-level string `session`, matching the [existing Agent scheduler](../../../crates/nession-agent/src/connection/server_client.rs). Route adapters resolve the canonical owner and use the same local Session key. The owning Agent validates the Session name and caller-observed `expected_session_instance_id` before any side effect.
- A runtime reference adds provider ID and an opaque runtime instance ID to the Session incarnation. Runtime identity changes on process replacement. Discovery requires verified local process and pane membership. A manual TUI launch can be observed through the same evidence. Multiple plausible matches yield ambiguity.
- A conversation reference binds provider ID, owner Agent ID, opaque storage scope, and opaque native conversation ID. A storage scope resolves under the caller's authorized OS user, HOME and Sandbox context, independent of a live Session. Public references expose identifiers. The Agent retains process details, native paths and socket addresses locally.
- Each provider descriptor reports identity, supported operations, implementation mode (native, terminal emulated, unsupported), current availability, and bounded reasons. The manifest and Tools describe the registered contract. Discoverability and readiness are live observations.
- A runtime observation records process presence, activity, binding, provenance, observation time and freshness independently. Missing evidence yields unknown, and stale binding remains distinguishable from unbound or unsupported. A verified binding includes the exact conversation reference.

## Common v1 contracts

Each row has its own source-owned typed request and reply, descriptor, generated schema and bindings, and one typed MCP Tool. Tool suffixes below use the prefix `nession_coding_agent_`. All calls address the owner explicitly. The owning crate supplies schemas from the same types used for parsing and serialization. MCP uses its existing protocol version and structured result validation. WebSocket uses the existing envelope and places `contract_version` in the payload.

| Protocol Unit | Tool suffix | Request and result |
| --- | --- | --- |
| `agent.coding-agent.providers` | `list_providers` | Session target → provider descriptors and per-operation capability |
| `agent.coding-agent.status` | `status` | Session target and optional provider filter → observed candidates or explicit absence/ambiguity |
| `agent.coding-agent.enter` | `enter` | Session target, expected Session instance, provider, request ID, and new or resume with exact conversation → entered, pending, refused, or indeterminate with verified references when available |
| `agent.coding-agent.submit` | `submit` | Guarded runtime target, request ID, and bounded literal prompt → refused before send, input dispatched, accepted, or indeterminate, with available delivery evidence and native turn reference |
| `agent.coding-agent.cancel` | `cancel` | Guarded runtime target, request ID, and expected native turn where supported → requested, confirmed, refused, or indeterminate with refreshed evidence |
| `agent.coding-agent.exit` | `exit` | Guarded runtime target and request ID → exited, pending, refused, or indeterminate, preserving the Session shell |
| `agent.coding-agent.conversations` | `list_conversations` | Authorized history scope, optional exact cwd filter, cursor and limit → summaries, continuation and completeness |
| `agent.coding-agent.messages` | `get_conversation` | Exact conversation or explicitly selected verified runtime, cursor and limit → summary and ordered page with continuation and completeness |

The guarded runtime target includes the top-level Session name, expected Session incarnation and runtime/provider identity. It carries the expected conversation when applicable. Enter prepares any necessary native endpoint and launches the interactive TUI in the named Session. Resume binds an exact identity, and exit confirms that the TUI exited while the shell survived. Exit during an active turn needs explicit safe adapter semantics. Cancel confirms only the addressed turn when such evidence is available.

Provider/history reads do not launch a process, attach to a terminal, or modify ENV. Conversation lists sort by last activity descending, missing timestamps last, with the stable conversation reference as tie-breaker. Cursors bind the authorized scope, filter, order, and readable snapshot or generation. On invalidation, return `stale_cursor`. Defaults are 20 conversations and 50 messages with a maximum of 200 items per page and a bounded encoded response. Each message retains a stable conversation-scoped identity and native chronology. Preserve typed text, tool calls and results, unknown blocks, native references where available, and partial or pending transcript evidence.

## Admission, delivery, and recovery

Resolve and authorize the owner before dispatch. Use the target's current manifest for version and capability compatibility. Relay pins the request to that Agent and its observed registration generation. Direct Agent routes reject foreign targets. Recheck authority, incarnation, pane/runtime membership, binding and readiness under shared Session admission immediately before acting. Return a typed refusal for invalid targets, unsupported capability, stale evidence, or an unavailable provider. Use the existing protocol and Tool error framing for transport or authorization failures. Bound diagnostics and omit credentials and prompt contents.

Session admission serializes Nession-owned control operations. Terminal adapters also require the existing control lease. A native adapter needs both verified readiness and a way to fence a competing attached TUI writer. If the composer is dirty, startup is incomplete, activity is unknown, or the adapter cannot fence a concurrent writer, structured submit refuses before dispatch. Recheck writer and target identity before any multi-step action. A write that may have crossed the boundary yields indeterminate, with confirmed progress when available.

Correlate each mutation with the caller’s `operation_request_id`, distinct from the WebSocket envelope ID and the Server relay’s internal `request_id`. The owning service scopes replay to the authenticated operator authority and operation. Nession’s current tokens authorize the operator at the endpoint boundary. A client-supplied WebSocket ID is not a principal. Under the admission guard it compares the normalized target and payload with the receipt, returns the current receipt for an identical replay, and refuses a conflicting reuse. Keep in-flight entries until the operation resolves and retain bounded receipts for a defined window in the live Agent generation. Ambiguity past that proof boundary requires status or conversation readback before intentional resubmission. A late response belongs to its original request. Acceptance requires provider evidence of prompt ingestion. Task completion, if available, is a separate conversation observation.

## Generic Terminal Adapter boundary

Configure a trusted Agent-side executable and argv, process recognition, evidence of composer readiness, explicit submit/cancel/exit actions, and an optional resume argv template. Use typed argument substitution and the Session's authorized cwd, user, PATH, HOME, Sandbox and ENV. Reject arbitrary command overrides in requests. Keep control actions expressible through the existing [literal Session input contract](../../architecture/mcp.md), including its key allowlist, byte limits and text validation. Unsupported prompt shapes fail before the first write.

The deterministic fixture exercises literal metacharacters, startup, dirty composer, competing writer, replaced pane, partial writes, cancel, and shell retention after exit. It uses the existing Session writer and capture. A PTY receipt can establish input dispatched. Structured history defaults to unsupported, and the user can explicitly use `nession_agent_session_capture` and `nession_agent_session_input` when desired. Full configurable adapter rollout can follow the fixture.

## Delivery and acceptance matrix

Review this design first. Implement the shared domain and contracts with the deterministic fixture, then compose routes and add staging Cases. [#4950](https://github.com/BestNathan/nession/issues/4950) consumes the common contract as a provider and owns real Codex integration. After design review, publish the scoped Knowledge entry with the design source and changelog before feature implementation, as scheduled by #4949.

| Criterion | Evidence and boundary |
| --- | --- |
| SC-01 · SCN-08 | PR-head Agent review checks this document's ownership, lifecycle, security, reads, and configuration against the scoped owners and exact diff. |
| SC-02 · SCN-01 | PR-head Agent evaluates exact-SHA crate compile, protocol Gates and deterministic fixtures for provider-neutral dispatch, unknown/unsupported outcomes, inactive history and stable reverse paging. |
| SC-03 · SCN-01 | PR-head Agent evaluates deterministic fixture receipts for literal characters, startup, dirty composer, stale incarnation, competing writer, cancel, exit and unsupported history. A real integrated terminal remains a staging proof. |
| SC-04 · SCN-01 | PR-head Agent checks exact-SHA Claude tool and route regressions and absence of Claude/AGY migration or compulsory ACP. Verify the AGY contract suite as part of staging integration where it is composed. |
| SC-05 · SCN-04 | Merged-staging Case shows #4950's provider registration, typed requests and responses through the common surface, with consumer compatibility and native acceptance linked separately. |
| SC-06 · SCN-01 | PR-head Agent matches every Unit and Tool to its typed source/schema/route and checks `protocol-integrity`, `protocol-json-contract`, and `protocol-codegen-drift` evidence. |
| SC-07 · SCN-03 | Merged-staging protocol Case submits the same typed scenarios over direct/P2P and Server relay, plus Agent-embedded, Server-embedded, Server-routed standalone and direct-Agent standalone MCP. Compare business outcomes and refusal-without-dispatch for foreign Agent, unauthorized scope, stale identity, unsupported capability, unavailable provider and incompatible manifests. |
| SC-08 · SCN-03 | Merged-staging protocol/runtime Case controls late replies and reconnects, reconciles a timeout, races TUI and remote input, replays a matching/conflicting ID, and exercises partial history and stale continuation. Assert counts and delivery evidence, then verify the Generic Terminal capture/input fallback. |
| SC-09 · SCN-04 | Merged-staging Case using the approved isolated #4950 runtime demonstrates the same native TUI and App Server runtime/Thread, bidirectional prompt/readback, and unchanged Claude/AGY regression contracts. |

## Implementation verification

PR checks supply deterministic evidence at the exact PR head. The [common contract tests](../../../crates/nession-coding-agent/tests/contract.rs) cover provider routing, unknown startup state, inactive history and stable reverse paging. The terminal fixtures check literal input, refusal on a dirty composer, stale identity and replay handling. They distinguish a requested cancel from an exit confirmed by shell readback. The MCP inventory test compares the published tool catalog with the Rust descriptors. The protocol-integrity, protocol-json-contract and protocol-codegen-drift Gates check the typed wire contracts and generated bindings.

The existing [Acceptance Case runner](../../architecture/acceptance-cases.md) supplies source-aligned staging receipts. [SC-05](../../../e2e/acceptance/cases/4949/SC-05/verify.cjs) checks the unchanged shared source trees, Codex dependency direction, Agent composition and refusal before submit. [SC-09](../../../e2e/acceptance/cases/4949/SC-09/verify.cjs) reuses the #4950 verifier for real Codex TUI and App Server communication on one Thread. It uses a pinned Linux Codex binary and a credential-free loopback model fixture. It also verifies the original Claude and AGY source trees and runs their regression suites.

The native roundtrip checks that a submission is refused when Codex reports busy. Arbitration against a new native TUI submission racing the state check remains deferred in #4950. SC-08 verifies the Generic Terminal Adapter's separate Session writer boundary.
