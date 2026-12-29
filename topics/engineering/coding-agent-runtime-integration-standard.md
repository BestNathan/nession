---
title: "Coding Agent Runtime integration standard"
description: "Standard Coding Agent operations, authorized persistent history and Session control fences"
topic: engineering
categories: ["architecture", "protocol", "agent", "session", "ownership", "integration", "web"]
status: verified
created_at: 2026-12-04T02:39:34Z
updated_at: 2026-12-29T04:44:08Z
sources: ["https://github.com/BestNathan/nession/issues/5093", "https://github.com/BestNathan/nession/issues/5094", "https://github.com/BestNathan/nession/issues/5416", "https://github.com/BestNathan/nession/issues/5689", "https://github.com/BestNathan/nession/issues/5692", "https://github.com/BestNathan/nession/issues/5695", "https://github.com/BestNathan/nession/issues/5707", "https://github.com/BestNathan/nession/issues/5709", "https://github.com/BestNathan/nession/issues/5711", "https://github.com/BestNathan/nession/issues/5755", "https://github.com/BestNathan/nession/pull/5697", "https://github.com/BestNathan/nession/pull/5698", "https://github.com/BestNathan/nession/pull/5699", "https://github.com/BestNathan/nession/pull/5708", "https://github.com/BestNathan/nession/pull/5714", "https://github.com/BestNathan/nession/pull/5715", "https://github.com/BestNathan/nession/pull/5729", "https://github.com/BestNathan/nession/pull/5739", "https://github.com/BestNathan/nession/pull/5757", "https://github.com/BestNathan/nession/blob/aa9fcbe71f2efa067714ad5892264a831b178627/docs/architecture/coding-agent.md", "https://github.com/BestNathan/nession/blob/28503be1581519f0c45a6b281f9931ce48362b83/crates/nession-coding-agent/src/read_model.rs", "https://github.com/BestNathan/nession/blob/0d83085de1a77179dc217fc4683eee3d4cf07cfe/crates/nession-agent/src/coding_agent_observer.rs", "https://github.com/BestNathan/nession/blob/2283f7dfe214235df8daa5da4ed018737bfdb1ea/docs/architecture/ai-conversation.md", "https://github.com/BestNathan/nession/blob/2283f7dfe214235df8daa5da4ed018737bfdb1ea/web/src/capabilities/coding-agent/hooks/useNativeCodingAgentWorkspace.ts", "https://github.com/BestNathan/nession/blob/eb1e82123c7f960c84669d1d9607218aa7d76a87/docs/architecture/coding-agent.md", "https://github.com/BestNathan/nession/blob/eb1e82123c7f960c84669d1d9607218aa7d76a87/crates/nession-agy/src/provider.rs", "https://github.com/BestNathan/nession/blob/eb1e82123c7f960c84669d1d9607218aa7d76a87/crates/nession-coding-agent/src/service_unified.rs", "https://github.com/BestNathan/nession/blob/eb1e82123c7f960c84669d1d9607218aa7d76a87/web/src/capabilities/coding-agent/components/NativePermissionCard.tsx"]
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

## Canonical conversation read model (#5709)

