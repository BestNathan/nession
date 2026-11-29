# Claude Agent View Observation (`#3779`)

## Source of truth

Claude's live activity is observed **on demand** from the official
`claude agents --json` command, run in the affected Nession Session's own cwd
and environment. It is never derived from a lifecycle-hook-maintained busy/idle
store, never from `~/.claude/jobs/state.json`, and never from transcript
recency. A transcript records what happened; Agent view reports what the CLI
observes now.

`crates/nession-claude-code/src/agent_view.rs` owns this contract:

* it parses the command's JSON into typed interactive activity
  (`busy|waiting|idle`, with `waitingFor`) and background state
  (`working|blocked|done|failed|stopped`), preserving unknown strings verbatim;
* a missing `sessionId` is `None` — never inferred from cwd, process name or the
  newest transcript;
* process identity is **not** decided here. Whether a reported `pid` belongs to
  the specific Nession Session is the Agent's existing process-discovery query,
  which the host performs before presenting a state as verified.

## Four distinct answers

| Result | Meaning |
|---|---|
| `Supported { sessions }` | The CLI answered `agents --json` with records this build can read. The reported version is recorded for diagnostics, not used as an admission gate. |
| `Unsupported { reason }` | The CLI exists but rejects `agents --json` (for example, an older CLI without the command). |
| `CannotObserve { reason }` | The CLI runs but this build cannot truthfully read the answer (failed/timed-out run, malformed output). |
| `Absent` | No `claude` executable was found. |

None of the non-`Supported` answers is ever presented as `idle`, and
`CannotObserve` is not `Absent`: "I could not ask" and "there is no Claude" are
different claims.

## CLI compatibility is observed, not pre-gated

The probe **attempts** `claude agents --json` on every installed CLI and lets
the answer decide:

* any version that prints the shaped records is interpreted normally — a newer
  or older version is not refused merely because it is absent from a list;
* an older CLI that does not offer the command is `Unsupported`, carrying the
  CLI's own refusal;
* a failed, timed-out or unparseable answer is `CannotObserve`.

The captured `2.1.326` output remains the fixture that documents the shape
(interactive `waiting`/`busy`/`idle`, background `blocked`); it is evidence, not
a runtime allowlist. Additive CLI changes are tolerated because unknown fields
are ignored; an incompatible shape fails closed as `CannotObserve` rather than
being guessed. The e2e runtime can install and select the CLI version under
test (`agentCliVersions` / `NESSION_AGENT_CLI_VERSIONS`), and records the
requested/resolved version in `runtime.json`.

## Control: enter and submit

`nession_claude_enter` selects a conversation explicitly:

* Before it launches, it prepares Claude's own Workspace Trust from the
  Session's live working directory and observed Claude environment; a failure is
  a truthful refusal, never a launch into an unseen blocking dialog. The
  resolution, authorization boundary and write semantics are owned by
  [Claude Workspace Trust](claude-workspace-trust.md) (`#4073`).
* `mode: new` chooses a fresh UUID **before** launch (shell path:
  `claude --session-id <uuid>`) or uses in-process `/clear` only when Claude is
  verifiably idle. A preexisting Claude is never overwritten.
* `mode: resume` requires an explicit `conversation_id` (shell:
  `claude --resume <id>`, in-process: `/resume <id>`); it never means "the
  newest".
* Busy, waiting or unknown activity is refused. Enter and submit share one
  write lock per Agent, so two calls cannot be concurrent writers to one
  transcript.
* The result is `entered` only after the resulting conversation id is verified;
  otherwise `pending` with a read-back instruction. Nothing is reported as
  entered on a guess.

`nession_claude_submit` requires the verified idle conversation and the
caller's expected `conversation_id` (a stale mismatch refuses). It sends one
literal prompt line and answers `input_sent` with the verified actual id. That
is a **delivery** phase, not an execution result: there is no operation id, no
result object and no `get_result`. An unconfirmed send is `unknown` and must be
read back through the conversation readers before retrying.

## Reading conversations (resource-first, `#4767`)

Two read Tools expose semantic conversations. A conversation is a persisted
Claude resource, not a property of a Nession Session:

| Tool | Resource selector | Session selector |
|---|---|---|
| `nession_claude_get_conversation` | `conversation_id`, readable with no Session/cwd/binding | `session_id` → verified live current id → the same resource reader |
| `nession_claude_list_conversations` | authorized provider roots, optional `cwd` filter | `session_id` → the documented `claude-code.conversations` filtered view |

`crates/nession-claude-code/src/conversation_reader.rs` is the seam: it calls
the same `ClaudeCodeAgentExtension` the Agent's Protocol routing uses.
`conversation_resource.rs` owns authorized root discovery and exact-id
resolution; `messages.rs`/`canonical` remain the one message parser and cursor
owner.

* **No binding/cwd gate.** `conversation_resource::ProviderRoots::effective`
  derives roots from the process's effective user config and, when a Session is
  named, that Session's observed `HOME`/`CLAUDE_CONFIG_DIR`. A caller cannot
  pass a filesystem root. Exact-id lookup scans each root's project directories
  for `<id>.jsonl`, verifies the transcript's own `sessionId`, canonicalizes
  and requires containment; a symlink that leaves the root is refused. The same
  id in two roots is `ambiguous`, never first-match.
* **Session selector is live status, not a binding guess.** The Tool calls the
  same verified `claude agents --json` observation the status Tool uses. No
  current id → `unavailable`; a current id whose transcript is not materialized
  → `pending` for that id, never the older conversation. The Activity cache is
  display metadata, not resource visibility.
* **Optional Agent.** `agent_id` is optional for reads. A named Agent is the
  only target; a canonical `agent_id:session_name` routes directly. Without
  one, the routing host performs a bounded fan-out (≤32 Agents, 8 concurrent,
  5 s per Agent, 15 s total) and reports coverage; duplicates are `ambiguous`
  and unavailable Agents make the answer incomplete rather than `not_found`.
* **Legacy both ids.** `conversation_id` selects; `session_id` is a deprecated
  context hint only, never a gate or fallback.
* **No path exposure.** Conversation identity is opaque; the output contracts
  contain no transcript path. `cwd` is the transcript's recorded display fact.
* **Raw records stay internal.** `claude-code.transcript-records` /
  `claude-code.transcript-record` remain the Web/App raw inspector's Units and
  are not projected as MCP Tools. An obsolete `nession_claude_get_transcript`
  call is the normal unknown-Tool error.

## Not this module

* No new Hook state, no hook-maintained activity store and no expanded plugin
  surface. The existing SessionStart/SessionEnd binding hook remains the
  compatibility identity path until a verified replacement is proven.
* No transcript parsing, cursor or path semantics. Those belong to the existing
  conversation/transcript readers.
* No Nession Session-ownership decision. The Agent's process discovery remains
  the authority for "is this PID in this Session".
