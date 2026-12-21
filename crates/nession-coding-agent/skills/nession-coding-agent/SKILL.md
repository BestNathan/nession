---
name: nession-coding-agent
description: Observe and control a supported coding agent in its Nession Session and read authorized conversations.
---

# Coding agents in a Nession Session

Address each call to its owning `agent_id`. Use
`nession_coding_agent_list_providers` for registered IDs and display names.
Use `nession_coding_agent_status` with a Session to identify the current runtime
and binding. Call the operation directly and handle Unsupported if the adapter
cannot perform it.

For work in a Nession Project, resolve its ID through the Server and create
the Session with `nession_session_create`, Project scope and a stable attempt UUID. Verify the returned Session and
instance in the Project Session List before entering or submitting work.
After a refusal or uncertain result, inspect the Project and Agent Session
lists. Keep the dispatch pending until the expected association is confirmed.

Use `nession_coding_agent_enter` to start a new interactive TUI or resume an
explicit conversation. Use the verified Session incarnation, runtime instance,
provider and conversation for `nession_coding_agent_submit`,
`nession_coding_agent_cancel` and `nession_coding_agent_exit`. Assign each
intended action an `operation_request_id` and retain it while reconciling a
timeout. Confirm runtime state or conversation progress before resubmitting.

`input_dispatched` reports terminal delivery. Read provider evidence through
`nession_coding_agent_get_conversation` to confirm prompt acceptance or observed
progress. Use `nession_coding_agent_list_conversations` with the authorized
default storage scope to find inactive conversations. Supply either a Session
context or an opaque `storage_scope_id` to select another authorized scope.
Read a page with the exact `conversation_ref` returned by the list. When the provider reports
structured history unsupported, `nession_agent_session_capture` can show the
terminal and `nession_agent_session_input` provides explicit raw input.

Prefer native submit and conversation read-back. For explicit terminal
fallback follow **Capture → Input → Capture** in the core Nession Skill
(`skill://nession/references/session.md`): capture before input and after
every state-changing batch. PTY delivery does not prove submission.
Do not fall back to bypass a native refusal, a permission wait or a lease.
Verify a newly submitted message or explicit queue entry against the baseline;
running alone is insufficient. If the exact prompt remains in a verified
ready composer, follow the core Skill's one-submit-key recovery and capture
again. When busy, waiting or ambiguous, observe and stop without replay.

## Codex

A visible Codex composer can hold text after Enter was delivered. Distinguish
that draft from a submitted turn or explicit queued prompt. Enter is safe
only for the verified ready composer under the bounded recovery rule above.

Enter resolves the CLI from the addressed Session at the time of the call.
The provider has no supported-version list or startup version check. A
missing executable fails enter while existing authorized history remains
readable.

Discovery can report a manually started TUI as running with unknown activity
and unbound conversation. Use the terminal to control that TUI when native
control is unavailable and the core capture/read-back prerequisites hold. A managed TUI and its private App Server share the
same Codex conversation. Use a fresh runtime reference after an exit and
resume, or after any observed process replacement. Submit and exit require
verified readiness, and a cancel acknowledgment requires status readback to
confirm the turn stopped.

Codex history can be read after the TUI and App Server stop, even if the
executable is unavailable. Use the default authorized scope or a Session
context to find conversations, and keep the returned exact reference for
resume. When manual and managed sessions use different Codex homes, select
the corresponding storage scope.