With [PR #5714](https://github.com/BestNathan/nession/pull/5714)
(`28503be1581519f0c45a6b281f9931ce48362b83`), `nession-coding-agent` owns the
provider-neutral canonical conversation read model (`src/read_model.rs` and
`src/read_pagination.rs`) without introducing a new runtime, unified engine,
native transcript replacement, or authoritative DB/search store:

- **Authority & optional binding boundary:** provider-native artifacts remain
  the source of truth; `ConversationSource` carries opaque `resource_id` and
  `source_generation` values (never raw host paths). `ObservedBinding`
  (`Unbound` default, `Verified { session, runtime, runtime_generation }`,
  `Stale`, `Ambiguous`, `Unsupported`) is strictly an observed read-model fact,
  never runtime control authority or inferred from scope/path/title.
- **Timeline, blocks & privacy:** flat ordered `MessageRecord` carries
  `IdentityProvenance` (`NativeUid` or `SyntheticOffset`), `revision`,
  `source_order`, separate `MessageRole` and `MessageActor`, optional
  `parent_ref`/`subagent_ref`/`is_sidechain`, and optional `TurnRef` provenance
  (`Native`/`Derived`). Tagged `MessageBlock` (`Text`, `ToolCall`, `ToolResult`,
  `Attachment`, `ReasoningSummary`, `RuntimeStatus`, `Unknown`) tracks explicit
  `PayloadMetadata` (`format`, `original_bytes`, `returned_bytes`, `truncated`,
  `redacted`, `availability`). `Coverage` separates `source_completeness`
  (including `Completeness::Pending` for unmaterialized live baselines) from
  `filtered_records`, `unknown_records`, `malformed_records`,
  `unreadable_records`, `partial_tail`, and `applied_filters`. Cross-page
  `correlate_tool_blocks` pairs calls and results without inferring
  `ToolOutcome` from presence or absence, private hidden reasoning and raw
  secrets/base64 URIs are filtered or redacted, and unknown blocks retain
  timeline ordering.
- **Pagination, invalidation & deltas:** opaque bounded base64url cursors
  (`<= 256` bytes, `200` items / `256 KiB` page budget) bind scope, generation,
  direction, anchor order/ID hash, cumulative prefix digest, and issued end
  order, distinguishing tail appends (`append_detected = true`) from
  `SourceReplaced`, `SourceCompactedOrRewritten`, `CursorOutsideRetainedWindow`,
  and `CursorMalformedOrForeign`. `RetentionBoundary` explicitly reports
  long-history truncation (`omitted_older_records`, `limit_reason`). Incremental
  reconciliation uses `diff_snapshots`, `merge_older_page`, and idempotent
  `apply_delta` (`Append`/`Upsert`/`Retract`).
- **Single canonical provider readers & compatibility:** Claude Code
  (`canonical::read::read_canonical_timeline` via `adapter::adapt`), Codex
  (`history` retaining `openat`/`NOFOLLOW`/UID containment), and AGY (`history`
  reusing `transcript` and `select_preferred_transcript` with upstream redaction
  propagation) each override `Provider::canonical_conversations` /
  `canonical_messages`, while legacy v1/v2 `model.rs` and `protocol/` DTOs
  remain untouched and supported via default upcast adapters pending `#5710`.

## Automatic Coding Agent Session binding (#5707)

With [PR #5715](https://github.com/BestNathan/nession/pull/5715)
(`0d83085de1a77179dc217fc4683eee3d4cf07cfe`) and the startup observation env
backfill fix in [PR #5729](https://github.com/BestNathan/nession/pull/5729)
(`27cee86d78ca38cc7a5e2fccc9d00daac86bd75e`), `CodingAgentObserver`
(`crates/nession-agent/src/coding_agent_observer.rs`) continuously maintains
automatic Coding Agent Session binding without requiring external MCP status
polling:

- **Event-driven + bounded periodic reconciliation:** discovers on Session
  create/attach, pane/process change, native `enter` lifecycle, provider hook
  events, Agent startup/reconnect, and bounded periodic reconcile, while keeping
  queries read-only. Startup observation env backfill runs asynchronously after
  Agent readiness (`PR #5729`) so large Session counts (for example 106-Session
  macOS startup) do not block registration.
- **Exact identity fencing:** correlates Agent, Session incarnation, pane,
  process start identity, provider, authorized `HistoryScope`, and native
  conversation ID; never selects by `cwd`, recency, PID alone, title, or
  terminal text. Session recreation, process replacement, provider switch, and
  conversation switch fence stale evidence and mutation authority while keeping
  `last_verified_conversation_ref` independent from current binding state.
- **Orthogonal axes and honest manual observation:** keeps process, binding,
  activity (`busy`/`idle`/`waiting`/`unknown`), control transport/ownership, and
  freshness independent. Managed `enter(new/resume)` binds the authoritative
  native ID before reporting verified readiness; manual CLI observation never
  silently restarts, wraps, takes over, or falls back to PTY dispatch. Pre-first-turn
  sessions and unsupported manual correlation modes report explicit reasons
  (`pre_first_turn`, `unsupported_manual_correlation`, `missing_hook_plugin`).
- **AGY shared-server cross-talk boundary:** shared `agy server` hook
  attribution remains fail-closed (`shared_server_hook_crosstalk_fenced`) to
  prevent cross-Session misattribution; isolated `agy --no-server` and managed
  ACP `enter` are the verified attribution paths.
- **Batch projection and `#5581` events:** reuses `#5581` Session Events and
  exposes a single batch Session/Project binding projection shared across MCP,
  Web, and App consumers.

## Native Coding Agent Workspace UI (#5711)

With [PR #5739](https://github.com/BestNathan/nession/pull/5739)
(`2283f7dfe214235df8daa5da4ed018737bfdb1ea`), the Session-first Native Coding
Agent Workspace UI (`web/src/capabilities/coding-agent/`) ships on top of the
unified P0 contracts (`#5709`/`#5710`/`#5720`/`#5707`) and the shared `#1363`
`AIConversation` renderer, runtime, and scroller:

- **Session-first, zero auto-enter:** Claude Code, Codex, and AGY share one
  contextual `coding-agent` capability (`Conversation` / `Native`) with no
  global provider picker and `#3789` provider-native detail preserved locally.
  Opening or switching between Terminal and Native is strictly read-only
  (`providersV3`, `statusV2`, `conversationsV3`, `messagesV3`, `permissionsV1`,
  `eventsSubscribeV1`, `changesV1` polling) with zero automatic `enter`,
  `resume`, or `submit`. Agents lacking `agent.coding-agent.status` v2 stay
  `unavailable`.
- **In-place streaming, honest tools & scroll discipline:** shared
  `ai-conversation` is extended incrementally with `AIAttachmentContent` and
  optional `truncated` text flags. Pure projection/reducer layers omit
  retracted records, suppress hidden reasoning
  (`provider_authorized_visible !== true`), pair `tool_call`/`tool_result` by
  `call_ref` without fabricating `success` for `unknown`/`running` tools, and
  preserve DOM identity, reader scroll override, tail-follow, and older-page
  prepend anchors.
- **Authorized-only permissions & observe-only return:** allow/deny choices
  render only when authorized by the unified contract, preventing duplicate or
  stale responses. Observe-only or revoked sessions display explicit reasons
  and a direct **Return to Terminal** action (never blind PTY input).
- **Shared Web/App chrome ownership:** Web (1180/1024) renders `NativeComposer`
  inline with canonical `workspaceFixedContextClearanceClass`; App (390/375)
  portals it into the single host `WorkspaceBottomActions` slot and registers
  History depth via `useHistoryAppDepth` so one `AppPageHeader` owns back/title
  and the Workspace capsule owns contextual actions with zero horizontal
  overflow. `coding-agent-permissions-tray` declares
  `data-workspace-fixed-role="context"` and is registered in `scrollCoverage.ts`.
- **Offline read-only retention & zero auto-resubmit:** disconnecting retains
  the last-known transcript and approvals read-only with mutations disabled.
  Reconnecting replays from `(epoch, seq)` cursor when valid, performs snapshot
  reset with notice when expired, and reconciles uncertain receipts via
  `receiptV1` without automatic re-submit.

## Unified Coding Agent permission approval workflow (#5755)

With [PR #5757](https://github.com/BestNathan/nession/pull/5757)
(`eb1e82123c7f960c84669d1d9607218aa7d76a87`, built on `#5754` / PR `#5758`
`f8f552dc3b5f715d09ce9f5191bee50ebe201581`), native provider permission
requests flow end-to-end through the canonical `permissions` v1 /
`permission.respond` v1 / `PermissionArbiter` / `ReceiptStore` / `#5581`
Attention owners with zero parallel permission registries and zero
auto-approval:

- **Canonical provider wiring (ACP, Managed PTY, Claude, Codex):**
  `AgyProvider::{pending_permissions, respond_permission}` handles both
  structured ACP `session/request_permission` (`acp:<rpc_id_json>`, honest
  `headless_permission_unavailable` fallback when empty-option) and `#5754`
  Managed PTY prompts (`pty:<pane_id>:<prompt_fingerprint>` via
  `AgyScreenClassifier::classify_permission_prompt` and
  `AgyPtyDriver::{observe_permission_snapshot, respond_permission_under_lease}`).
  Managed PTY writes re-verify scope authorization, live owned PTY identity,
  conversation binding, prompt fingerprint, and `ControlLease` before sending
  an exact key sequence with bounded readback; startup auth/trust prompts stay
  distinct from tool permissions, ambiguous prompts expose read-only Terminal
  handoff with zero writes, and manual Terminal resolution reconciles the
  canonical request. Claude Code (`stream-json`) and Codex (`App Server`)
  translate real provider evidence or stay honestly unsupported/fallback.
- **Single-winner CAS, Attention dedupe & exact-card routing:**
  `CodingAgentObserver::sync_and_emit_permissions` correlates each active
  request under `perm:<permission_ref>`, clears paired generic
  `permission_required` runtime-wait markers, and omits secrets/raw commands
  from event notifications. Needs attention acknowledges without resolving,
  routes directly to the targeted `NativePermissionCard` without auto-entering
  or replacing the runtime, separates `native_terminal_prompt` (real Terminal
  handoff) from `headless_permission_unavailable` (no fake Terminal button;
  cancel/refresh recovery), and preserves offline read-only retention and
  explicit lost-ACK reconciliation without blind replay.
- **Scoped MCP surface:** exposes provider-neutral
  `nession_coding_agent_permissions` (read-only query) and
  `nession_coding_agent_permission_respond` (explicit authorized mutation
  through the same scoped Agent endpoint, exact `permission_ref` / revision /
  choice / `operation_request_id` and receipt replay).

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
the canonical conversation read model and single canonical provider history
adapters are tracked in [#5709](https://github.com/BestNathan/nession/issues/5709)
(PR #5714, merged `28503be1581519f0c45a6b281f9931ce48362b83`, PR HEAD
`0dc5c93ad27e77bac070ebd32debb0b3de536b14`, Acceptance run `51818352646`
passing `SC-01..SC-04` and CI Quality Gate run `51816070128`),
and the AGY standard adapter, native ACP control, and authorized history are
tracked in [#5416](https://github.com/BestNathan/nession/issues/5416) and the
[exact-source Coding Agent architecture](https://github.com/BestNathan/nession/blob/aa9fcbe71f2efa067714ad5892264a831b178627/docs/architecture/coding-agent.md).
[#4949](https://github.com/BestNathan/nession/issues/4949) and
[#4950](https://github.com/BestNathan/nession/issues/4950) retain the original
delivery evidence. Automatic Coding Agent Session binding (`#5707`, PR #5715,
`0d83085de1a77179dc217fc4683eee3d4cf07cfe`; PR #5729,
`27cee86d78ca38cc7a5e2fccc9d00daac86bd75e`) shipped in `v1.7.0`
(`4b9553d89257ff90c3678b95a97da08d5f88769f`) and was verified across isolated
and live production macOS nodes (`claude`, `codex`, `agy` with honest
`shared_server_hook_crosstalk_fenced` / `unsupported_manual_correlation`
limits). The Session-first Native Coding Agent Workspace UI
([#5711](https://github.com/BestNathan/nession/issues/5711),
[PR #5739](https://github.com/BestNathan/nession/pull/5739), merged
`2283f7dfe214235df8daa5da4ed018737bfdb1ea`, PR HEAD
`5c71ba6abde524de66020f94765c52af6596140b`) is verified by Acceptance run
`52159601923` (`SC-01..SC-05` Pass), CI Quality Gate run `52158848447`, and
Chromium/Linux E2E run `52158848444` (`native-coding-agent-workspace` 5/5 plus
4 regressions), with opt-in `?codingAgent=native` fixture coverage; full
real-provider end-to-end UI validation remains tracked outside fixture-backed
browser proofs. The Unified Coding Agent Permission Approval Workflow
([#5755](https://github.com/BestNathan/nession/issues/5755),
[PR #5757](https://github.com/BestNathan/nession/pull/5757), merged
`eb1e82123c7f960c84669d1d9607218aa7d76a87`, exact PR HEAD
`6d3ca6634d475bc29f846d9fcf0a80eafed258f9`) is verified by `CI / Quality Gate`
run `52446935416`, `E2E / Tests` run `52446935683`
(`native-coding-agent-workspace` 8/8 Pass), `Acceptance / Case Smoke` run
`52446935624`, and `Acceptance / Orchestrator` run `52446931479`, plus local
isolated `nession-agy` (78/78 including Managed PTY permission fences),
`nession-claude-code` MCP (91/91), `nession-codex` (15/15), and `nession-mcp`
standalone integration suites; live staging/production real-provider approval
click-through remains separate from PR CI and fixture-backed browser proof.
