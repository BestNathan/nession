---
name: nession-coding-agent
description: Provider-neutral SOP for observing, entering, submitting, canceling, exiting, and reading conversations of supported coding agents in Nession Sessions.
---

# Coding Agents in a Nession Session

## Purpose and when to use

Use this Skill to discover, launch, drive, and read conversations for any
supported coding agent running inside a Nession Session through the shared
`nession_coding_agent_*` MCP Tools.

Read provider-specific Skills only when operating genuine provider differences:

- Claude Code: `nession-claude` (`skill://nession-claude/SKILL.md`)
- Antigravity CLI (`agy`): `nession-agy` (`skill://nession-agy/SKILL.md`)
- Core Session & terminal fallback SOP: `nession` (`skill://nession/references/session.md`)

## Prerequisites

1. Discover the target `agent_id` via `nession_server_list_agents` and confirm
   the Agent is `online`.
2. For Project-scoped work, follow the core Project Session creation SOP
   (`skill://nession/references/project.md`): resolve the Project ID, call
   `nession_session_create` with Project scope and a stable attempt UUID, and
   confirm the returned Session and `instance_id` in
   `nession_server_project_session_list` before entering or submitting work.
3. Inspect the advertised Tool schemas via `tools/list`; never assume an
   unadvertised operation exists.

## Standard operating procedure

1. **Discover providers**: call `nession_coding_agent_list_providers` for the
   owning `agent_id` to obtain registered provider IDs and display names. Pass
   optional `session` (`<session_name>` or matching `<agent_id>:<session_name>`)
   to include bounded, non-mutating Session-scoped `readiness` probe
   diagnostics (`state`, `probe_scope`, `version`, `capabilities`, `reason`,
   `retryable`, `remediation`) strictly inside that Session's tmux inherited
   environment (never falling back to Agent daemon `PATH`/`HOME`).
2. **Observe runtime status**: call `nession_coding_agent_status` with the
   owning `agent_id` and `session` (`<session_name>` or matching
   `<agent_id>:<session_name>`; foreign agent prefixes are refused) to verify
   the live runtime instance, activity, `binding_reason` diagnostic, any
   `last_verified_conversation_ref`, and bound `conversation_ref`. When
   `discovery.state` is `absent` or `unknown`, additive `readiness` reports
   whether the binary is ready (`ready`, `version`) or why launch would fail
   (`executable_not_found_in_session_path`, `session_env_unobservable`,
   `version_probe_failed`, `version_unsupported`, `acp_subcommand_unsupported`,
   `auth_required`, `auth_failed`, `permission_denied`,
   `workspace_trust_refused`, `probe_timeout`). A verified
   `conversation_ref` can be passed directly to
   `nession_coding_agent_get_conversation`. Nession's Agent maintains
   observation automatically via `CodingAgentObserver` without client polling.
3. **Enter or resume**: call `nession_coding_agent_enter` to start a new
   interactive runtime or resume an explicit `conversation_ref`. For
   `provider_id = "agy"`, omitting `control_transport` defaults to
   `managed_pty` (fresh `mode = "new"` starts `unbound` with
   `binding_reason = "pre_first_turn"` until the first turn binds via
   hook/transcript readback); pass `control_transport = "native_acp"` for
   explicit headless ACP. Assign a unique `operation_request_id` and retain it
   for reconciliation if a call times out. Refusals return structured
   `error.{kind, reason, retryable, remediation, message}` diagnostics without
   leaking secrets or falling back to Agent daemon `PATH`/`HOME`.
4. **Submit, cancel, or exit**: address `nession_coding_agent_submit`,
   `nession_coding_agent_cancel`, and `nession_coding_agent_exit` with the
   verified Session incarnation, runtime instance, provider, and conversation:
   - **Fresh unbound first-turn rule (`submit`)**: on an `unbound`
     (`pre_first_turn`) `managed_pty` runtime, omit
     `expected_conversation_ref` or pass `null` to send the first turn and bind
     the authoritative `conversation_ref` returned in `accepted`. Passing a
     non-null ref while unbound, or omitting/`null` once bound, refuses before
     send with `field = "expected_conversation_ref"`. Replaying the exact same
     `operation_request_id` and payload returns the recorded outcome without
     duplicating delivery even after binding occurs.
   - **Multiline prompts on `managed_pty`**: prompts containing `\n`, `\r\n`
     (normalized to `\n`), and `\t` are delivered atomically via validated
     bracketed paste (`ESC[200~ ... ESC[201~`) followed by explicit Enter — no
     premature Enter splitting. NUL, raw ESC, bare CR, DEL, other C0/C1
     controls, and payloads exceeding the 16384-byte encoded transport budget
     are refused before send with `field = "prompt"`, `retryable = false`, and
     zero prompt leakage.
   - **Exit**: for `nession_coding_agent_exit`, pass `expected_conversation_ref`
     whenever the runtime is bound — omitting it on a bound runtime returns
     `conflict`; omit only when the runtime is unbound.
   Handle `unsupported` directly if the active provider adapter cannot perform
   an operation.
