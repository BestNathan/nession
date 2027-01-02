# Coding Agent integration

The Agent owns one Coding Agent service. Web/App, the typed Rust client and
MCP reach it through the Nession Protocol Kernel and authenticated routes.
The Agent composes providers by unique ID, exposes their display names, and
authorizes Session control and history scope resolution. The Session runtime
owns the PTY, tmux, input ordering and control leases.
[Requirement #5093](https://github.com/BestNathan/nession/issues/5093)

## Registry and runtime

All Coding Agent provider routing identifies built-in providers through the
single canonical [`CodingAgentProviderId`](../../crates/nession-protocol/src/contracts/coding_agent/provider_id.rs)
owner (`"claude"`, `"codex"`, `"agy"`), with an explicit legacy-compatibility
boundary accepting persisted/v1 `"claude-code"` inputs (#5886):

- `CommandEnvelope.provider_id` is typed `CodingAgentProviderId` (serializing
  canonically as `"claude"` while deserializing legacy `"claude-code"`).
- `WorkerProviderId` (`contracts/worker/v1.rs`) wraps `CodingAgentProviderId`:
  `as_str()` keeps Worker v1 wire and SQLite compatibility (`"claude-code"`),
  while `canonical()` / `coding_agent_provider_id()` project canonical
  `"claude"` for `WorkerLauncher` and Timer `WorkerExecutionHandler`.
- Timer executors (`executors_v2.rs`, `session_executor.rs`),
  `CodingAgentService` / `RoutedHistoryScopeResolver`, `WorkspaceTrustRegistry`,
  `SessionEventProducer` (and Server `events.rs`), and `session/activity/`
  (`claude.rs`, `agy.rs`, `osc7501.rs`) normalize aliases through
  `CodingAgentProviderId::normalize_or_passthrough` and emit canonical provider
  IDs. `CLAUDE_PROVIDER_ID`, `AGY_PROVIDER_ID`, and `CODEX_PROVIDER_ID` derive
  directly from `CodingAgentProviderId`.
- Static drift Gate `provider-id-canonical`
  (`scripts/check-provider-id-canonical.mjs` + `provider-id-canonical-selftest`)
  forbids new hardcoded `"claude-code"` routing literals or competing
  provider-ID enums outside `provider_id.rs`, while permitting non-routing
  crate/package names (`nession-claude-code`), `claude-code.*` unit IDs, CLI
  binary names, skill/extension owner fields, and test fixtures.

Listing providers reads registration metadata. Each adapter implements status,
enter, submit, cancel, exit, conversations and messages. The addressed
operation reports Unsupported when the adapter cannot provide its semantics.
Executable lookup belongs to launch. A failed launch has no effect on registry
membership, history, or unrelated operations. CLI, App Server, native APIs and
ACP are adapter implementation choices.

For `#5899`, `providers` v2 (`nession_coding_agent_list_providers`) accepts an
optional `session` argument and returns additive `readiness`
(`ProviderReadiness`: `state`, `probe_scope`, `version`, `capabilities`,
`reason`, `retryable`, `remediation`, `limitations`) via bounded, non-mutating
probes strictly inside that Session's tmux inherited environment (`#4873`,
never falling back to Agent daemon `PATH`/`HOME`; omitting `session` reports
`probe_scope = "session_required"` and `state = "unobservable"`). `status` v1
(`nession_coding_agent_status`) attaches the same additive `readiness` whenever
`discovery.state` is `absent` or `unknown`. Programmatic `enter`
(`enter_detailed`) propagates structured, credential-free `RefusalDetail`
(`reason`, `retryable`, `remediation`) through `ReceiptRecord`, `McpToolCallError`,
and MCP `ToolError` across both `managed_pty` and `native_acp` transports.

Session targets accept either `<session_name>` or `<agent_id>:<session_name>`
matching the owning `agent_id` (`normalize_session_target`); foreign agent
prefixes fail closed with `Forbidden`. `conversations`'s optional `session`
argument resolves that Session's authorized `HistoryScope` storage, not strict
runtime membership filtering.

The Agent owns one continuous [`CodingAgentObserver`](../../crates/nession-agent/src/coding_agent_observer.rs)
that maintains the single current-state projection per `(session, provider)`
plus a separate `last_verified_conversation_ref` retained across process exit or
conversation switch within the same Session incarnation. Reconciliation is
event-driven (Session create/change/removal, Coding Agent mutations, lightweight
1s hook-file metadata stat watch, Agent startup/reconnect) plus a bounded 10s
periodic tick with max 4 concurrent Sessions and 2s..30s exponential backoff —
requiring zero external status polling and emitting zero duplicate `#5581`
events on unchanged polls. On Agent startup,
`ensure_observation_env_for_existing_sessions` idempotently installs missing
observation ENV keys on existing live primary Sessions without overwriting user
keys or restarting/mutating running processes.

A Session incarnation and opaque process instance fence a runtime reference.
A manually started CLI is eligible when the provider can verify membership.
Observation records process presence, activity, conversation binding, source,
freshness, and optional read-only `binding_reason` diagnostic,
`last_verified_conversation_ref`, `control_mode` (`native_managed` or
`observation_only`), `recovery_hint` (`none`, `resume_after_restart`,
`reattach_available`, `resolve_startup_prompt`, or `resolve_permission`),
`control_transport` (`native_acp`, `native_app_server`, `native_stream_json`,
`managed_pty`, `observed_pty`, or `observation_only`), and
`delivery_guarantee` (`native_rpc_ack`, `hook_and_transcript_readback`,
`pty_write_only`, or `none`).
Ambiguity blocks control until the target is verified.

The authenticated mutation lane checks the caller-observed Session incarnation.
The service verifies the current process, freshness and any expected exact
conversation. A verified binding requires the caller to name it, while an
unbound (`pre_first_turn`) runtime accepts omitted or explicit `null`
`expected_conversation_ref` for the first turn, binds and returns the
authoritative `conversation_ref` on acceptance, and replays the exact same
`operation_request_id` idempotently even after binding without duplicating
delivery. Passing a non-null ref on an unbound runtime, omitting/`null` on a
bound runtime, or passing a mismatched ref fails closed before send with
`field = "expected_conversation_ref"`. The adapter must recheck the target and
prove readiness and writer ownership where input is applied. Busy, waiting and
unknown activity block submit. Cancel requires proof of the current work and
confirms only observed termination. Exit preserves the Session shell and
workspace.

Refusals across the Coding Agent -> MCP -> Server/Standalone relay boundary
carry [`RefusalDiagnostic`](../../crates/nession-coding-agent/src/model.rs)
fields additively on `ToolError` / `McpToolCallError` / `tool_error_result`
(`#5898`): backward-compatible `error.{kind, reason, message}` alongside
`field`, `condition`, `retryable`, and `remediation` (never bare
`"invalid argument"` and never echoing prompts, secrets, or `storage_scope_id`
values).

An applied literal PTY write reports input dispatched. Accepted requires native
evidence associated with the addressed conversation. If a write may have crossed
the boundary and the result is uncertain, return indeterminate. A same-ID retry
replays the original receipt for the same authenticated operator, operation and
payload. Conflicting reuse is refused. Receipts are bounded (default 300 s TTL,
2048 entries) and durably stored per Agent at
`$NESSION_HOME/agent/coding-agent-receipts.json` (`0600`, `O_NOFOLLOW`, owner
UID verified, atomic temp-file replace) so matching retries replay across Agent
restarts. Transient infrastructure refusals (`unavailable`, `backend_error`) do
not poison a request ID, whereas terminal refusals and committed outcomes replay
durably. Unreconciled `indeterminate` outcomes (including any entry left in-flight
across a crash) persist past the normal receipt TTL and block new mutation keys
for the same Session incarnation and provider with `conflict` until an explicit
non-`unknown` `status` or authorized `conversations`/`messages` readback
reconciles them; reconciliation refreshes the receipt timestamp so it remains
replayable for one TTL window before aging out.

Interactive terminal/PTY simulation is a **first-class Adapter Driver**
([`InteractivePtyDriver`](../../crates/nession-coding-agent/src/pty.rs)), not an
upper-layer workaround or raw `tmux send-keys` fallback. Provider-owned drivers
([`AgyPtyDriver`](../../crates/nession-agy/src/pty.rs),
[`ClaudePtyDriver`](../../crates/nession-claude-code/src/pty.rs), and opt-in
[`CodexPtyDriver`](../../crates/nession-codex/src/pty.rs)) execute through the
Agent's [`ScopedPtyTransport`](../../crates/nession-agent/src/coding_agent_pty.rs)
under canonical `ControlLease` arbitration (`scoped_input.rs`), enforce
fail-closed screen/composer classification and pre-send transcript baselines,
validate prompts before send via `validate_managed_pty_prompt` (delivering
multiline `\n`, `\r\n` -> `\n`, and `\t` prompts atomically inside bracketed
paste `ESC[200~ ... ESC[201~` followed by explicit submit keys, while refusing
NUL/ESC/bare CR/DEL/C0/C1 controls and >16384 encoded-byte payloads with
`field = "prompt"` and zero prompt leakage), report honest `InputDispatched` on
write-only PTY delivery, upgrade to `Accepted` only on native hook/transcript
readback confirmation, and support guarded `cancel`, `exit` (verifying shell
retention), and in-process slash conversation switching.

## Unified protocol v2/v3/v1 runtime surface

`nession_coding_agent::protocol::descriptors()` advertises all 13 unified
`agent.coding-agent.*` units live via `CodingAgentExtension` /
`ExtensionRegistry` alongside shipped v1/v2 contracts:

- `providers` v3 (plus v1/v2) — provider metadata with zero provider-version gates.
- `status` v2 (plus v1) — live `RuntimeObservation`, `#5707` observer binding,
  runtime generation/revision tracking, and dynamic `OperationCapability::derive`
  (reflecting live readiness, authorization, `Provider::control_capability`,
  `manual_observe_only`, and unreconciled indeterminate receipt barriers).
- `conversations` v3 (plus v1/v2) and `messages` v3 (plus v1/v2) — wired to
  `CodingAgentService::canonical_conversations` / `canonical_messages` (`#5709`)
  with live verified `#5707` `ObservedBinding` enrichment, explicit
  `ConversationCoverage`, `RetainedBoundary`, and `ResetReason`.
- `enter` v2, `submit` v2, `cancel` v2, `exit` v2 (plus v1) — fenced by
  `validate_command_envelope` / `validate_exit_request`, serialized on
  `CodingAgentEndpoint::mutate`, returning honest three-stage `CommandReceipt`
  (`transport_ack`, `native_submit`, `execution_outcome`). Unsupported blocks
  (`submit_image`, `submit_file`) and `manual_observe_only` runtimes fail closed
  without silent PTY fallback or provider-wide disablement. `exit` v2 requires
  `preserve_session: true` and preserves the owning Session shell.
- `receipt` v1 — looks up durable `ReceiptStore` entries across Agent restarts
  using `operation_request_id` (distinct from the Server relay's top-level
  correlation `request_id` injected and stripped by `CodingAgentExtension`),
  reporting `fingerprint_matched` and `Conflict` on payload mismatch.
- `permissions` v1 and `permission.respond` v1 — expose structured pending
  permissions and honest `read_only_fallback` records when a runtime only signals
  a native terminal prompt; `PermissionArbiter` enforces single-winner concurrent
  arbitration, idempotent winner replay, loser `Conflict`, expiry/revision checks,
  and fail-closed `Unsupported` refusal for `read_only_fallback`.
- `changes` v1 and `events.subscribe` v1 — backed by the bounded in-memory
  monotonic `(epoch, seq)` `CodingAgentEventStream` with explicit `EpochChanged`,
  `BufferOverflow`, and `CursorExpired` reset semantics, out-of-band conversation
  snapshot delta refresh on `changes` v1, and optional
  `correlation_session_event_id` linking transitions to `#5581` Session Events
  without ever embedding prompt or transcript text in Session Events.

## Persistent history

The owning Agent resolves a history scope from an authorized default profile,
Session execution context, or explicit opaque scope ID. IDs denote provider
storage authorized for the Agent, effective user/profile and filesystem or
Sandbox boundary. Scope identity survives runtime exit and Agent restart while
the storage and authorization remain. The resolver refuses ambiguity and
unauthorized selectors. A cwd filter narrows an authorized result.

A conversation reference combines an authorized scope with an exact native
ID. List orders by newest activity first, missing timestamps last, with the
conversation reference as deterministic tie-breaker. Message pages retain
native chronology and available native item/turn IDs. Both reads are bounded
and preserve completeness. A continuation is bound to the resolved scope,
query and snapshot generation. Resume checks authorization and delegates the
exact conversation to the adapter, which checks launch-context compatibility.

## Codex native integration

Codex launches through the managed native tmux Session. At enter, the Agent
uses the environment inherited by a new window to resolve PATH, HOME and
CODEX_HOME. Codex registers independently of the installed CLI. By default,
`codex_version` is unset (`None`), and enter negotiates compatibility via
private App Server JSON-RPC capability probing (`initialize` returning an object
plus `thread/loaded/list` returning a `data` array), refusing unsupported servers
with `Unsupported` and cleaning up the owned window before launching a TUI.
Operators may optionally set `codex_version` to an exact `major.minor.patch`
policy pin; when configured, the Agent refuses a mismatched executable. Both
the Remote TUI and its private App Server inherit the launch environment and
share native Threads and Turns. Managed launch disables the Remote TUI's startup
update prompt using the provider's configuration override. Managed Sandbox
launch requires a proven equivalent execution and storage boundary. The Agent
refuses it with the current integration.

Status asks the Session process owner for executable evidence
in its Panes, matching known Codex executable names (excluding helper binaries
such as `codex-code-mode-host` and `rg`) and collapsing same-pane
ancestor-descendant helper chains while keeping distinct sibling or multi-pane
instances ambiguous. Detached daemons without a controlling pane tty (`tty=??`)
are intentionally excluded from pane-owned runtime discovery. The Session
incarnation, Pane, PID and native start identity
produce a stable observation reference while that process survives. A manual
TUI, or a surviving managed TUI whose control ownership cannot be recovered,
can be observed as running with unknown activity, unbound conversation, and
`control_mode = observation_only`.
The Agent refuses mutations that require an endpoint it cannot verify.
Multiple candidates are ambiguous. Process evidence does not read argv or
environment or derive structured history from terminal content. When the managed
server has no loaded Thread, Status exposes a startup waiting reason from a
read-only observation of the exact owned TUI pane. Recognized update,
authentication and trust prompts require operator resolution. Unknown startup
screens remain unbound and cannot authorize a mutation.

The startup reason codes identify the supported operator action.

- `startup_update` asks the operator to skip the offered update and retain the
  configured version. A managed new launch suppresses the update prompt.
- `startup_authentication` asks the operator to complete Codex's supported
  sign-in flow.
- `startup_trust` asks the operator to review the exact working directory and
  explicitly decide whether to trust it in Codex.
- `startup_unbound` asks the operator to inspect the managed TUI and resolve the
  remaining startup condition. Mutations remain fenced until native binding and
  readiness are verified.

The managed adapter verifies the current native Thread before applying a
mutation. Owned Codex App Server Unix sockets live under
`$NESSION_HOME/agent/runtimes/codex/` (`0700` dir, `0600` socket) with compact
deterministic stems (`r-<16hex>`) and persisted `0600` ownership metadata
(`session_instance_id`, `socket_path`, `server` PID and start identity, `tui`,
`thread_id`, `claimed`). After an Agent restart, `status` and guarded mutations
verify OS, tmux marker, scope, and socket containment before probing the
surviving App Server to reattach (`native_managed`). If ownership holds while
the socket probe is transiently unavailable or capacity is full, `status` keeps
`control_mode = observation_only` and reports `recovery_hint =
reattach_available` without claiming live control. Dead persisted records and
unowned dead orphan sockets are cleaned up safely on startup, failed startup
rollback, `reap_stopped`, and clean `exit`; live sockets and symlinks are never
removed. The native idle check can race terminal input from the Remote TUI.
Cancel acknowledges a request and clients use status to observe termination.
Exit requires idle, closes the owned TUI and App Server, and preserves the
original Session and Codex storage. Resume checks storage authorization and
the exact native ID before launch, then checks the restored Thread. A verified managed server records its exact conversation claim in the Session so another
managed runtime on that Agent can refuse a duplicate restore after service recreation.
If Enter times out, the first admitted mutation matching the observed native
Thread and exact runtime completes the original server's claim. An existing
claim is verified on every subsequent mutation. Runtime
references change when the TUI process changes, including on resume.

Codex inventory and messages read native JSONL rollouts in the authorized
CODEX_HOME, including archived rollouts. The default is the Agent user's
configured Codex home. A live Session can resolve its own native storage.
The Agent seals authorized roots into opaque scope IDs using a private
persistent key. The same Agent and OS user can resolve the scope after the
Session exits. Transcript contents remain in Codex storage. Inventory uses rollout modification time
as observed activity time and reports unknown runtime activity. Message reads
preserve the rollout order and native identifiers where recorded. Incomplete
or unsupported records may reduce completeness. The common service binds
bounded page cursors to the query and the adapter snapshot generation. The
[adapter's capacity guards](../../crates/nession-codex/src/provider.rs) bound
concurrent managed runtimes and history reads. The
[rollout reader](../../crates/nession-codex/src/history.rs) bounds directory
walking, record size, and total message work. Exhausting capacity refuses the
affected operation. A read that reaches its transcript budget reports partial
completeness.

[#5094](https://github.com/BestNathan/nession/issues/5094) owns native
acceptance and evidence for this integration.

## AGY native integration

AGY (`provider_id = "agy"`, `display_name = "Antigravity CLI"`) registers
statically alongside Codex with no version gate, `--help`/`--version` probe, or
startup availability check, sharing the Agent's single `AgyAgentExtension`
context for accounts, native read routes, and storage authorization.

Programmatic Coding Agent `enter` (`new` / `resume`) for AGY **defaults to
`managed_pty`** (#5754, superseding the ACP-only default of #5623/#5620 whose
historical acceptance remains preserved). Explicit
`control_transport = "native_acp"` on `agent.coding-agent.enter` (v1/v2) launches
a headless Nession-managed ACP child (`agy acp --stdio --process-per-session`)
over bounded stdio JSON-RPC with stdout/stderr separation using the Session's
inherited `PATH`, `HOME`, `cwd`, and authorized account/storage scope (#5620,
#5695). Unsupported explicit `control_transport` values refuse with
`Refusal::Unsupported` and never fall back.

- **Managed PTY (default):** launches one owned isolated `agy --no-server
  --settings '{"altScreenMode":"never"}'` TUI window (`nession-agy-tui`) in
  the owning Session via the canonical tmux owner, recorded under
  `@nession_agy_pty_runtime` (`window_id:pane_id:pid:start0:start1`) and
  persisted in `0600` restart metadata (`$NESSION_HOME/agent/agy-runtimes/`).
  It never injects `trustedWorkspaces`, `--dangerously-skip-permissions`, or
  approval-skipping flags; startup authentication/trust prompts surface as
  `Waiting` (`startup_authentication` / `startup_trust`,
  `recovery_hint = resolve_startup_prompt`) requiring human confirmation.
  Runtime I/O delegates exclusively to [`AgyPtyDriver`](../../crates/nession-agy/src/pty.rs)
  over [`ScopedPtyTransport`](../../crates/nession-agent/src/coding_agent_pty.rs)
  under canonical `ControlLease` arbitration (`take_control = false`, zero raw
  `tmux send-keys`). Fresh unbound Managed PTYs report `present` / `unbound`
  (`pre_first_turn`); a guarded initial prompt on a verified clean composer
  correlates acceptance strictly via post-baseline instance-fenced
  `PreInvocation` hook (`rootConversationId` + `lastUserInput`) or canonical
  `transcript.rs` readback. On Agent restart, a surviving owned PTY reattaches
  ONLY when the tmux ownership marker, `(pane_id, pid, start)` OS identity, and
  authorized storage scope all verify; otherwise it stays observation-only.
  Safe `exit` preserves the owning Session shell and refuses while `Busy`.
- **Headless ACP (explicit `control_transport = "native_acp"`):** does not
  require active pane focus, binds real OS `process_start(pid)` identity when
  available, never pretends to have a terminal surface, and surfaces
  `waiting_reason = orphaned_on_restart` / `recovery_hint = resume_after_restart`
  after an Agent restart.
- **Transport switching & mutual exclusion:** Managed PTY and ACP share a
  single-writer fence per authorized conversation; switching requires explicit
  cancel/readback → safe exit (preserving shell) → explicit resume with the
  desired `control_transport`.

Legacy `NESSION_AGY_CONTROL_MODE` is deprecated and ignored without leaking its
value and can never select a runtime launch transport. Failed or missing resume
refuses before launch and never creates a new conversation.

### Coordination boundary with #5755 (Unified Permission Approval Workflow)

`#5754` owns AGY runtime launch/selection (`managed_pty` default, explicit
`native_acp`), owned PTY identity/marker/restart-reattach, guarded
submit/cancel/exit, screen classification (`permission_required` waiting state
with `RecoveryHint::ResolvePermission`), and contextual UI transport badges /
explicit exit-switch controls (hiding fake terminal handoff on headless ACP).

`#5755` owns structured permission registration into `PermissionArbiter`,
`permissions` v1 / `permission.respond` v1 live wiring, Attention sidebar
deduplication/routing, `NativePermissionCard` decision lifecycle, and MCP
`nession_coding_agent_permissions` / `nession_coding_agent_permission_respond`
tools. `#5754` deliberately does **not** add parallel permission registries,
auto-approve prompts, or change MCP permission tools.

Shared files where concurrent edits with `#5755` should be reconciled:
- `crates/nession-agy/src/provider.rs` (`pending_permission` / `respond_permission` / `AcpEventBridge` vs `ManagedPtyRuntime` slots)
- `crates/nession-agy/src/pty.rs` (`AgyScreenClassifier` permission prompt detection)
- `crates/nession-coding-agent/src/service_unified.rs` (`enter_v2` / `submit_v2` vs `register_permission` / `permission_respond_v1`)
- `web/src/capabilities/coding-agent/components/NativeCodingAgentWorkspace.tsx` (`terminalHandoff` gating vs attention routing)

Manually launched `agy` CLI/TUI processes remain observation-only for Coding
Agent APIs: `status` observes them via real OS process identity (`ProcessTable`
+ `process_start` with same-pane descendant collapse) and instance-fenced Hook
correlation (`NESSION_AGY_BINDING_HISTORY`, provisioned by the non-fatal
`nession-agy-observation` plugin covering flat `SessionStart`, `PreInvocation`,
`PostInvocation`, and `Stop` plus matcher-wrapped `PreToolUse`/`PostToolUse`
with atomic `<= 4 KiB` PID/start-time/instance-id stamping). Binding keys on
top-level `rootConversationId` (ignoring subagent events), supersedes earlier
conversations per live `(pid, start_time_ms)` on in-process `/resume`,
`/switch`, `/clear`, or `/fork`, maps `PostInvocation`/`PostToolUse` and
`Stop(fullyIdle=false)` to `Busy` (`Stop(fullyIdle=true)` means `Idle`, not
exit), and fails closed to `Unbound` (`shared_server_hook_crosstalk_fenced`)
whenever hooks execute under a live shared `agy server`. Managed interactive
TUIs via `AgyPtyDriver` launch with `--no-server` and inline `--settings`
(`altScreenMode: "never"`, `trustedWorkspaces`). Persistent history remains
readable (with an empty `Pending` live baseline on `messages()` for newly
entered live ACP conversations), and native `submit`, `cancel`, and `exit` on
observation-only manual TUIs refuse with `Unsupported` after identity and
authority validation (before idle checks, never PTY `send-keys` fallback, and
never terminating unowned TUI processes). Ordinary authorized terminal
interaction remains available through explicit terminal APIs.

Scoped single-writer fencing blocks managed ACP entry and submission whenever
the target Session itself hosts a live `agy` TUI, another Session is bound to
the same conversation or `Ambiguous`, or (for `enter(resume)` and resumed
runtimes) an external `agy conversations list` reports `active` or an unbound
live TUI shares the authorized storage root without a `Complete` + `idle`
index confirmation. Unrelated manual TUIs in other Sessions no longer deadlock
`enter(new)`. Managed ACP runtimes persist minimal `0600` restart metadata under
`$NESSION_HOME/agent/agy-runtimes/` so post-restart `status` surfaces
`waiting_reason = orphaned_on_restart` with
`recovery_hint = resume_after_restart` (`control_mode = observation_only`)
until `enter(resume)` restores the conversation or clean `exit` clears it.
Server-initiated permission prompts (`session/request_permission`) are never
auto-approved: their RPC ID and options are persisted in live runtime state,
transitioning the runtime to `Waiting` (`permission_required`) until an
explicit operator decision is sent via `respond_permission`. `submit` reports
`Accepted` only on native `session/update` or prompt completion evidence,
`InputDispatched` on proven send while in-flight, `Indeterminate` on uncertain
transport failure, and `RefusedBeforeSend` before any write.

Persistent history resolves through a provider-keyed `HistoryScopeResolver`
that preserves Codex opaque scopes unchanged and seals AGY's effective native
data root (and optional enrolled account binding) with a private persistent
AES-256-SIV key. Account-selected scopes revalidate enrollment and revocation
on every use and fail closed whenever native ENV directory isolation is not
established (never falling back to default `$HOME/.gemini/antigravity-cli`).
History reads reuse [`transcript.rs`](../../crates/nession-agy/src/transcript.rs)
as the single file-read owner and remain available when the `agy` executable is
absent, reporting honest `Partial`/`Unknown` completeness for local brain and
auxiliary index reads.

[#5416](https://github.com/BestNathan/nession/issues/5416) owns native
acceptance and evidence for this integration.

## Claude Code native integration

Claude Code (`provider_id = "claude"`, `display_name = "Claude Code"`) registers
statically alongside Codex and AGY in `CodingAgentService` and
`RoutedHistoryScopeResolver` (#5693, #5695).

`ClaudeProvider` composes dual drivers cleanly without duplicate state engines:
its primary structured driver runs a Nession-managed headless bidirectional
`stream-json` child (`Provider::enter` / `submit` / `cancel` / `exit`), while
an optional explicit opt-in [`ClaudePtyDriver`](../../crates/nession-claude-code/src/pty.rs)
is attached at runtime composition using the Agent's `ScopedPtyTransport` and
the single canonical `ClaudeCodeAgentExtension` reader (`pty_*` methods).
Attaching `ClaudePtyDriver` never enables silent RPC-to-PTY fallback on
`Provider::submit`, `cancel`, or `exit`. `ClaudeSessionHost`,
`AgySessionHost`, and `CodexSessionHost` all forward structured lifecycle,
turn, and attention transitions to the Agent's shared `#5581`
`SessionEventProducer` across both driver classes.

Programmatic Coding Agent `enter` (`new` / `resume`) for Claude Code
exclusively launches a Nession-managed headless bidirectional `stream-json`
child (`claude -p --input-format stream-json --output-format stream-json
--verbose --replay-user-messages --permission-prompts host`, plus
`--session-id` or `--resume`) with zero tmux `send-keys` and zero silent PTY
fallback. Cold-start handshakes wait inline for a bounded window and return
`EnterOutcome::Pending` when initialization continues asynchronously. Managed
`submit` writes NDJSON user messages over stdin and reports `Accepted` on
native replay/turn/result evidence, `InputDispatched` on proven flush awaiting
ack, `Indeterminate` on uncertain transport failure, and `RefusedBeforeSend`
before any write. `cancel` sends a programmatic `control_request`
`interrupt`, and `exit` closes stdin cleanly with bounded escalation while
preserving the Session tmux shell.

Tool permission requests (`control_request` with `subtype: "can_use_tool"`)
are never auto-approved; they transition the runtime to `Waiting` with
`waiting_reason = "permission_required"` and `recovery_hint =
"resolve_permission"`, and emit `#5581` `attention.required` (`Approval`)
events.

Manually launched Claude Code TUIs observed via `claude agents --json` and
instance-fenced `claude_binding.rs` hooks project as
`control_mode = "observation_only"` and deterministically refuse `submit`,
`cancel`, and `exit` with `Refusal::Unsupported` before idle checks.

Stdio-bound `stream-json` children cannot survive an Agent restart; minimal
`0600` restart records under `~/.nession/agent/runtimes/claude` let a
restarted Agent report honest `orphaned_on_restart` / `resume_after_restart`
status while durable `ReceiptStore` preserves mutation idempotency.

Persistent history seals the authorized Claude config directory
(`CLAUDE_CONFIG_DIR` or `$HOME/.claude`) into an opaque `HistoryScope` using
AES-256-SIV (`claude-scope-key`) and reuses
[`conversation_resource.rs`](../../crates/nession-claude-code/src/conversation_resource.rs)
and [`messages.rs`](../../crates/nession-claude-code/src/messages.rs) as the
single read owners, returning an explicit empty live baseline for newly
entered conversations whose transcript JSONL has not materialized yet (#5664).
Legacy `nession_claude_*` read/observation routes remain intact as
compatibility projections without duplicating state engines.

## Transport succession

The eight Coding Agent Protocol Units retain their identities. The
[Protocol Kernel](protocol.md) selects contract versions independently of
provider product versions. Registry, conversations and messages offer v2 with
the ID/name descriptor, scope selectors and exact conversation references.
Registry v1 projects unknown availability, no detected version and an empty
capability list. History v1 translates explicit references through the scope
resolver and returns Unsupported for the obsolete runtime selector. Status and
mutation wire contracts remain v1. The existing MCP tools publish typed schemas
from the current arguments.

The [#4949 framework design](../superpowers/specs/2026-12-04-coding-agent-runtime-standard-design.md)
and [#4950 Codex design](../superpowers/specs/2026-12-04-codex-provider-design.md)
record the original delivery and acceptance. Claude and AGY retain their
existing route and transcript contracts.

## Unified Permission Approval Workflow (#5755)

Permission handling reuses the existing Protocol Kernel units
(`agent.coding-agent.permissions` v1, `agent.coding-agent.permission.respond` v1),
`PermissionArbiter`, `OperationCapability`, durable `ReceiptStore`, and `#5581`
`attention.required` / `attention.resolved` events — with zero parallel
permission registries, zero Server writes to providers, and zero global
auto-approval.

### Canonical lifecycle, fencing, and readback

- **Provider hooks**: `Provider::pending_permissions(&SessionRef)` emits
  Agent-internal `NativePermissionSnapshot` records carrying an opaque
  provider-owned `native_key` (never UI-controlled and never correlated by
  text/path alone), safe bounded secret-redacted `SafeParameterEntry` previews,
  exact provider-offered `PermissionChoice`s, and `has_interactive_terminal`.
  `Provider::respond_permission(&GuardedRuntime, native_key, choice_id)` returns
  `NativePermissionResponseOutcome::{Confirmed, Unknown, AlreadyResolved, Expired}`.
- **Stable opaque `permission_ref`**: derived deterministically from
  `(agent_id, session, session_instance_id, provider_id, runtime_generation, native_key)`.
  Repeated observations update the same ref; distinct requests remain distinct.
- **Supersession & honest fallback**: structured pending requests supersede
  matching `fallback:<session>:<provider>:<rt_gen>` entries. Fallback entries
  are materialized only when a runtime is waiting on permission with zero
  structured requests: headless transports (`NativeAcp`, `NativeStreamJson`)
  report `action_kind = "headless_permission_unavailable"` with no fake
  `Return to Terminal` action; terminal-backed transports report
  `action_kind = "native_terminal_prompt"`.
- **Single-winner CAS & durable receipts**: `permission_respond_v1` checks
  durable `ReceiptStore` replay BEFORE touching the provider, claims an
  in-process `in_flight` CAS slot in a short lock (never held across `.await`),
  durably admits a `PermissionRespond` attempt with `indeterminate: true`
  crash fallback, executes `provider.respond_permission`, and records the exact
  outcome (`Confirmed` -> committed, `Unknown` / EOF / partial write ->
  `Indeterminate` pending reconciliation with `SubmitText` and retries blocked,
  transient `Unavailable`/`BackendError` -> does not poison request ID).
- **Attention deduplication**: `CodingAgentObserver::sync_and_emit_permissions`
  emits one `perm:<permission_ref>` `Approval` blocker per active canonical
  request (redacted summary, no raw commands/secrets). `SessionEventProducer`
  supersedes paired generic `permission_required`, `input_required`, and raw
  `<provider>:perm:*` markers for the same `(instance_id, provider_id)`.
  Confirmed `permission_respond_v1` resolves only its matching
  `perm:<permission_ref>` blocker synchronously; unrelated pending permissions
  remain open.
- **Adapter status**:
  - **AGY ACP**: translates `session/request_permission` RPC ID, redacted
    parameters, and exact `options` into structured choices and replies via
    `AcpClient::respond_permission_choice` with bounded readback verification.
    Empty-option requests become `headless_permission_unavailable`.
  - **Claude `stream-json`**: translates `can_use_tool` into explicit
    `allow_once` / `deny` choices and replies via `StreamJsonClient::respond_permission`.
  - **Codex App Server**: reports `waitingOnApproval` honestly as a
    terminal-backed `read_only_fallback` (`has_interactive_terminal = true`,
    `respond_permission` returns `Refusal::Unsupported`).
- **MCP tools**: `nession_coding_agent_permissions` (annotated read-only,
  non-destructive, closed-world) and `nession_coding_agent_permission_respond`
  (annotated mutating, non-read-only, open-world) share the same authorized
  `Endpoint` and `ReceiptStore` as Web/App, with zero raw terminal fallback.
- **Web/App UX**: `NeedsAttentionSection` groups by Session with separate
  session/request counts, defensively dedupes paired markers, and routes
  directly to the matching `NativePermissionCard` (zero `enter`/`resume` calls,
  single `AppPageHeader` owner on App). `Acknowledge` marks read state only and
  never resolves the request.

### Coordination boundary with #5754 (AGY Managed PTY Adapter)

- `#5755` intentionally leaves `AgyProvider::enter` on its existing ACP path
  and does **not** alter AGY default runtime launch or `enter` transport
  selection (owned by `#5754`).
- `#5755` exposes the additive, zero-conflict integration seam in
  `crates/nession-agy/src/pty.rs`:
  - `AgyScreenClassifier::classify_permission_prompt` (strictly separates
    `StartupPrompt` from tool permissions, fails closed as `Ambiguous` on
    conflicting or unrecognized prompts),
  - `AgyPtyDriver::observe_permission_snapshot` (emits canonical
    `NativePermissionSnapshot` keyed by `pty:<pane_id>:<prompt_fingerprint>`),
  - `AgyPtyDriver::respond_permission_under_lease` (re-probes under canonical
    `ControlLease` / `scoped_input`, writes exact mapped key sequence only on
    exact fingerprint match, verifies prompt clearance via bounded readback).
- Once `#5754` lands its managed PTY runtime slot in `AgyProvider`, it wires
  that slot's `pending_permissions` and `respond_permission` directly to these
  two methods without changing `#5755`'s service, Attention, MCP, or UI owners.
