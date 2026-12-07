---
name: nession-claude
description: The real failure modes of the Claude capability in Nession with their verbatim refusal strings, which boundary each one names, and the correct next inspection step instead of a guess — target validation, offline and unconfigured Agents, absent or unsupported CLIs, enter and submit refusals, stale identities and Skill read errors.
---

# Troubleshooting

A refusal here is a statement about a boundary, not a bug to force past. Every string
below is quoted from `crates/nession-claude-code` and `crates/nession-mcp` at version
1.2.0; where a value is interpolated it is shown as `<…>`.

First classify the shape:

- `isError: true` with `{"error":{"kind":…,"message":…}}` — the call did not produce a
  reply. `kind` is `invalid_argument`, `not_found`, `unavailable`, `timeout`,
  `conflict`, `unsupported` or `backend`; an `unsupported` error also carries a
  stable `reason`.
- a **successful** reply whose typed fields say `refused`, `unknown`, `not_found`,
  `absent` — the Tool answered truthfully that it did not act, and the `detail` names
  the boundary. This is the common case, and the next step is always a read.

## 1. The Tool is not reachable

| Message | `kind` | Which boundary failed | Next inspection |
|---|---|---|---|
| `unknown tool \`<name>\`` | `invalid_argument` | this endpoint's catalog does not hold that name | `tools/list`; never assume a Tool from documentation |
| `` `agent_id` must name the Agent that owns this Tool`` | `invalid_argument` | a **per-Agent** Tool cannot be routed without an owner; a resource read may instead omit it and let the routing host search | re-send with a non-empty `agent_id`, or use a resource-read Tool without one |
| `Agent '<agent_id>' is not in the registry` | `unavailable` (`agent_unknown`) for a contributed Tool; `not_found` on the core Agent Session routes | Server discovery: no such Agent | `nession_server_list_agents` |
| `Agent '<agent_id>' advertises no validated MCP Tool manifest` | `unsupported`, reason `manifest_unvalidated` | that Agent never contributed a readable, validated Claude catalog | pick the Agent that runs Claude, or have it register |
| ``Agent '<agent_id>' cannot serve `<name>` under the approved contract (<state>)`` | `unsupported`, reason `tool_contract_incompatible`, `tool_not_advertised`, `tool_retired` or `tool_not_approved` | this target's Tool contract differs from the approved one, or the target does not advertise the Tool | compare `<state>` from `tools/list` capability evidence; target a compatible Agent or upgrade that Agent. Never read it as "no such conversation" |
| ``this Agent does not advertise contributed Tool `<name>` `` | `not_found` | a direct-Agent (P2P) call reached the Agent's own catalog and that build lacks the Tool | the same catalog check; another Agent's same-named Tool is not a substitute |
| `Agent '<agent_id>' is offline` / `is degraded` | `unavailable` | registered, not currently answering | check the node; do not switch Agent ids silently |
| `this MCP host cannot execute Extension-contributed Tools for the named Agent` | `unavailable` | this host has no routing seam | use a Server-routed or Agent-embedded endpoint |
| ``this MCP host is configured for Agent '<a>', not '<b>'`` | `invalid_argument` | direct-Agent standalone mode names exactly one Agent | target the configured Agent |

### Mixed-version targets

A cluster may legitimately run Agents of different releases. Each target is
evaluated per Tool, so an older Agent keeps serving the unchanged contracts
while a changed Tool is refused **only on that target** with `kind: unsupported`
and `reason: tool_contract_incompatible`; the same call to an upgraded Agent
succeeds. Registration order, Server restarts and reconnects do not change that
result, and there is no cluster-wide minimum-version gate. Upgrade the target
Agent (or address a compatible one) — do not retry an unchanged target and do
not treat the refusal as a missing conversation. The 1.1.0 → 1.2.0 matrix:
status/enter/submit remain compatible; `list_conversations` and
`get_conversation` are incompatible because `#4767` changed their contracts;
the retired raw transcript Tool never becomes routable through a current host.