4b. **Inspect and respond to permissions**:
   - Call `nession_coding_agent_permissions` (read-only) with `agent_id` and
     `session` to inspect pending canonical requests, safe redacted parameter
     previews, exact provider `choice_id`s, `revision`, `outcome`, and
     `read_only_fallback`.
   - Call `nession_coding_agent_permission_respond` only with explicit operator
     authorization, supplying the exact `expected_session_instance_id`,
     `provider_id`, `permission_ref`, `expected_revision`, `choice_id`, and a
     stable `operation_request_id`.
   - Never treat notification acknowledgement or read-only inspection as
     approval. Never fall back to raw terminal writes from MCP.
   - If the outcome is `indeterminate` / `unknown`, do NOT resend blindly;
     reconcile with `nession_coding_agent_permissions` and status read-back.
5. **Verify by read-back**:
   - `input_dispatched` reports delivery only, not completion.
   - Read provider evidence through `nession_coding_agent_get_conversation` to
     confirm prompt acceptance or observed progress.
   - After `nession_coding_agent_cancel`, confirm the turn stopped via status
     read-back.
   - After `nession_coding_agent_exit` or any process replacement, observe a
     fresh runtime reference before further mutations.
6. **Browse persistent history**: use `nession_coding_agent_list_conversations`
   with the authorized default storage scope (or supply a `session` context or
   opaque `storage_scope_id`) to locate conversations, then read a page using
   the exact `conversation_ref` returned by the list. Note: `session` resolves
   that Session's authorized **storage scope** (`HistoryScope`), NOT strict
   filtering to conversations currently bound to that Session runtime.

## Recovery and timeout handling

- **Timeout or uncertain result**: a timeout is not an undo. Keep the same
  `operation_request_id` and reconcile via `nession_coding_agent_status` and
  `nession_coding_agent_get_conversation` (or Project/Agent Session lists for
  Session creation) before deciding whether to retry. Never blindly resend a
  prompt.
- **Refusal, conflict, or unbound runtime**: a refusal changes nothing. Read
  the structured `error.{kind, reason, message, field, condition, retryable,
  remediation}` envelope (prompts, secrets, and `storage_scope_id` values are
  never echoed). Fix the named `field` (for example `prompt`,
  `expected_conversation_ref`, `runtime_instance_id`,
  `expected_session_instance_id`, `operation_request_id`, or `session`) or
  follow `remediation` to re-read status/conversation state rather than retrying
  with stale identities.
- **Authorized terminal fallback**: prefer native submit and conversation read-back
  whenever supported. When native control is unsupported and manual terminal
  interaction is explicitly authorized, follow **Capture → Input → Capture** in
  the core Session SOP (`skill://nession/references/session.md`): capture
  before input and after every state-changing batch. PTY delivery does not
  prove submission.
  - Never use raw terminal input to bypass a native refusal, permission wait,
    or held ControlLease.
  - Verify a newly submitted message or explicit queue entry against the
    baseline; `running` alone is insufficient.
  - If the exact prompt remains unsubmitted in a verified ready composer,
    follow the core Skill's one-submit-key recovery and capture again.
  - When busy, waiting, or ambiguous, observe and stop without replay.

## Automatic binding & diagnostic reasons

- Nession's Agent observes manual and managed Coding Agents automatically via
  provider-native hooks/APIs and bounded read-only reconciliation without
  requiring external status polling.
- Pre-first-turn runtimes or pending handshakes report `binding: unbound` with
  explicit `binding_reason` (`pre_first_turn`, `pending_handshake`,
  `missing_hook_env`, `missing_hook_plugin`,
  `shared_server_hook_crosstalk_fenced`, `unsupported_manual_correlation`,
  `stale_process_evidence`, `multiple_candidates`, `orphaned_on_restart`,
  `storage_scope_unavailable`, `reattach_available`).
- `last_verified_conversation_ref` preserves the last verified historical
  conversation reference separately from live `binding` within the same
  Session incarnation; never treat it as live mutation authority.
- For manual AGY TUIs running under a shared `agy server`, hooks lack verified
  per-client attribution and stay fenced (`shared_server_hook_crosstalk_fenced`).
  Use `agy --no-server` for isolated manual hook binding, or programmatic
  `nession_coding_agent_enter` (defaults to Managed PTY for AGY; pass
  `control_transport = "native_acp"` for explicit headless ACP).

## Codex provider notes

- A visible Codex composer can hold text after Enter was delivered. Distinguish
  that draft from a submitted turn or explicit queued prompt; send Enter only
  for a verified ready composer under the bounded one-recovery rule above.
- `enter` resolves the `codex` executable from the addressed Session at call
  time with no static version allowlist. A missing executable fails `enter`,
  while existing authorized history remains readable.
- Discovery can report a manually started Codex TUI as running with unknown
  activity and an unbound conversation. Use authorized terminal fallback only
  when native control is unavailable and the core capture/read-back
  prerequisites hold.
- A managed TUI and its private App Server share the same Codex conversation.
  Obtain a fresh runtime reference after exit, resume, or process replacement.
- Codex history remains readable after the TUI and App Server stop, even if the
  executable is unavailable. When manual and managed sessions use different
  Codex homes, select the matching `storage_scope_id` or Session context and
  keep the exact returned `conversation_ref` for resume.

## Constraints

- Always address calls to the owning `agent_id`; there is no implicit fallback
  to another Agent.
- Never bypass permission waits, control leases, or native refusals with raw
  terminal input.
- Never infer completion from process liveness or PTY delivery alone.
