---
title: "Coding Agent Runtime integration standard"
description: "Standard Coding Agent operations, authorized persistent history and Session control fences"
topic: engineering
categories: ["architecture", "protocol", "agent", "session", "ownership", "integration"]
status: verified
created_at: 2026-12-04T02:39:34Z
updated_at: 2026-12-25T12:59:27Z
sources: ["https://github.com/BestNathan/nession/issues/5093", "https://github.com/BestNathan/nession/issues/5094", "https://github.com/BestNathan/nession/issues/5416", "https://github.com/BestNathan/nession/issues/5689", "https://github.com/BestNathan/nession/issues/5692", "https://github.com/BestNathan/nession/issues/5695", "https://github.com/BestNathan/nession/pull/5697", "https://github.com/BestNathan/nession/pull/5698", "https://github.com/BestNathan/nession/pull/5699", "https://github.com/BestNathan/nession/pull/5708", "https://github.com/BestNathan/nession/blob/aa9fcbe71f2efa067714ad5892264a831b178627/docs/architecture/coding-agent.md"]
---

# Coding Agent Runtime integration standard

## Decision

The owning Nession Agent composes the shared Coding Agent service through a
registry of adapter IDs and display names. Registration and listing read
metadata. Each adapter implements the standard operations and reports
Unsupported for an operation it cannot perform. Provider product versions and
capability declarations have no role in admission.

Session incarnation, process instance and a verified conversation binding
fence control. The existing mutation lane and adapter writer boundary own
admission. `RuntimeObservation` exposes additive optional `control_transport`
(`native_acp`, `native_app_server`, `native_stream_json`, `managed_pty`,
`observed_pty`, `observation_only`) and `delivery_guarantee` (`native_rpc_ack`,
`hook_and_transcript_readback`, `pty_write_only`, `none`) metadata. A literal
PTY write establishes dispatch (`InputDispatched`). Acceptance needs native
provider evidence. An uncertain write (`Indeterminate`) requires explicit
reconciliation before a new submission.