## 2. The target is refused before anything is observed

For control/status Tools, from `crates/nession-claude-code/src/tools/mod.rs`, and
always `invalid_argument`. Nothing was read, nothing was sent. Read Tools use the
same rules only when they actually address one Agent; an absent `agent_id` is a
bounded search, not a malformed target.

```text
this Claude provider is Agent '<local_agent_id>', not '<agent_id>'
```

```text
`session_id` must name a Session on the named Agent as `agent_id:session_name`
```

A malformed `session_id` is what this catches: a bare name (`dev`), the empty suffix
(`agent-a:`), a foreign prefix (`agent-b:dev`) or the whole Session id repeated. Take
`session_id` from `nession_agent_list_sessions` output, which already spells it
`<agent_id>:<session_name>`.

Empty arguments answer `` `<field>` must be a non-empty string``, and an unexpected key
answers as a deserialization `invalid_argument` — every input type is
`deny_unknown_fields`, so `additionalProperties` is `false`.

## 3. Claude is not installed, not usable, or not observable

These arrive as a **successful** `nession_claude_status` reply with `process: unknown`
and a `detail`. Read `observation` first: it tells you which claim is being made.

| `observation` | `detail` | What it means | Next step |
|---|---|---|---|
| `unknown` | `Nession Session '<session_name>' is not observable: <error>` | the Session itself cannot be inspected | list Sessions on that Agent; the name may be gone |
| `unknown` | `process membership is unavailable: <error>` | process discovery failed | a transient node problem; re-read, do not infer "not running" |
| `unknown` | `Claude is running in this Session but Agent view did not report a process belonging to it; activity is unknown` | membership and the CLI's answer do not join | treat activity as unknown; never render it as `idle` |
| `absent` | ``a Claude process is in this Session, but no `claude` executable was found in its environment`` | not installed, or not on the **Session's** `PATH` | the Session environment is the boundary — check it, not the daemon's |
| `unsupported` | ``this Claude CLI does not offer `agents --json` `` | the CLI predates the command this build reads | upgrade Claude; compatibility is observed, never version-allowlisted |
| `cannot_observe` | `` `claude agents --json` failed: timed out after <n>s``, or `` `claude agents --json` exited unsuccessfully: <stderr> `` | the CLI exists but its answer could not be read truthfully | retry the read; still unknown, never `idle` |

`not_running` with `observation: verified` is not an error — it is the observed fact
that the Session holds no Claude process. Earlier conversations remain readable and
resumable; see `references/recovery.md`.

## 4. Enter refused or stayed pending

| Detail | Status | Meaning and next step |
|---|---|---|
| `Claude Workspace Trust could not be prepared before launch: <error>` | `refused` | the fail-closed trust preflight did not pass; the prefixes are `session context unavailable:`, `session context invalid:`, `refused:`, `malformed Claude state file:`, `unreadable Claude state file:`, `write failed:`. Fix the Session context; nothing was launched |
| `Claude runs inside a Nession Sandbox execution in this Session; its in-sandbox working directory and Claude configuration cannot be verified from the Agent, so Workspace Trust is not prepared` | `refused` | a deliberate boundary: the host cannot see the in-sandbox root | enter from the native side, or attach and answer the dialog yourself |
| `the Session's Sandbox context could not be verified before launch: <error>` | `refused` | the preflight itself failed | re-read the Session's Sandbox state |
| `Claude is not verifiably idle; refusing to redirect it or create a concurrent transcript writer` | `refused` | busy/waiting/unknown Claude is never redirected | read `waiting_for`; if Claude needs input or approval, only a person can give it |
| `the Claude process state is unknown; refusing to send input` | `refused` | no send happens on an unknown process | re-read status |
| `` `conversation_id` is required for `mode: resume` `` | `invalid_argument` | resume is explicit and never means "the newest" | list conversations and name one |
| `` `conversation_id` must be omitted for `mode: new`; the Agent chooses the new conversation id before launch `` | `invalid_argument` | the Agent mints the UUID | omit it |
| `the launch was sent but the resulting conversation is not yet verified; read status before relying on it` | `pending` | **a send already happened** | call status; do **not** enter again |
| `the launch command was not confirmed; inspect the Session before retrying: <error>` | `pending` | the launch line's delivery is unproven | inspect the Session, then status |
| `the in-process command was sent but the resulting exact conversation id is not yet verified` | `pending` | `/clear` or `/resume` may still be settling | status, then re-read the id |

## 5. Submit refused or came back unknown

| Detail | Status | Next step |
|---|---|---|
| `Claude is not verifiably running in this Session; refusing to submit` | `refused` | nothing was sent; check `process`/`observation` |
| `Claude is not idle (busy, waiting or unknown); refusing to submit` | `refused` | wait for a verified `idle`, or attach |
| ``the verified conversation does not match `conversation_id`; re-read status and retry against the actual conversation`` | `refused` | re-read status and address the live id |
| ``the addressed conversation could not be read back before sending; refusing to submit without a verifiable delivery baseline — read the conversation and retry`` | `refused` | the read path failed; nothing was sent |
| `the Claude composer holds unsubmitted input (<evidence>); refusing to append — inspect the Session and reconcile the composer before retrying` | `refused` | `<evidence>` is one of: `unsubmitted text in the input box`, `an unsent paste placeholder`, `an input overflow indicator`, `multi-line or wrapped input in the input box`. A second send would concatenate prompts |
| `the Claude input box is not verifiably ready (startup or a provider dialog may be on screen); read status and inspect the Session before retrying` | `refused` | the TUI may still be starting, or showing a dialog |
| `the Claude input box could not be read; refusing to submit blind: <error>` | `refused` | the pane capture failed; re-read status |
| `the input was sent but its submission was not confirmed by read-back within the verification window; read the conversation back before retrying` | `unknown` | **read the conversation first.** If the prompt is there, do not resend it |
| `the input may or may not have reached Claude; read the conversation back before retrying: <error>` | `unknown` | same: confirm before any retry |

Argument refusals are separate: `` `conversation_id` must be the verified conversation the caller expects``,
`` `prompt` must not be empty``, and `` `prompt` must be one line; newlines are refused so one call cannot submit multiple prompts``.

`input_sent` means submission was confirmed by read-back. It is a **delivery phase**,
not an execution result: there is no operation id, no result object and no
get-result Tool. Progress is the same conversation read again later.

## 6. Reads: empty, missing, pending, ambiguous or incomplete

The two read Tools report a provider-neutral `state`; a distributed search also
reports `coverage`.

| Reply | Meaning | Next step |
|---|---|---|
| `state: ready`, `items: []` | a successful answer: this scope holds no conversations | not a failure — do not create one to "fix" it |
| `state: unavailable` | the authorized roots or the Session scope cannot be observed | re-read the Session/host; this is not "no conversations" |
| `state: not_found` | no authorized root holds the named `conversation_id` | re-list and name a real id; nothing is substituted |
| `state: pending` | the Session's current id is known but its transcript is not materialized | keep that `conversation_id`; read it again later. Never use the previous conversation |
| `state: ambiguous` | more than one authorized root/Agent answered for the id | choose an explicit `agent_id` / id; the Tool never picks |
| `coverage.complete: true`, no match | every in-scope Agent answered and none holds the resource: an authoritative `state: not_found` | the resource is absent in this scope; nothing is substituted |
| `coverage.complete: false` | at least one Agent did not contribute: this is **not** an authoritative absence | read `coverage.agents`, retry the transient gaps, or target an explicit Agent after it recovers |
| `coverage.agents[].state: unsupported` | a confirmed contract/Tool gap, terminal until that Agent re-registers a compatible contract | do not retry that source forever; upgrade or exclude it deliberately |
| `coverage.agents[].state: unavailable` | offline, timeout, or a capability fact not validated | retryable while the cursor remains valid; do not count it as searched |
| `coverage.agents[].state: error` | the owner's reply was malformed or the executor failed | treat as a coverage gap, inspect the target's logs |
| `state: error`, `detail: listing_changed` | the listing changed between pages | reload from the newest page (no `cursor`) |