Receipts are bounded (default 300 s TTL, 2048 entries) and durably stored per
Agent at `$NESSION_HOME/agent/coding-agent-receipts.json` (`0600`, `O_NOFOLLOW`,
owner UID verified, atomic temp-file replace) so matching retries replay across
Agent restarts (PR #5697). Transient infrastructure refusals (`unavailable`,
`backend_error`) do not poison a request ID, whereas terminal refusals and
committed outcomes replay durably. Unreconciled `Indeterminate` outcomes
(including entries left in-flight across a crash) persist past TTL and block
new mutation keys for the same Session incarnation and provider with `conflict`
until an explicit non-`unknown` `status` or authorized `conversations`/`messages`
readback reconciles them, refreshing the timestamp for one TTL window (PR #5699).

Interactive terminal/PTY simulation is a **first-class Adapter Driver**
(`InteractivePtyDriver` in `crates/nession-coding-agent/src/pty.rs`), not an
upper-layer workaround or raw `tmux send-keys` fallback (PR #5698). Provider-owned
drivers (`AgyPtyDriver`, `ClaudePtyDriver`, and opt-in `CodexPtyDriver`) run
through the Agent's `ScopedPtyTransport` under canonical `ControlLease`
arbitration (`scoped_input.rs`), enforce fail-closed screen/composer
classification and pre-send transcript baselines, report honest `InputDispatched`
on write-only PTY delivery, upgrade to `Accepted` only on native hook/transcript
readback confirmation, and support guarded `cancel`, `exit` (verifying shell
retention), and in-process slash conversation switching.

## History and transport

The owning Agent resolves a durable storage namespace from a default profile,
a Session context, or an authorized opaque scope ID. History can outlive the
runtime and service process. The adapter reads authoritative provider records
and supplies native identities, stable pagination and completeness.

WebSocket and MCP use the same service. The Protocol Kernel versions the
registry and history wire contracts separately from provider software. Version
1 remains readable through transport projections. The current v2 contracts
address history without a Runtime.

- [MCP access layer](nession-mcp-access-layer-semantic-tool-ownership-and-protocol-versions.md)
  records tool ownership and Protocol Kernel compatibility.
- [Native Antigravity CLI extension](native-antigravity-cli-extension-and-transcript-contract.md)
  describes the independent AGY integration.

## Codex native discovery and history

The implementation is recorded in [PR #5402](https://github.com/BestNathan/nession/pull/5402).
The native Case receipts are tracked in the owning Issue.

Codex uses the executable and storage configuration inherited by a new
window in the addressed native Session. The provider registers independently
of installed CLI versions and reports launch failures at the operation.

Status observes live pane membership and native process start identity.
A manually started TUI can be visible with unknown activity and an unbound
conversation. The same surviving process remains observable across service
recreation. A replacement process receives a new runtime reference. Native
control requires an endpoint and exact thread the Agent can verify.

Managed terminal and remote control use the same private App Server and
native Thread. Owned Codex App Server Unix sockets live under
`$NESSION_HOME/agent/runtimes/codex/` (`0700` dir, `0600` socket) with compact
deterministic stems (`r-<16hex>`) and persisted `0600` ownership metadata so the
Agent reattaches surviving servers after restart (`native_managed`), surfacing
`control_mode = observation_only` with `recovery_hint = reattach_available` when
ownership holds while socket probing is transiently unavailable or capacity is
full (PR #5697). An identity-fenced Session claim preserves managed writer
ownership across Agent recreation. Submit requires a verified idle Thread. Terminal input can
race the native RPC readiness observation. Cancellation is observed through
native state, and exit preserves the original Session and Codex storage.

The owning Agent authorizes an opaque storage scope for the Codex home.
Native rollout inventory and ordered messages can be read independently of
the executable, Session and App Server. Resume names an exact stored native
conversation and verifies the restored identity. Unknown or incomplete
rollout data remains explicit. Managed Sandbox launch and native attachment
to a user-owned TUI require further execution and authority evidence.

## AGY standard adapter, native ACP control and authorized history

The implementation is recorded in [PR #5418](https://github.com/BestNathan/nession/pull/5418)
and [PR #5482](https://github.com/BestNathan/nession/pull/5482), with all eight
trusted Acceptance criteria verified in [#5416](https://github.com/BestNathan/nession/issues/5416).

`AgyProvider` registers statically with provider ID `agy` and display name
`Antigravity CLI` without probing binary versions or capabilities at registration.
`RoutedHistoryScopeResolver` routes opaque history scopes by `provider_id`
(`codex` and `agy`) with AES-256-SIV scope sealing and live account-revocation
revalidation.

Status observes real OS process start identity and native Hook evidence without
synthetic PIDs or argv/environ dumps, fencing PID reuse, Session recreation,
competing TUI writers, and incomplete inventories. Managed `Enter` exclusively
launches `agy acp --stdio --process-per-session` with real `process_start(pid)`
binding, no unnecessary active-pane-focus launch gate, persisted pending
`session/request_permission` RPC IDs for explicit operator resolution (never
auto-approved), empty `Pending` live message baselines, and narrowed
`(authorized_root, rootConversationId)` + native `agy conversations list` active
fencing (PR #5698). Legacy `NESSION_AGY_CONTROL_MODE` is deprecated and ignored
without leaking its value and can never select a native TUI launch branch.

History listing and message readback consume the single Raw Transcript Reader
(`crates/nession-agy/src/transcript.rs`) with root containment and work offline
when the `agy` binary is absent. For non-interactive file-backed OAuth
authentication (such as macOS LaunchAgent runners with `SessionCreate=true`),
`AgyAccountStore` supports `antigravity-oauth-token-unified` plus its companion
`0600` zero-byte `antigravity-oauth-token-unified-session` marker alongside
legacy `antigravity-oauth-token` under `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=true`.

## Claude dual-driver registration, uniform Session Events, and `codex-cli >= 0.180.0` idle semantics

With [PR #5708](https://github.com/BestNathan/nession/pull/5708)
(`aa9fcbe71f2efa067714ad5892264a831b178627`), `claude` registers alongside
`codex` and `agy` in both `CodingAgentService` and `RoutedHistoryScopeResolver`,
sharing one canonical `ClaudeActivityProvider` and one
`ClaudeCodeAgentExtension` reader across legacy `nession_claude_*` MCP read
routes and `ClaudePtyDriver`'s post-write transcript readback verifier (zero
duplicate state engines). `ClaudeProvider` composes dual drivers — primary
managed `stream-json` plus explicit opt-in `ClaudePtyDriver` attached via
`OnceLock` — while `Provider::enter`/`submit`/`cancel`/`exit` stay strictly
`stream-json` with zero silent RPC-to-PTY fallback.

All three providers (`claude`, `codex`, and `agy`) emit uniform `#5581` Session
Events (`ExecutionSubmitted`, `ExecutionStarted`, `ExecutionCompleted`,
`ExecutionInterrupted`, `ExecutionFailed`, `AttentionRequired`,
`AttentionResolved`, `BindingInvalidated`, `BindingRestored`) through the
shared `SessionEventProducer`, including `ManagedPty`/`ObservedPty` attention
forwarding in `CodingAgentService`.

On `codex-cli >= 0.180.0`, `thread/read` can return `status.type == "notLoaded"`
for a thread already listed by `thread/loaded/list` (both before the first turn,
where `thread/turns/list` rejects with `-32600` `"not materialized yet"`, and
after a turn completes). `CodexProvider::native_thread()` verifies idleness via
`thread/turns/list` only for those loaded threads, normalizing to `idle` only
when unmaterialized or when no turn is `inProgress`, while `native_activity()`
and `require_idle()` remain fail-closed on raw `notLoaded`.

## Evidence and limits

The provider contract and initial transport evidence are tracked in
[#5093](https://github.com/BestNathan/nession/issues/5093). The Codex implementation
is tracked in [#5094](https://github.com/BestNathan/nession/issues/5094), durable
`ReceiptStore` and Codex App Server restart reattachment are tracked in
[#5692](https://github.com/BestNathan/nession/issues/5692) (PR #5697, PR #5699),
the unified multi-driver adapter, transport metadata, `InteractivePtyDriver`,
AGY hook/ACP hardening, Claude dual-driver registration, uniform `#5581` Session
Events, and `SC-07` real-provider Acceptance Cases are tracked in
[#5689](https://github.com/BestNathan/nession/issues/5689) and
[#5695](https://github.com/BestNathan/nession/issues/5695) (PR #5698,
PR #5708, post-merge `execute-macos-self-hosted` run
`51787535583` verifying `claude 2.1.358`, `codex-cli 0.180.0`, and `agy 1.6.4`),
and the AGY standard adapter, native ACP control, and authorized history are
tracked in [#5416](https://github.com/BestNathan/nession/issues/5416) and the
[exact-source Coding Agent architecture](https://github.com/BestNathan/nession/blob/aa9fcbe71f2efa067714ad5892264a831b178627/docs/architecture/coding-agent.md).
[#4949](https://github.com/BestNathan/nession/issues/4949) and
[#4950](https://github.com/BestNathan/nession/issues/4950) retain the original
delivery evidence.