Selection refusals (all `invalid_argument`): ``exactly one of `conversation_id`
and `session_id` is required``, a blank selector field, a conflicting explicit
`agent_id` vs a canonical Session prefix, and a cursor from a different query.
A legacy both-ids call is accepted: `conversation_id` selects and `session_id`
is only a hint.

No reply carries a filesystem path. Raw records, subagent transcripts and
record chunks are not MCP capabilities after #4767; use the Web/App raw
inspector when that level of detail is genuinely required.

## 7. Endpoint, Skill and timeout refusals

| Message | Meaning |
|---|---|
| `401` with `WWW-Authenticate: Bearer`, no body | missing, malformed or wrong inbound credential |
| `no product Skill is published at <uri>` | `skills/get` on a URI this generation does not publish — no filesystem or alternate-owner fallback |
| `<uri> is not a published Nession knowledge file` | `resources/read` on a path outside the allowlist |
| `a published knowledge file could not be read as UTF-8 text` | an internal packaging fault; report it |
| `pagination cursor is from catalog revision <issued>, the current revision is <current>; restart the listing without a cursor` | the catalog changed mid-enumeration |
| `malformed pagination cursor "<value>"` | a cursor was fabricated rather than taken from a listing |
| `the MCP tool executor is saturated; retry later` | concurrency bound reached (`kind: timeout`) |
| `the MCP tool executor is shutting down` | host is draining (`kind: unavailable`) |
| ``tool `<name>` timed out before returning a result. A write may already have started or completed; inspect the affected state before retrying. The timeout does not imply rollback`` | the call outlived its budget — see `references/recovery.md` |

`skills/list`, `skills/get`, `resources/list` and `resources/read` answer
*method not found* to a `2025-03-26` peer: the Skills surface belongs to the
`2026-07-28` era, and a legacy session is served Tools only.

## Read next

- `references/recovery.md` for what is safe to retry after any of the above.
- `references/lifecycle.md` for which layer owns the state you are chasing.
- `references/capability-boundaries.md` for behaviour that is by design, not a defect.
- `references/mcp.md` for the discovery and result shapes.

## Provenance and version scope

Read in this repository: `crates/nession-claude-code/src/tools/{mod.rs,nession_claude_status.rs,nession_claude_enter.rs,nession_claude_submit.rs,nession_claude_list_conversations.rs,nession_claude_get_conversation.rs}`,
`crates/nession-claude-code/src/{control.rs,composer.rs,plugin.rs,workspace_trust.rs,conversation_reader.rs,conversation_resource.rs}`,
`crates/nession-claude-code/src/mcp/{cli.rs,config.rs}`,
`crates/nession-claude-code/src/protocol/{conversations,messages,transcript_records,transcript_record}/v1.rs`,
`crates/nession-agent/src/claude_control.rs`, `crates/nession-agent/src/claude_workspace_trust.rs`,
`crates/nession-mcp/src/{service.rs,error.rs,registry.rs,tool.rs,backend.rs,skills.rs,provider.rs,protocol.rs,distributed.rs,canonical.rs}`,
`crates/nession-mcp/catalog/mcp-owner-contracts.v1.json`,
`crates/nession-mcp/src/remote.rs`, `crates/nession-server/src/server/{extension_tools.rs,mcp.rs}`,
`crates/nession-agent/src/mcp_call.rs`,
`crates/nession-agent/tests/integration/mcp.rs`,
`docs/architecture/{mcp.md,claude-agent-view.md,claude-workspace-trust.md}`.

Workspace version 1.2.0 (`Cargo.toml`); latest release tag `v1.2.0`. Strings are
verbatim from that build; the stable contract is the `kind`, the optional
`reason` and the typed state fields, so treat a worded difference as
informational and the classification as the promise.
