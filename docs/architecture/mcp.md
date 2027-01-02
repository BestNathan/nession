# MCP Access Layer (`#3264`)

Nession exposes a small set of **business capabilities** to AI clients through
[MCP](https://modelcontextprotocol.io). MCP is an application access layer, not
another Protocol Unit: it calls the owners the Web, CLI and runtime already
have, and the same Tool keeps one name, schema and error contract in every
hosting mode.

The semantic owner of a Tool is the owner of the authoritative state or action,
**independent of where the MCP endpoint runs or how the request routes**. The
Protocol routes behind the removed Tool projections still exist and are still
used by the Web, CLI and Server.

Client-side configuration is a different owner: Claude Code's MCP inventory,
scoped management, explicit discovery and the one-click Nession registration
are documented in [claude-code-mcp.md](claude-code-mcp.md). That integration
reads and writes Claude's configuration; it does not add or change a Tool here.

```text
MCP client ── Streamable HTTP /mcp ──▶ nession-mcp
                                         │
                        ┌────────────────┴────────────────┐
                        │                                 │
                 Standalone host                 Embedded host
          (Server routing, or explicit     (Server or Agent services)
           direct-Agent mode)
```

## Tools

The canonical live catalog contains **100 Tools**: **60 baseline** Tools plus
**40 Extension-contributed** Tools (5 `claude-code`, 10 `nession-coding-agent`,
25 `nession-chrome`), tracked with 11 retired tombstones in
`crates/nession-mcp/catalog/mcp-tool-lifecycle.v1.json` and exported as a single
source of truth in `crates/nession-mcp/catalog/mcp-canonical-catalog.v1.json`
(`#5819`, `#5820`, `#5879`, `#5883`, `#5884`, `#5894`).

The baseline catalog has sixty Tools (59 active + 1 deprecated alias):

| Semantic owner | Tool | Operation |
|---|---|---|
| Server | `nession_server_list_agents` | `server.agent.list` (registry discovery) |
| Server | `nession_server_project_list` | `server.project.list` (Project discovery including `revision`) |
| Server | `nession_server_project_get` | `server.project.get` (canonical declaration including `revision` and unified `locations[]`) |
| Server | `nession_server_project_create` | `server.project.create` (non-destructive create with UUID `request_id` idempotency, #5820) |
| Server | `nession_server_project_update` | `server.project.update` (non-destructive partial metadata patch with `expected_revision` CAS; never touches `locations[]`, #5820) |
| Server | `nession_server_project_location_upsert` | `server.project.location.create` / `.update` (unified Existing/Managed Location upsert with `expected_revision` CAS, create `request_id` idempotency, atomic `is_default`, zero host path on Managed, #5820) |
| Server | `nession_server_project_location_observe` | `server.project.location.observe` (read-only live Agent observation with `agent_offline` degradation and zero host path leakage on Managed, #5820) |
| Server | `nession_server_project_session_list` | `server.session.list` filtered by current Project association |
| Server | `nession_session_create` | `server.session.create` with explicit `scope` (`project`/`standalone`), Project validation and association |
| Server | `nession_server_project_session_create` | `[DEPRECATED since 1.6.0; removal 1.11.0]` alias delegating directly to `nession_session_create` with Project scope |
| Server | `nession_server_env_list` | `server.env.list` (Server and online-Agent file metadata) |
| Server | `nession_server_env_get` | `server.env.get` (read raw file content) |
| Server | `nession_server_env_write` | `server.env.write` (create/overwrite with in-use guards) |
| Server | `nession_server_env_delete` | `server.env.delete` (delete with in-use guards) |
| Server | `nession_server_session_env_binding_get` | `server.session.env.binding.get` (desired + observed state) |
| Server | `nession_server_session_env_binding_set` | `server.session.env.binding.set` (whole ordered replacement, revision CAS) |
| Server | `nession_server_session_env_binding_reapply` | `server.session.env.binding.reapply` (re-resolve at a new revision) |
| Server | `nession_server_image_list` | `server.image.library.list` / `server.image.library.get` (canonical catalog read model across Web, CLI, and MCP, including `storage_mode` and `remote_sources`; legacy `server.image.list`/`get` are superseded, #5791, #5845) |
| Server | `nession_server_image_pull` | `server.image.pull.{resolve,submit,get}` (accepts optional `storage_mode`: `cache_on_server` or `reference_only`; reports `local_repository`, `local_tag`, `layer_digest`, and `manifest_digest`, #4930, #5791, #5845) |
| Server | `nession_server_image_pull_policy_get` | `server.image.pull.policy.get` (read-only redacted OCI pull policy, #5790) |
| Server | `nession_server_work_list` | `server.work.list` (read-only list of Nession-owned Native Works, #5879) |
| Server | `nession_server_work_get` | `server.work.get` (read-only Native Work detail; supports minimal `native:` prompt self-fetch, #5879) |
| Server | `nession_server_work_create` | `server.work.create` (non-destructive Native Work create, #5879) |
| Server | `nession_server_work_update` | `server.work.update` (non-destructive Native Work update, #5879) |
| Server | `nession_server_work_binding_list` | `server.work.binding.list` (read-only list of pure-reference Work–Session bindings, #5879) |
| Server | `nession_server_work_binding_create` | `server.work.binding.create` (non-destructive Smart-Session-only Work binding; bare shells refused fail-closed, #5879) |
| Server | `nession_server_work_binding_update` | `server.work.binding.update` (non-destructive binding `relation_state` / `sort_order` / `dispatch_meta` update, #5879) |
| Server | `nession_server_work_binding_delete` | `server.work.binding.delete` (unbind without killing the Session, #5879) |
| Server | `nession_server_worker_list` | `server.worker.list` (read-only template discovery with `project_id`/`agent_id`/`target_kind` filters, #5884) |
| Server | `nession_server_worker_get` | `server.worker.get` (read-only template definition and `revision`, #5884) |
| Server | `nession_server_worker_create` | `server.worker.create` (non-destructive Worker creation; rejects `model`/`account_ref`, #5884) |
| Server | `nession_server_worker_update` | `server.worker.update` (CAS update with required `expected_revision`; rejects `model`/`account_ref`, #5884) |
| Server | `nession_server_worker_run` | `server.worker.run` (launch Session from Worker with optional pure `work_ref`, #5884) |
| Server | `nession_server_timer_list` | `server.timer.list` (read-only Timer discovery with `owner_kind`/`owner_id`/`agent_id`/`status` filters, #5884) |
| Server | `nession_server_timer_get` | `server.timer.get` (read-only definition, `revision`, and assignment status, #5884) |
| Server | `nession_server_timer_create` | `server.timer.create` (non-destructive Timer creation with closed `worker_execution`/`session_submit_execution`, #5884) |
| Server | `nession_server_timer_update` | `server.timer.update` (CAS update with required `expected_revision`; rejects `model`/`account_ref`, #5884) |
| Server | `nession_server_timer_pause` | `server.timer.pause` (safe CAS pause with required `expected_revision`, #5884) |
| Server | `nession_server_timer_resume` | `server.timer.resume` (CAS resume with required `expected_revision`, #5884) |
| Server | `nession_server_timer_trigger` | `server.timer.trigger` (manual run trigger with optional `idempotency_key`, #5884) |
| Server | `nession_server_timer_assignments` | `server.timer.assignments` (read-only Agent realization diagnostics, #5884) |
| Server | `nession_server_timer_runs` | `server.timer.runs` (read-only bounded sanitized run history, #5884) |
| Server | `nession_server_timer_run_timeline` | `server.timer.run-timeline` (on-demand redacted run timeline from executing Agent, #5884) |
| Server | `nession_server_timer_run_log` | `server.timer.run-log` (bounded on-demand redacted execution log from executing Agent, #5884) |
| Server | `nession_server_timer_keep_session` | `server.timer.keep-session` (pin active Timer-launched Session against auto-reclaim, #5884) |
| Server | `nession_server_timer_cancel_run` | `server.timer.cancel-run` (cancel active run fenced by `timer_id`/`run_id`, #5884) |
| Server | `nession_memory_status` | `server.memory.status` (read-only per-Project opt-in policy, shard catalog, and node sync/FTS5 status, #5894) |
| Server | `nession_memory_search` | `server.memory.search` (read-only cross-node offline SQLite FTS5 search over active curated records, #5894) |
| Server | `nession_memory_retrieve` | `server.memory.retrieve` (read-only `<= 7d` hot + active curated default; explicit `cold_fetch` trigger for bounded drill-down, #5894) |
| Server | `nession_memory_curate` | `server.memory.record.{stage,promote,resolve}` (non-destructive curated write enforcing `RedactionGate`, `< 350 KiB`, P0 `provenance[]` on `main`, and contested conflict handling, #5894) |
| Server | `nession_memory_retract` | `server.memory.record.retract` (destructive logical retraction tombstone immediately hiding records from FTS5/default search, #5894) |
| Agent | `nession_agent_list_sessions` | the named Agent's live Session state |
| Agent | `nession_agent_kill_session` | `agent.session.kill` on the named Agent, bound to the caller-observed instance |
| Agent | `nession_agent_session_capture` | read the named Agent's active Session pane as normalized text, a deterministic PNG, or both from one snapshot |
| Agent | `nession_agent_session_input` | ordered literal text and allowlisted key actions through the Session's ControlLease lane |
| Agent | `nession_agent_get_session_metadata` | Agent-owned Session work context (title/description/tags/revision + instance identity) |
| Agent | `nession_agent_update_session_metadata` | Agent-owned partial metadata update with incarnation + revision preconditions |
| Agent | `nession_agent_mount` | mount an approved OCI image by catalog `image_digest` or direct public OCI `image_ref` onto the named Agent or Session (#4930, #5845) |
| Agent | `nession_agent_mounts` | inspect mounted image bindings and physical mount status on the named Agent |
| Agent | `nession_agent_unmount` | unmount an existing image binding from the named Agent or Session |

A host that composes Extension contributions (`#3778`) advertises them after
these under the same typed contract.

`nession_server_list_agents` answers from the Server's registry — registration,
heartbeat and advertised addresses — not from a live query of an Agent. The
`nession_agent_*` Tools always require an explicit, non-empty `agent_id`; there
is no implicit "this host" fallback, and a missing, empty or mismatched target
is refused rather than redirected.

### Session Kill instance precondition (#4302)

`nession_agent_kill_session` requires `expected_instance_id`: the durable tmux
incarnation the caller observed from `nession_session_create`,
`nession_agent_list_sessions` or `nession_agent_get_session_metadata`. A
missing or empty value is an `invalid_argument` refusal at the Tool.

Every hosting adapter forwards the precondition on its canonical payload
(`agent.session.kill` directly or through the Server broker,
`server.session.kill` for the Server-routed standalone host), and the Agent's
`SessionManager::kill_session_guarded` is the one enforcement owner: it reads
the name's current `@nession_instance_id` and compares **before** terminating,
inside the same keyed Session mutation lane a same-name create is serialized
on. A stale caller whose Session A was replaced by a same-name B is a
`conflict`; B keeps running with its identity, environment binding, Sandbox
resources and attachment. A matching precondition kills exactly once; a
settled name is `not_found`. The classification travels back through each
route's own refusal shape (error code, command `error_kind`, reply
`error_kind`), so every hosting mode reports the same `conflict` kind.

The wire field is optional: the legacy Web/CLI name-addressed kill
(`server.session.kill` / `client.session.kill` without a precondition) is
unchanged, and only the AI-facing Tool makes it mandatory. A timed-out or
disconnected guarded kill keeps the outcome-indeterminate semantics below —
and a queued kill that starts only after a replacement now refuses as a
`conflict` instead of terminating the successor.

### Session capture and input (#4860)

Two Agent-owned Tools observe and drive an existing Session. Both require
`agent_id`, `name` and the caller-observed `expected_instance_id`; a missing,
empty or stale target is a typed `invalid`/`conflict` refusal, never a fallback
to the MCP host, a same-name replacement or another Agent.

`nession_agent_session_capture` reads the active pane and is a strict
**Observer**: it never attaches, resizes or takes the ControlLease, and it works
with no Web client attached. `mode` is `text` (default), `image` or `both`.
`history_lines` is bounded to 0..=2000, is text-only, and requesting it with
`mode=image` is an `invalid_argument` before any target is asked.

- One bounded styled `capture-pane` answer is parsed per call; the text and the
  image are derived from that same immutable grid, so they cannot describe
  different screens. The pane observation before and after the capture must
  agree on pane id, geometry, alternate-screen state and durable instance; three
  bounded attempts, then an explicit `unavailable` mismatch refusal. The cursor
  is reported as known only when that observation proved one.
- Text is normalized by a real state machine, not a regular expression: CSI,
  OSC, DCS and lone ESC sequences are consumed whole; C0/C1 controls, DEL and
  bare carriage returns are dropped; printable Unicode, wide and combining
  characters, box drawing, indentation, blank lines and physical row breaks are
  preserved; invalid UTF-8 becomes `U+FFFD` by stated policy. `screen` and
  `history` are distinct fields, and the alternate screen never mixes main-screen
  history into the displayed content. Only trailing ASCII padding is trimmed
  from the text half; the cells keep it for the image.
- The image is a deterministic, headless PNG rendered on the Agent from the
  styled cells: fixed 8×16 cell geometry, a bundled licensed bitmap font, a fixed
  palette, reverse/hidden/bold applied, wide glyphs stretched. It needs no
  browser, X server or GPU, and renders from that immutable grid after the tmux
  read completes; no screenshot file persists. Missing glyphs and unsupported styles are counted
  and disclosed, never fabricated. The PNG bytes travel as a native MCP image
  content block; `structuredContent` carries only the image descriptor
  (`mime_type`, `width_px`, `height_px`, `byte_length`) and never base64. A
  renderer failure or missing bytes is an explicit Tool error, not a text-only
  success.
- Bounds are checked before allocation or transport: at most 256 KiB of text
  (oldest history is dropped at a row boundary, and an oversized visible screen
  is an explicit limit error rather than a crop), at most 4 million pixels and
  2 MiB of PNG.

`nession_agent_session_input` sends an ordered, non-empty action list of
`{type:"text", text}` and `{type:"key", key}`. Text is literal UTF-8 with no
implicit Enter and no shell escaping or interpolation; embedded CR, LF, ESC and
other control bytes are refused because Enter, Escape and Tab are explicit key
actions. The v1 key allowlist is Enter, Escape, Tab, Backspace, Delete, arrows,
Home, End, PageUp/PageDown, Ctrl+C, Ctrl+L and Ctrl+D. The whole batch is
validated (shape, key names, encoded size) before the first write; at most 64
actions and 16 KiB encoded bytes. An explicit `Ctrl+D` action is programmatic
input: the interactive-client Ctrl+D policy (#4872) does not apply to it, and it
still writes `0x04` through the Session writer subject to the existing terminal
exit policy.

Input enters the existing Session writer and ControlLease generation lane as an
authenticated scoped participant, not a second input authority and not tmux
`send-keys` around attached clients. With another Controller holding the lease,
the default is a `refused` receipt; `take_control=true` uses the canonical
acquisition, advances the generation and fences the previous holder. Without
attached Web clients the Agent opens a temporary scoped attachment at the
observed geometry (no resize), writes the batch, and releases only its own
lease generation. A backend that cannot establish authority refuses.

The receipt reports `delivery` as `applied`, `partial`, `refused` or `unknown`,
with `applied_actions`/`applied_bytes` and the operation id. `applied` means the
bytes were written to the PTY through the authoritative owner — never that a
command ran or completed; there is no exit code or success inference. A failure
or timeout after a write started is `unknown`/`partial` and must be observed
before any intentional retry; nothing is retried automatically. Input text is
never logged.

The three hosting modes reach the same Agent truth: the Agent-embedded host
serves `agent.session.capture` / `agent.session.input` directly, the
Server-embedded and Server-routed standalone hosts relay the typed payloads
through `server.session.capture` / `server.session.input`, and the direct
standalone backend dials the Agent. An Agent or Server build that does not
advertise the Tool is unsupported, not a local fallback.

The four Project Tools are Server-owned. `project_list`/`project_get` read the
Project declaration store and work while every Agent is offline. The two
Project Session Tools are **creation/query views over the one Session domain**,
never a second Session registry or a Project-owned runtime.

### Removed Tools

These MCP projections were removed (`#3264`). Their **underlying Protocol
routes and Web/CLI behavior are unchanged**; only the MCP names are gone.

| Removed MCP Tool | Use instead |
|---|---|
| `nession_server_list_sessions` | `nession_agent_list_sessions` with an explicit `agent_id` |
| `nession_server_get_info` | no MCP replacement (Server diagnostics stay on the Web/CLI) |
| `nession_server_capture_session_preview` | no replacement by that name: the distinct Agent-owned `nession_agent_session_capture` contract (`#4860`) observes the active pane with instance fencing and native image content; the legacy Web preview route is unchanged |
| `nession_server_get_session_attach_info` | no MCP replacement (attach is an interactive terminal action) |
| `nession_server_create_session` | `nession_session_create` |
| `nession_server_kill_session` | `nession_agent_kill_session` |
| `nession_server_rename_agent` | no MCP replacement |
| `nession_server_delete_agent` | no MCP replacement |

No MCP Tool mints or returns a P2P credential, and no removed Tool added a
second management control plane.

### Timer Action Executors vs MCP Tools (#3809)

Timer scheduling consumes explicit versioned `TimerExecutorHandler`
contributions registered in the Agent's single `ExecutorRegistry`
(`crates/nession-agent/src/timer/executor.rs`). MCP Tools and Protocol Units
are **never** automatically registered as schedulable actions; where both
surfaces expose the same capability, both delegate to the shared business
service. See [timer.md](timer.md).

The Claude raw Transcript Tool (`nession_claude_get_transcript`) was removed by
the `#4767` owner decision. Its registration, schemas, routing and product
Skill references are gone in every hosting mode; an obsolete call is the normal
`unknown tool` error. The underlying `claude-code.transcript-records` /
`claude-code.transcript-record` Units and the Web/App raw inspector remain
unchanged. The Claude conversation surface is five Tools: status, enter,
submit, list and get.

### Resource-first extension reads (`#4767`)

An Extension-contributed Tool is per-Agent by default: its input schema must
require `agent_id`, and a routing host forwards the call to exactly that Agent.
A read Tool may instead declare `routing: resource_search` or
`routing: resource_list` and an **optional** `agent_id`:

* a named `agent_id` still targets exactly that Agent (no fallback);
* a canonical `agent_id:session_name` routes directly to the prefix Agent;
* without an `agent_id`, the hosting routing layer owns a bounded fan-out —
  at most 32 Agents (online first; offline/degraded Agents are still candidates
  so their silence is unavailable coverage, not absence), 8 concurrent calls, a
  5 s per-Agent timeout and a 15 s global deadline. A larger scope is explicitly
  refused. Every in-scope candidate appears exactly once in the typed
  `coverage.agents` rows (`searched`, `unsupported`, `unavailable`, `error`
  with a bounded reason); `complete` is true only when every candidate actually
  answered at the query boundary. `searched_agents`/`unavailable_agents` remain
  the compatible projection, where `unsupported`/`error`/unknown count as
  unavailable, never as searched. Duplicate answers across Agents are an
  explicit `ambiguous` with source-qualified candidates; owner-local ambiguity
  is preserved even if only one Agent answered.
* a search with no matches and complete coverage is an authoritative
  `state: not_found`; no matches with a coverage gap is `state: unavailable`
  carrying the coverage and a detail sentence, never a global absence. If every
  candidate is confirmed unsupported, the search remains a typed incomplete
  answer, not an absence. A route-level `not_found` from a peer means "this
  Agent does not advertise the Tool" and is classified `unsupported`, never
  consumed as resource absence. An explicitly named Agent's incompatibility is
  a Tool error, never a distributed fallback.
* a listing cursor is opaque, scope-bound to its query (`tool` + filter + page
  size), pins its Agent scope and is checked against the current capability
  revision; a caller-crafted cursor never adds unauthorized targets. A
  capability generation change, revision drift or recovery that would reorder
  an already emitted page produces an explicit restart/conflict, not a partial
  continuation claiming a globally ordered snapshot. Items keep
  `(agent_id, resource_id)` identity (the same resource id may exist on
  different Agents), sort newest `updated_at` first with deterministic
  Agent/resource tie-breaks, and a stable fully covered merge neither
  duplicates nor loses rows. A failed page is retried within a finite bound; a
  permanently unsupported source becomes a terminal coverage gap without a
  continuation cursor. A partial listing is best effort, not a complete cluster
  inventory; a fully searched empty listing is `ready` with empty `items`.
* the owning Agent still validates every argument and enforces its own
  authorized-root/containment boundary. The routing layer never parses a
  semantic reply body beyond the provider-neutral `state`/`coverage` fields.
* a resource-search owner must express **resource absence** as a successful
  `state: not_found`, not as an MCP `not_found` error: at the routing boundary
  that error means "this Agent does not advertise the Tool". A listing page
  that sets `has_more` must carry `next_cursor`; a page that cannot be
  continued is reported as unavailable rather than silently treated as the
  end.
* the current routing envelope recognizes the Nession `session_id`
  (`agent_id:session_name`) locator and labels ambiguity candidates from
  `conversation_id`/`session_id`. A future provider whose resource Tool uses
  different selector argument names needs an explicit descriptor declaration
  before opting into these modes; it must not silently inherit Claude's field
  names.
* the catalog refuses a resource-routed descriptor whose closed output schema
  cannot carry the envelope fields it will receive (`state`, plus
  `candidates`/`coverage` for search or the list fields for listing), so the
  routing host cannot emit `structuredContent` outside the advertised contract.

The Agent-embedded endpoint executes its own Agent through the owning handler
and reaches other Agents only through its configured Server; a standalone Agent
reports cluster discovery as unavailable rather than treating itself as the
cluster. A registered Agent is an authenticated control-plane peer
(`is_authenticated`, not only a browser-style `server.auth`) for the
`server.mcp.tool.call` query route; the route's target and manifest checks still
decide every call. That Agent endpoint must therefore be exposed only to callers
trusted with the Agent's configured Server routing: the caller authenticates with
the Agent token, and the Agent supplies the Server credential for the bounded
read. A standalone Agent without a Server has no cross-Agent route and says so.

## Tool contract: mandatory input and output schemas

Every Nession-owned Tool declares **both** a typed `inputSchema` and a typed
`outputSchema` (`#3735`). The external MCP specification makes `outputSchema`
optional for interoperability; Nession's own Tool contract does not. A Tool
cannot register, be advertised by `tools/list`, be exported to Pages or be
considered implemented without one.

Both schemas are derived with `schemars` from the same Rust types the Tool and
its semantic backend use:

| Tool owner | Successful reply type | Schema source |
|---|---|---|
| Server discovery | `WebAgentsListResponse` | Protocol contract |
| Server Project discovery | `ProjectListOutput` + `ProjectSummary` (with `revision`) | Tool module |
| Server Project detail | `Project` (with `revision`) | Protocol contract |
| Server Project create | `ProjectCreateOutput` | Tool module (#5820, connector-safe normalized schema) |
| Server Project update | `ProjectUpdateOutput` | Tool module (#5820, connector-safe normalized schema) |
| Server Project Location upsert | `ProjectLocationUpsertOutput` | Tool module (#5820, connector-safe normalized schema) |
| Server Project Location observe | `ProjectLocationObservation` | Protocol contract (#5820, connector-safe normalized schema) |
| Server Project Session list | `ProjectSessionListOutput` + `ProjectSessionSummary` | Tool module |
| Server Project Session create | `ProjectSessionCreatedOutput` | Tool module |
| Server ENV | `ClientEnvListResponsePayload` / `ClientEnvGetResponsePayload` / `ClientEnvWriteResponsePayload` / `ClientEnvDeleteResponsePayload` | Protocol contract |
| Server Session ENV binding | `ClientSessionEnvBindingResponsePayload` | Protocol contract |
| Server image library list/inspect | `ImageCatalogOutput` + `ImageCatalogEntry` + `ImageCatalogLayer` | Tool module (backed by `server.image.library.list` / `server.image.library.get`, #5791) |
| Server OCI image pull | `ImagePullOutput` + `PullOperationSummary` | Tool module (includes `local_repository`, `local_tag`, `layer_digest`, `manifest_digest`, #5791) |
| Server Work & bindings | `WorkListOutput` / `WorkGetOutput` / `WorkCreateOutput` / `WorkUpdateOutput` / `WorkBindingListOutput` / `WorkBindingCreateOutput` / `WorkBindingUpdateOutput` / `WorkBindingDeleteOutput` | Tool modules + Protocol contract (`server.work.*`, #5879; `server.work.delete` intentionally excluded) |
| Server Worker lifecycle & run | `WorkerListOutput` / `WorkerGetOutput` / `WorkerCreateOutput` / `WorkerUpdateOutput` / `WorkerRunOutput` + `WorkerView` | Tool module (`#5884`, closed `#5819` schema, zero ENV secrets) |
| Server Timer lifecycle & observability | `TimerListOutput` / `TimerGetOutput` / `TimerCreateOutput` / `TimerUpdateOutput` / `TimerPauseOutput` / `TimerResumeOutput` / `TimerTriggerOutput` / `TimerAssignmentsOutput` / `TimerRunsOutput` / `TimerRunTimelineOutput` / `TimerRunLogOutput` / `TimerKeepSessionOutput` / `TimerCancelRunOutput` | Tool module (`#5884`, closed `TimerExecutionView` without raw `config` JSON or ENV secrets) |
| Server Memory policy, tiered retrieval & curation | `MemoryStatusOutput` / `MemorySearchOutput` / `MemoryRetrieveOutput` / `MemoryCurateOutput` / `MemoryRetractOutput` | Tool modules + Protocol contract (`server.memory.*`, `#5894`; `server.memory.config.{get,update}` operator-only) |
| Agent Session kill | `SessionKillResponse` | Protocol contract |
| Agent Session list | `SessionListOutput` + `SessionSummary` | Tool module |
| Agent Session create | `SessionCreatedOutput` | Tool module |
| Agent Session metadata get/update | `SessionMetadataOutput` + `SessionMetadata` | Tool module + Protocol contract |
| Agent Session capture | `CaptureOutput` + `SessionCaptureResponse` | Tool module + Protocol contract |
| Agent Session input | `InputOutput` + `SessionInputResponse` | Tool module + Protocol contract |

The Agent Session list/create replies have one MCP projection because the three
hosting modes reach the same Agent truth through different Protocol wires (the
Agent's `agent.session.list` reply, the Server broker's copy of it, and the
Server's `server.session.list` projection). The Tool advertises only fields
every route can state truthfully; route-specific fields stay in that route's
own Protocol contract.

`ToolHandler::output_schema` is required, and `ToolRegistry::build` rejects an
empty map or a generic object placeholder (`{ "type": "object" }`, an empty
`properties`, or a field with no type/structure). Host adapters return the typed
reply — they deserialize a Server/Agent wire reply into it or construct it from
their own services — so an untyped owner reply cannot become a successful Tool
result.

A successful `tools/call` result carries the reply both as text content and as
MCP `structuredContent` conforming to the declared `outputSchema`. For the
established value-reply Tools, text and structured content are the same JSON
value. A Tool whose success includes bytes a JSON document cannot carry — the
native PNG of `nession_agent_session_capture` — returns the typed
[`ToolReply`](../../crates/nession-mcp/src/tool.rs): the structured reply stays
the `outputSchema` value, and `ToolContent::Text`/`ToolContent::Image` blocks
are appended as additional `content` entries. Image bytes never appear in
`structuredContent`, and a Tool that does not need extra blocks uses
`ToolReply::from_value`, so existing replies are unchanged. A business refusal
or tool error is `isError: true` and carries **no** `structuredContent`: the
output schema describes success only, and an error never masquerades as a
conforming success result. The source-pinned exporter, semantic digest,
publication validation and Documents reader all require and hash both schemas;
a missing or malformed output contract fails publication.

## Project-context Session access (#3910)

Upgrade each AI-facing MCP host before refreshing client discovery. Updated hosts advertise
`nession_session_create`. Clients with cached
`nession_agent_create_session` or `nession_server_project_session_create`
must refresh tool discovery. Those retired names cannot initiate a create.

For Project work, resolve an authorized Nession Project with Project List/Get.
Pass `scope: {"kind":"project","project_id":"…"}`, the target, Agent and name,
and a caller-generated UUID in `attempt_id`. After a successful create,
check the returned Session and instance against Project Session List before
entering or submitting work to a native Coding Agent. After an uncertain
outcome reconcile the exact identities and retry with the original attempt
and unchanged intent. External ChatGPT Project metadata carries no Nession
authority.

For independent work, supply `scope: {"kind":"standalone","reason":"…"}`.
A directory candidate is a prompt to verify attribution. Resolve ambiguity
before retrying. Standalone scope cannot repair a partial Project create.

The embedded Server MCP create uses the same per-Session mutation lane as
Server protocol clients. On acknowledgment from a current Agent, the Server
pins the membership to the reported instance and uses the list projection to
confirm the persisted association before replying with Project create
success. An Agent acknowledgment can therefore yield a partial outcome with
Session identifiers and an association error.

The Server reserves the caller's attempt UUID in its database before sending
an Agent create. The reservation binds the intent to a Server-generated Agent
command ID. A matching retry can replay the confirmed outcome after checking
the current incarnation and Project membership. A late authenticated Agent
receipt can be reconciled with inventory for that incarnation. An attempt with
no receipt remains unresolved. Reusing its UUID with changed intent returns a
conflict. Environment snapshots are excluded from the attempt table.

For creation audits, correlate Server admission and outcome records by
correlation ID. The Agent request record includes the scope, Project source,
selected Project, create request ID and explicit standalone reason. Keep
standalone reasons descriptive and free of credentials. For an inventory of
unassociated Sessions, list Sessions on each authorized Agent through the
Server and select entries with null Project membership. Record stale Agents
separately and preserve the Session ID, instance ID and observation time.

For an existing unassociated Session, compare the Server and Agent inventory
using both Session and instance IDs. Confirm the intended Project using
independent work evidence. The Server's
`server.session.project.set` operation can associate that exact incarnation in
place using `expected_instance_id` and `expected_revision`. It updates
membership metadata and leaves the Session process, working directory,
environment and conversation history in place. A directory match alone does
not establish attribution, and rebinding does not apply Project defaults to a
running Session.

There is no `session_type`, `is_project_session`, creation-source flag or
Project-owned tmux/SessionManager. The only Session state Project adds is an
optional, durable `project_id` on the Server-owned association, keyed to the
Session **incarnation** so a reused `agent_id:session_name` never inherits a
previous Project.

`nession_session_create` accepts a discriminated `target`:

- `target.kind=existing` names a `working_dir` that must be an Existing
  Location `{agent_id, path}` the Project declares. The Server rejects an
  undeclared or mismatched location and an offline/missing Project or Agent;
  the caller cannot attach an arbitrary directory by asserting a Project id.
- `target.kind=managed` reuses the canonical `ClientManagedCreate` contract
  (`base_digest`, optional toolchains) and the Server-resolved Project image.
  Image authorization, cache preparation and Sandbox capability validation
  remain with their existing owners (#3062, #3794). Unsupported Agents refuse
  the create; there is no Native fallback.

Create-time ENV intent routes through the existing `EnvSelectionMode` and
Server Session ENV Binding. Absent `environment` and `environment.mode=inherit`
resolve the Project's ordered Server ENV references at **create time**;
`environment.mode=replace` requires an explicit `env_files` list, including
`[]` to bind no environment. The resolved set becomes the Session's own
binding; a later Project edit never rebinds an existing Session.

An optional top-level `metadata: { title?, description?, tags? }` supplies the
Session's initial work context. It is the same input-only
`SessionInitialMetadata` contract, normalization and bounds as
`nession_session_create` (#4081/#4761); unknown/owner-written fields are
refused before the Server or Agent is asked to create anything. The Tool
forwards the normalized object as `initial_metadata` on the canonical
`server.session.create` payload, so Existing, Managed, Project ENV and Project
binding all describe one create. The Agent commits it as the new incarnation's
revision 1 before reporting success.

An optional top-level `parent: { session_id, instance_id }` declares the
Session's creation-time parent association (#4729). It is the same typed
`SessionRef` in either scope and therefore the same field on the
canonical create routes. It is **declared context, not authenticated
provenance or authority**: it grants no permission, the owning Agent is its
only writer, and no caller can discover or mutate it after creation. The pair
is exact — a name alone is not an identity. The Server refuses a known
incarnation mismatch against its registry and never substitutes a same-name
replacement. A scoped request with an unobserved parent is refused. Older unscoped
protocol callers may carry an opaque parent reference. When the Server
can confirm a parent Project, a different requested Project returns
`PROJECT_CONTEXT_CONFLICT` before sending the create command. See
[Session parent context](session-parent.md) for inheritance. The Agent
commits it with the child incarnation before reporting success. A requested
parent missing from the success reply is an explicit partial outcome, exactly
like unconfirmed initial metadata, never a silent drop. See
[session-parent.md](session-parent.md).

The success reply is not a request echo: it carries `session_id`, `name`, the
**confirmed** `project_id`, the committed `metadata`, the confirmed `parent`
when one was requested, and the authoritative `instance_id`, plus warnings. If the Agent created the Session but the Server
could not persist the association or the committed metadata is absent,
malformed or belongs to a different record, the Tool returns a recoverable
partial/ambiguous error naming the created Session and requiring readback
before retry; it never reports an unconfirmed association or an unconfirmed
initial context as successful, never synthesizes metadata from the request,
and never performs a destructive rollback or duplicate create. An omitted
`metadata` preserves the previous Project create exactly.

`nession_server_project_session_list` is a filtered Server query view over the
same `server.session.list` registry. It returns Sessions whose **current
authoritative** `project_id` matches, including Sessions Web-rebound into the
Project (`server.session.project.set`) and excluding Sessions rebound away.
Membership changes never send an Agent command and never replace the Session
incarnation. `force=true` refreshes live Agent state and reports
`stale_agents`; an incomplete view is never presented as a complete one.

Both existing list Tools project the Session's optional `parent` and its
`instance_id`. A declared parent is reported only from the owning Agent's
durable record; an absent field is not affirmative knowledge of "no parent"
from a legacy peer. The Server cache preserves a known association for the
same incarnation and carries nothing into a replacement.

`nession_agent_list_sessions` adds `session_id` and the Project association to
its stabilized Agent Session projection. The three states are distinct:

| Output | Meaning |
|---|---|
| `project_id: "project-…"` | the Server confirms the current association |
| `project_id: null` | the Server confirms the Session is unassociated |
| field omitted | Project metadata is unresolved (no reachable Server or the Server did not list the Session); never a guess |

A direct-Agent route has no Project metadata, so the Tool enriches it from the
configured Server where the Session id matches; an unavailable Server leaves
the field omitted rather than turning Agent truth into a failure. No Project
name or detail is copied into Session results: a caller uses
`nession_server_project_get` when it needs the declaration.

MCP never exposes Project association set/unset/move/convert operations. The
Web's `server.session.project.set` remains their only owner; the MCP list
projections simply observe its current result.

### Non-Destructive Project and Unified Location Maintenance (#5820)

Four baseline Server-owned Tools expose non-destructive Project and unified
Location lifecycle maintenance over the existing `server_routes!` handlers:

- **`nession_server_project_create`** (`server.project.create`): creates a
  Project with Server-minted `project-<uuid>` and `revision: 1`, requiring a
  caller UUID `request_id` backed by the bounded `project_idempotency_keys`
  ledger (4096 rows, keyed by `(scope, operation, request_id)` + SHA-256 hash
  of normalized fields). Matching replays return `replayed: true` without
  creating duplicates; differing payloads fail closed with `conflict` /
  `idempotency_payload_mismatch`.
- **`nession_server_project_update`** (`server.project.update` patch mode):
  guarded partial metadata patch requiring `project_id` + `expected_revision`.
  Deliberately excludes `locations[]` so metadata edits never wipe Locations;
  omitted fields preserve, explicit `null` clears nullable fields, empty
  patches fail with `empty_patch`, and stale revisions fail with `conflict` /
  `project_revision_mismatch` + `current_revision`.
- **`nession_server_project_location_upsert`** (`server.project.location.create`
  / `.update`): creates (when `location_id` is omitted, requiring UUID
  `request_id`) or updates (when `location_id` is provided) one unified
  `existing` or `managed` Location under `expected_revision` CAS. On create,
  idempotency replay is checked before revision CAS so retries succeed cleanly
  even after `projects.revision` already incremented. Setting `is_default: true`
  atomically clears `is_default` on sibling Locations inside the same
  `BEGIN IMMEDIATE` transaction. Duplicate `(agent_id, path)` or
  `(agent_id, workspace_id)` fails with `conflict` / `duplicate_location`.
  Managed Locations strictly reject `path`, `host_path`, or `cache_path` with
  `invalid_argument` / `host_path_forbidden` and never expose physical host
  cache paths.
- **`nession_server_project_location_observe`**
  (`server.project.location.observe`): read-only live Agent observation
  returning `availability`, Git topology/worktrees with `bound_session_ids[]`,
  or Managed telemetry (zero host path leakage), degrading cleanly to
  `availability: "agent_offline"` when the owning Agent is offline.

Project and Location mutations increment the monotonic `projects.revision`
column (migration `m026_project_revision_and_idempotency`) atomically inside
`BEGIN IMMEDIATE` transactions. Referenced ENV profile names (`*.env`), Agents,
and EROFS image digests remain strictly link-only: missing/offline references
emit non-fatal `warnings[]` without reading ENV secrets or mutating external
stores. All four Tools emit `#5819` connector-safe schemas (zero unresolved
`$defs`/`$ref`, zero `const`, zero `oneOf`/nested `anyOf`, uniform nullable
encoding, `additionalProperties: false` on every object, full parameter docs
and valid examples) via `crates/nession-mcp/src/tools/project_schema.rs`.

**Strict non-destructive boundary:** Project deletion (`server.project.delete`)
and Location deletion/removal (`server.project.location.delete`) are
intentionally **not** exposed over MCP and remain Web/CLI-only.

### Worker and Timer Maintenance & Observability (`#5884`)

Eighteen baseline Server-owned Tools expose reusable Worker templates (5) and
Timer scheduling/observability (13) over the existing `server.worker.*` and
`server.timer.*` Protocol Units with zero duplicated business logic:

- **Workers (5):** `nession_server_worker_{list,get,create,update,run}`.
  `create` and `update` reject `model` and `account_ref` fail-closed (`#170`
  ENV ownership) and never echo ENV secret contents. `update` requires
  `expected_revision` CAS and propagates `conflict` / `revision_conflict` with
  `current_revision`. `run` supports `project` and `direct` targets plus
  optional pure `work_ref` (`native` / `github_issue`).
- **Timers (13):**
  `nession_server_timer_{list,get,create,update,pause,resume,trigger,assignments,runs,run_timeline,run_log,keep_session,cancel_run}`.
  `create` and `update` accept closed `worker_execution` and
  `session_submit_execution` bindings (rejecting `model` / `account_ref`
  fail-closed), and output projections (`TimerExecutionView`) never expose raw
  `config` JSON or ENV secrets. `update`, `pause`, and `resume` require
  `expected_revision` CAS. `run_timeline` and `run_log` degrade cleanly to
  `available: false` with `unavailable_reason` (and diagnostic `detail`, never
  a top-level error field) when the executing Agent is offline or pruned local
  data.
- **Strict Phase-1 non-destructive boundary:** `server.worker.delete` and
  `server.timer.delete` are intentionally **not** exposed over MCP and remain
  Web UI only; stop Timers safely with `nession_server_timer_pause`.
- **Single contract source:** all 18 Tools are baseline tools tracked in
  `crates/nession-mcp/catalog/mcp-tool-lifecycle.v1.json`, audited in
  `crates/nession-mcp/src/annotations.rs`, enriched in
  `crates/nession-mcp/src/contract_metadata.rs`, and exported into
  `crates/nession-mcp/catalog/mcp-canonical-catalog.v1.json` (while
  `mcp-owner-contracts.v1.json` remains Extension-only).

### Memory System Access (`#5894`)

Five baseline Server-owned Tools expose Nession Memory Runtime P2b over
`server.memory.*`, delegating node operations through typed
`AgentProtocolClient` / `AgentCommandSpec` (`#5885`) and `agent.memory.*` RPC
(`#5893`):

- **Read-only (`readOnlyHint: true, destructiveHint: false, openWorldHint: false`):**
  `nession_memory_status`, `nession_memory_search`, and `nession_memory_retrieve`.
  Default retrieval stays bounded to `active` curated records plus `<= 7d` hot
  slices (`<= 256 KiB` Server relay cap, `cold_segments_fetched: 0`); cold
  `> 7d` archive reads require an explicit `cold_fetch` trigger
  (`explicit_request` or `provenance_drill_down`).
- **Non-destructive curation (`readOnlyHint: false, destructiveHint: false, openWorldHint: false`):**
  `nession_memory_curate` (`action: "stage" | "promote" | "resolve"`). Enforces
  fail-closed `RedactionGate` scanning, strict `< 350 KiB` Markdown body cap,
  mandatory P0 `provenance[]` on `main`, and refuses silent overwrite of
  competing `(claim_key, scope, project_id)` claims (transitioning them to
  `contested` with a `staging/conflicts/` proposal until explicit `resolve`).
- **Destructive retraction (`readOnlyHint: false, destructiveHint: true, openWorldHint: false`):**
  `nession_memory_retract` writes a logical tombstone on `main` and `archive`
  (scrubbing `body_md` by default) and immediately removes the record from the
  Agent's local SQLite FTS5 index while preserving audit metadata.
- **Operator boundary:** Per-Project opt-in policies default to
  `enabled = false`. `server.memory.config.get` and
  `server.memory.config.update` are intentionally omitted from MCP (tracked in
  `crates/nession-mcp/catalog/domain-mcp-exposure.v1.json`) and reject
  `BestNathan/nession`, the public `knowledge` branch, and embedded URL
  credentials fail-closed. Server never stores raw provider credentials or
  relays bulk P0 transcript payloads.

## Session Metadata access (#4007)

Session Metadata is Agent-owned work context (`#2789`). MCP adds an access
surface, not a second store: the Agent remains the only writer and the Server
only authorizes and routes, as it already does for the Web.

| Tool | Owner operation | Contract |
|---|---|---|
| `nession_agent_get_session_metadata` | the Agent's metadata read | canonical `session_id`, authoritative `instance_id`, full metadata |
| `nession_agent_update_session_metadata` | the Agent's partial update | required `expected_instance_id` + `expected_revision`, typed `patch` |

Both Tools require an explicit non-empty `agent_id` and `name`; neither infers
the target. A missing/offline Agent or missing Session is an error
(`not_found`/`unavailable`), never an apparently empty record. A legacy Session
the Agent actually read answers revision 0 with empty fields.

The update is a **patch resolved at the Agent**, under the same per-instance
writer lock and revision compare-and-swap as the Web's full replacement. Per
field: omitted preserves, explicit `null` clears title/description, a value
replaces it, `tags: []` clears tags, and an empty patch is refused. The Agent
applies the patch to the current record and commits the next revision in one
guarded operation, so two writers with the same revision cannot both commit and
a concurrent write is a `conflict`, never a field-dropping read-merge-write.
The caller supplies the durable `instance_id` it read: a same-name replacement
is a `conflict` even when its fresh revision is also 0. `nession-client` and
the Server route the same typed contracts; there is no MCP-local metadata
snapshot.

`nession_agent_list_sessions` carries a bounded summary: `revision`, `title`
and `tags`, never `description`. The summary is `{state: available, summary}`
or `{state: unavailable}`; a failed metadata lookup is never rendered as an
empty task, and an omitted summary from a legacy Agent is treated as
unavailable. The Agent joins the summary from its own store by the list's
already-reported instance identity; the Server projects it into
`server.session.list` and the MCP list observes live Agent state without
reconciliation. Listing never creates or writes metadata.

### Creation-time initial metadata (#4081, #4761)

`nession_session_create` accepts optional top-level `metadata: { title?,
description?, tags? }` in both scopes.
It is **initial input**, not the persisted read model: `revision`, timestamps
and the tmux instance identity are owner-written and rejected as unknown
fields. The same `validate_session_metadata` normalization and bounds as
Get/Update apply, and are checked before the Session backend is called and
again by the Agent at its own boundary. The MCP Tool and the Server forward the
**normalized** object; no adapter forwards caller whitespace or emulates a
create/get/update sequence.

Every hosting route — Agent-embedded, Server-embedded, Server-routed standalone
and direct-Agent standalone — carries the object as `initial_metadata` on the
canonical create payload. The Agent commits it as the new incarnation's
revision 1 inside the create's post-create phase: after the tmux Session and
its instance fence exist, and before the create reports success or publishes
the Session. A metadata failure is a create failure — the same identity-verified
compensation removes the Session and the binding state the attempt wrote, and
the name is immediately retryable. A duplicate-name refusal never touches the
live Session's record.

The success reply carries the committed `metadata` and the authoritative
`instance_id`, and both Get and the list summary observe them immediately; there
is no `create → get → update` round trip and no separate metadata store. An
omitted `metadata` preserves the pre-#4081 create and a confirmed revision-0
record. A success from a peer that cannot report the requested context is an
explicit partial failure with readback guidance, never a successful create
with the field silently dropped.

## Flat Tool structure

```text
crates/nession-mcp/src/
├── lib.rs
├── service.rs             # protocol/transport adapter, auth, deadlines
├── catalog.rs             # McpCatalog: immutable generations, explicit swap
├── provider.rs            # McpToolProvider: Extension-contributed Tools
├── registry.rs            # ToolRegistry: register/list/lookup/call
├── tool.rs                # ToolHandler / ToolContext contracts
├── backend.rs             # semantic backend seams
├── error.rs
├── protocol.rs            # claimed versions and endpoint defaults
├── http.rs                # standalone HTTP host request classification
└── tools/
    ├── mod.rs             # module declarations + baseline registration ONLY
    ├── nession_server_list_agents.rs
    ├── project_schema.rs      # #5819 connector-safe schema normalizer & validators for #5820 tools
    ├── nession_server_project_list.rs
    ├── nession_server_project_get.rs
    ├── nession_server_project_create.rs
    ├── nession_server_project_update.rs
    ├── nession_server_project_location_upsert.rs
    ├── nession_server_project_location_observe.rs
    ├── nession_server_project_session_list.rs
    ├── nession_session_create.rs
    ├── worker_timer_schema.rs   # #5819 closed schema helpers & #170 ENV guards for #5884 tools
    ├── nession_server_worker_list.rs
    ├── nession_server_worker_get.rs
    ├── nession_server_worker_create.rs
    ├── nession_server_worker_update.rs
    ├── nession_server_worker_run.rs
    ├── nession_server_timer_list.rs
    ├── nession_server_timer_get.rs
    ├── nession_server_timer_create.rs
    ├── nession_server_timer_update.rs
    ├── nession_server_timer_pause.rs
    ├── nession_server_timer_resume.rs
    ├── nession_server_timer_trigger.rs
    ├── nession_server_timer_assignments.rs
    ├── nession_server_timer_runs.rs
    ├── nession_server_timer_run_timeline.rs
    ├── nession_server_timer_run_log.rs
    ├── nession_server_timer_keep_session.rs
    ├── nession_server_timer_cancel_run.rs
    ├── nession_agent_list_sessions.rs
    ├── nession_agent_kill_session.rs
    ├── nession_agent_get_session_metadata.rs
    ├── nession_agent_update_session_metadata.rs
    ├── nession_agent_session_capture.rs
    ├── nession_agent_session_input.rs
    ├── env_target.rs           # shared source/agent target and Session identity validation
    ├── nession_server_env_list.rs
    ├── nession_server_env_get.rs
    ├── nession_server_env_write.rs
    ├── nession_server_env_delete.rs
    ├── nession_server_session_env_binding_get.rs
    ├── nession_server_session_env_binding_set.rs
    ├── nession_server_session_env_binding_reapply.rs
    ├── work_schema.rs          # #5819 connector-safe schema normalizer & error mapper for #5879 Work tools
    ├── nession_server_work_list.rs
    ├── nession_server_work_get.rs
    ├── nession_server_work_create.rs
    ├── nession_server_work_update.rs
    ├── nession_server_work_binding_list.rs
    ├── nession_server_work_binding_create.rs
    ├── nession_server_work_binding_update.rs
    └── nession_server_work_binding_delete.rs
```

Every Tool is **one file named exactly like the MCP Tool**, flat under
`tools/` in its owning crate (no `tools/server` or `tools/agent` directories).
The module owns its name, description, typed argument contract, typed success
output contract, emitted JSON Schemas and focused tests; each schema is
generated from the same `serde` type the Tool parses or returns, so
`additionalProperties: false` and runtime validation cannot drift.
`tools/mod.rs` only declares modules and registers the baseline handlers with
one `ToolRegistry`; there is no central `match name` dispatch and no automatic
or macro registration. A contributed Tool follows the same one-file contract
in its Extension's crate.

The baseline `ToolRegistry` is built **once at service startup**. The advertised
catalog is one immutable generation: those baseline Tools plus, on a host that
composes Extension contributions, the Tools each explicitly listed
`McpToolProvider` (see `crates/nession-mcp/src/provider.rs`) returns. A
generation is built and validated in full before it becomes visible — a
provider that cannot enumerate its Tools, a name claimed by multiple semantic
owners, or a missing/placeholder output contract rejects the update and leaves
the previous generation in place. Only an explicit host reconfiguration
(Extension install/enable/disable/reconfigure, an incompatible schema change or
a capability-manifest update) atomically swaps generations and advances the
monotonic revision; `tools/list` and `tools/call` only read the current
generation and never re-enumerate a provider. An unknown Tool call is a
tool-level argument error, not a transport failure. A host may omit an
unconfigured optional backend's Tools only by an explicit, tested policy; a
temporarily offline target keeps the Tool listed and answers with a truthful
unavailable error, never a changed identity or schema.

### Extension-contributed Tools (`#3778`, per-Tool compatibility `#4825`)

The Extension owns a contributed Tool's semantics and its typed contract; the
owning Agent composes the `McpToolProvider` explicitly and executes the Tool;
the Server remains the authority for Agent discovery, authorization and
routing; `nession-mcp` owns MCP protocol, catalog validation, authentication,
concurrency, deadlines and result shape. There is **no** separate MCP server per
Extension and no second Session management plane. `nession-mcp` never depends
on `nession-agent`, `nession-server`, `nession-common` or a concrete provider,
and a provider is never reached by side-effect registration. Live runtime state
— a Session appearing, an Extension switching between idle and busy, a
transient disconnect — is not a catalog mutation.

#### The source-pinned canonical owner catalog (`#4825`, `#5819`)

A public Tool name has **one approved typed contract**, selected by a generated,
release-bound owner inventory — never by connection order, node count,
lexicographic order or an Agent's software version. Two checked-in artifacts
are exported from the same typed owner definitions:

1. **`crates/nession-mcp/catalog/mcp-owner-contracts.v1.json`** (39 extension
   tools across `claude-code`, `nession-chrome`, and `nession-coding-agent`),
   generated with:
   `cargo run -p nession-protocol-codegen --bin nession-mcp-inventory -- --write crates/nession-mcp/catalog/mcp-owner-contracts.v1.json`
2. **`crates/nession-mcp/catalog/mcp-canonical-catalog.v1.json`** (all 64 live
   baseline + extension tools plus 11 retired tombstones, normalized schemas,
   lifecycle metadata, annotations, prerequisites, and valid call examples),
   generated with:
   `cargo run -p nession-mcp --bin nession-mcp-schema -- --write crates/nession-mcp/catalog/mcp-canonical-catalog.v1.json`

`CanonicalOwnerCatalog::builtin()` embeds the owner inventory with
`include_str!`. It is **data, not a crate dependency**: `nession-server` and
`nession-mcp` stay extension-agnostic and never name concrete provider crates.
A new extension contract is published only by regenerating and reviewing both
artifacts with `--check`; a newer Agent cannot silently change a public
contract on its own.

The inventory also owns retirement. `retired_tools` names are never published
or routed, even when an old Agent still announces them. Retired extension
identities include `nession_claude_get_transcript` (`#4767`) and
`nession_chrome_auth_request` (`#5767`).

#### Connector-safe schema normalization (`#5819`)

Every advertised `inputSchema` and `outputSchema` passes through
`crates/nession-mcp/src/schema_normalize.rs` and
`crates/nession-mcp/src/contract_metadata.rs`:

- **Full `$ref`/`$defs` expansion**: zero `$defs`, `definitions`, or `$ref`
  remain in published schemas (fails closed on cycles or unresolved refs).
- **Strict connector compatibility**: eliminates `const`, `oneOf`, array
  `type`, double-nested `anyOf`, and non-standard Rust numeric `format`
  strings (`uint64`, `double`, `int32`, etc.). Nullable schemas normalize
  uniformly to `anyOf: [<T>, {"type": "null"}]`.
- **Closed input objects**: every root and nested input object schema emits
  explicit `properties`, `required`, and `additionalProperties: false`,
  matching runtime `#[serde(deny_unknown_fields)]` validation.
- **Documentation & examples**: every input and output property carries a
  non-empty `description`; every live tool declares `prerequisites` and
  schema-validated `examples`.

Compatibility is decided **per Tool, per target**: the semantic owner
(`provider`), public name and routing must agree, and the input and output
schemas must be equal after normalization (`normalize_for_compatibility` /
`input_schemas_compatible`). JSON object key order is immaterial;
annotation-only keywords (`description`, `title`, `$schema`, `$comment`,
`examples`) are ignored, and additive server-side input string tightening
(`minLength: 1`, `pattern`, `format`) remains compatible for release-pinned
targets (such as `v1.1.0`) without weakening structural, `default`, `enum`,
field, or output checks. The derived `sha256:` contract fingerprint is the
contract identity a caller may name on a call.

#### Per-Agent capability facts and dispatch

An Agent advertises its contributions in `server.agent.register` as a typed
`McpToolManifest` (`mcp_tool_manifest`): the exact name, owning provider,
description, input schema and output schema of each contributed Tool. The
manifest is derived from the same catalog the Agent's embedded endpoint serves,
so it cannot advertise a Tool the Agent cannot execute. The Server validates
the envelope — supported manifest version, bounded sizes, valid names,
descriptor structure, typed output schema, routable `agent_id` — and keeps one
capability fact per authenticated `agent_id` and connection generation.

Evaluation is per Tool, not per manifest: `compatible` (the exact canonical
contract), `incompatible` (same name, different semantic contract),
`not_advertised` (the target did not claim a canonical name), `retired` (the
owner retired the name), `unapproved` (a foreign owner claims the name) and
`invalid` (a malformed or isolated entry). A well-formed incompatible
contribution is **retained as target evidence**, not treated as a catalog
failure; only `compatible` rows can execute. A malformed entry is isolated and
never published or routed. An unreadable manifest envelope makes the target
unvalidated (`manifest_unvalidated`) instead of keeping a stale route, and a
valid newer registration replaces the earlier fact; a superseded connection's
manifest never authorizes a call. A manifest this Server cannot validate does
not fail Agent registration: the Agent still registers and serves its Sessions,
while its contributed Tools stay unroutable.

The public catalog advertises the **canonical descriptors**, and includes a
name once at least one current registration advertises it (compatible or
incompatible) — so a caller can discover the capability and receive an explicit
`unsupported` answer instead of a silently missing Tool. A reconnect that
advertises the same facts is not a catalog event; only an actual public
definition change advances the generation and may emit
`notifications/tools/list_changed`. An offline target keeps its Tools listed and
answers `unavailable`; an incompatible target answers `unsupported`; there is
never a cross-Agent fallback.

Every contributed call names a non-empty `agent_id` in its own arguments.
Server-embedded and Server-routed standalone hosts broker it to exactly that
Agent through the canonical Agent route; direct-Agent standalone mode uses the
P2P unit; an Agent-embedded host executes only Tools its own catalog
advertises. Dispatch resolves the target's **current** fact, validates the
caller's arguments against the canonical input schema, refuses a non-compatible
target **before contacting it**, pins the send to the registration generation
that was checked, and verifies a successful reply against the canonical output
schema. A target refusal is a Tool error with `kind: unsupported` and a stable
`reason` (`tool_contract_incompatible`, `tool_not_advertised`,
`manifest_unvalidated`, `tool_retired`, `tool_not_approved`); a
generation change between check and send is `unavailable` with
`capability_generation_changed`. Offline/timeout, invalid arguments,
authorization failure, unknown Agent and an owner's successful
`state: not_found` remain distinct. A mutation is never replayed on reconnect or
timeout, and a rejected call is never rerouted to another Agent.

`server.mcp.tools.list` exposes the validated merged manifest plus the per-Agent
capability rows and a capability revision (a standalone host adopts the manifest
at startup); `server.mcp.tool.call` and `agent.mcp.tool.call` carry one
explicitly targeted call. The capability rows are also the read-only
diagnostics surface for compatibility: they name the target, its reported
software version, each Tool's state/reason and its own contract fingerprint.
There is no extra public Tool for diagnostics.

Each catalog generation has a monotonic revision, exposed as
`_meta["nession/catalogRevision"]` on `tools/list`. Only an explicit manifest
install/removal or host reconfiguration advances it; a reconnection that
advertises an unchanged manifest does not rebuild the catalog, and no Session,
Extension-runtime or connection-state change triggers one. A connected legacy
session receives `notifications/tools/list_changed` after an explicit change. A
stateless `2026-07-28` request has no notification channel and observes the new
revision and definitions on its next `tools/list`, bounded by the advertised
TTL. The source-pinned static export (Pages/Documents) is built from the
baseline registry, never from a runtime manifest: a dynamic Agent capability
can change what an endpoint advertises, never the Rust-owned contract source
that publication verifies.

#### Operational diagnostics

Compatibility and coverage outcomes are emitted as structured, bounded tracing
events: one summary and per-Tool lines at registration (Tool name, typed state,
stable reason, target contract fingerprint, reported software version), and one
event per distributed search/list (`tool`, `operation`, `complete` and one count
per coverage state). Agent identifiers, conversation identifiers and free-form
detail stay ordinary log fields and are **never** metric label values; the
bounded state/reason vocabulary is what an operational metric may group on.
This keeps the transport-scoped `ws_*` metric catalog untouched while giving
upgrade and coverage diagnosis a stable, low-cardinality source.

#### Mixed-version upgrades

An ordinary upgrade is per Agent: unchanged Tools keep working while changed
Tools are refused only on the not-yet-upgraded target. Restarting the Server is
not required — reconnection re-evaluates the fact, so registration order,
restart, upgrade and downgrade converge to the same per-Tool result. A caller
that needs a changed Tool must target an Agent whose registration serves the
canonical contract; there is no cluster-wide minimum-version gate and no
release-version comparison. The 1.1.0 → 1.2.0 matrix is concrete:
status/enter/submit stay compatible, `get`/`list` are incompatible because
`#4767` changed their contracts, and a 1.1.0 Agent never makes the retired raw
transcript Tool routable through a 1.2.0 host.

`McpService` owns the protocol lifecycle, transport, inbound authentication,
Origin policy, body size, concurrency and deadlines. A handler only validates
arguments and executes the business operation through the injected
`ToolContext`.

## Compatibility Window Governance, Envelope Hints & Refresh (`#5677`)

### Compatibility window & canonical non-bypass policy

Replacing, renaming, or retiring any public MCP Tool retains a deprecated
compatibility alias for **at least 2 consecutive minor releases** (deprecated in
`v1.N`, retained in `v1.(N+1)`, eligible for retirement in `v1.(N+2)`).
Accelerated removal before completing the window requires an explicit
`security_exception` referencing an approved security Issue or GHSA advisory.
`crates/nession-mcp/catalog/mcp-tool-lifecycle.v1.json` is the checked-in
lifecycle ledger (`active` / `deprecated` / `retired`) enforced deterministically
by `mcp-tool-compatibility` (`scripts/mcp-compat-gate.mjs`) and its selftest.

- **Single canonical resolver (zero bypass):** every deprecated alias routes
  through the exact same canonical resolver, validation pipeline, Project
  Context Resolver, and authorization checks as its replacement. For example,
  `nession_server_project_session_create` (deprecated `1.6.0` -> scheduled
  removal `1.11.0`, extended past the 2-release minimum while clients migrate)
  translates its explicit `project_id` into
  `scope: { kind: "project", project_id }` and delegates directly to
  `nession_session_create`.
- **Cross-family MCP parameter aliases (`#5819`):** `nession_coding_agent_*`
  tools accept deprecated `session_id` (remapped to canonical `session`) and
  `cancel` / `permission_respond` accept `expected_turn_ref` <->
  `expected_native_turn_ref` at the MCP layer only (keeping WebSocket
  contracts strict). Supplying conflicting dual values is refused; using an
  alias emits a structured `ProtocolHint` deprecation notice in
  `_meta["nession/hints"]`.
- **Overdue deprecation enforcement (`#5819`):** `mcp-tool-compatibility`
  (`scripts/mcp-compat-gate.mjs`) fails closed on overdue deprecations
  (`removal_version < workspace_version` without an approved
  `security_exception`), 64-tool SSOT drift against
  `mcp-canonical-catalog.v1.json`, connector-incompatible or undocumented
  schemas, invalid call examples, and Skills zero-drift across
  `skills/nession/**` and `crates/*/skills/**`.
- **Retirement tombstones:** retired identities stay in the ledger
  (`nession_agent_create_session` under security exception `#5546`,
  `nession_claude_get_transcript` under `#4767`, and the pre-1.0 `#3264`
  removals). Calling a retired Tool returns `isError: true`,
  `kind: "unsupported"`, `reason: "tool_retired"`, structured migration hints,
  and no `structuredContent` — never an opaque `"unknown tool"`.

### Standard MCP mapping (zero JSON-RPC top-level extensions)

Non-business `ProtocolHint` and `DeprecationNotice` types live in
`crates/nession-protocol/src/kernel/hints.rs` using canonical `snake_case`
fields, leaving `Message<T>` framing (4 fields) and Tool `outputSchema` /
`structuredContent` completely untouched. They project strictly onto standard
MCP fields:

| MCP surface | Standard field | Content |
|---|---|---|
| `tools/list` (`ListToolsResult`) | `result._meta` | `"nession/catalogRevision"` and content-addressed `"nession/catalogFingerprint"` (`sha256:...`) |
| `tools/list` (`Tool`) | `tool._meta` | `"nession/deprecation"`: `DeprecationNotice` |
| `tools/list` (`Tool`) | `tool.description` | `[DEPRECATED since <ver>; use `<replacement>`; scheduled removal in <ver>]` prefix |
| `tools/call` success | `result._meta` | `"nession/hints"`: `Vec<ProtocolHint>` |
| `tools/call` success | `result.structuredContent` | Pure business output ONLY (no `hints`) |
| `tools/call` success | `result.content` | Business JSON text block plus readable `[DEPRECATION NOTICE]` text block |
| `tools/call` error / retired | `result._meta` + `isError: true` | `"nession/hints"` with `structuredContent` omitted |
| `initialize` | `capabilities.tools.listChanged` | `true` for stateful `2025-03-26` |

### Discovery refresh across eras & cold-boot convergence

- **Stateful `2025-03-26`:** advertises `capabilities.tools.listChanged: true`,
  registers the session peer on `initialize` (so swaps arriving before the first
  `tools/list` still notify), tolerates broadcast lag, and pushes SSE
  `notifications/tools/list_changed` on explicit catalog swaps. Process restarts
  invalidate in-memory sessions and ephemeral OAuth keys, triggering client
  re-initialization and fresh `tools/list`.
- **Stateless `2026-07-28`:** exposes bounded `ttlMs` (`TOOLS_LIST_TTL_MS =
  60_000`) with `CacheScope::Private` and a content-addressed
  `_meta["nession/catalogFingerprint"]` computed over sorted tool names,
  normalized schemas, deprecation metadata, and behavior annotations so restarts
  preserve identical fingerprints and any drift changes the fingerprint
  deterministically.
- **Standalone cold-boot convergence:** when no extension tools were present at
  startup, `spawn_skill_refresh` uses bounded backoff (`1s, 2s, 4s, 8s`) before
  settling to the steady-state `skill_refresh_secs` interval (default `60s`).

### Server Domain-to-MCP Exposure Ledger (`#5887`)

Every Server-owned capability domain declared in
`crates/nession-server/src/server/handler/routes.rs` (plus Extension-relayed
owners in `crates/nession-mcp/catalog/mcp-owner-contracts.v1.json`) is tracked
in the declarative ledger
[`crates/nession-mcp/catalog/domain-mcp-exposure.v1.json`](../../crates/nession-mcp/catalog/domain-mcp-exposure.v1.json)
with an explicit status (`exposed`, `partial`, `intentionally_omitted`, or
`planned` with `#<issue>` references, such as `#5884` for `worker` and
`timer`).

The executable governance owners are:

- `domain-mcp-exposure-contract` (`scripts/domain-mcp-exposure-gate.mjs` +
  `domain-mcp-exposure-contract-selftest`): cross-checks `server_routes!`,
  handler files, `domain-mcp-exposure.v1.json`,
  `mcp-owner-contracts.v1.json`, and `mcp-canonical-catalog.v1.json`, failing
  closed on unregistered domains, dangling/unattributed tool names, duplicate
  claims, or missing rationale/tracking Issue references.
- `cross-boundary-handshake-contract`
  (`scripts/cross-boundary-handshake-gate.mjs` +
  `cross-boundary-handshake-contract-selftest`): enforces cross-binary version
  and protocol constant alignment, fail-closed mismatch handling, and
  capability-gated push/era negotiation across Chrome extension/bridge, CLI, and
  MCP (see [`docs/architecture/protocol.md`](protocol.md)).

## Published product Skills (`#4579`)

A Tool is an operational interface. A **Skill is the capability's cognitive entry
point**: what it is for, where its boundary is, and what to read before operating
it. The endpoint therefore publishes one product Skill per capability owner —
the core `nession` bundle, plus at most one per registered capability Extension
(today `nession-claude`) — and the entry point routes to ordinary Markdown
references that carry the task knowledge. There is deliberately **no relation
between the number of Tools a provider contributes and the number of Skills it
owns**: a provider may contribute many Tools and no Skill, or one Skill with no
Tool for every task it documents.

This is product knowledge for an external AI. It is *not* the repository's
development instruction assets (`.claude/skills`, `.agents/skills`, task Skills),
and *not* the Agent runtime's own Skills management. None of those are published
here, and no route can reach them: a bundle is an explicit allowlist of
`include_bytes!` paths owned by the crate that owns the capability, so a file that
is not named cannot be served.

### Ownership and packaging

`crates/nession-mcp/src/skills.rs` owns the package contract: the immutable byte
map of one bundle, its validation, and the derived manifest. Every advertised
field — frontmatter, URI set, `sha256:` digest, byte size — is derived from the
packaged bytes at packaging time, so there is no hand-maintained manifest that
could disagree with the content, and a release container serves the same bytes
with no repository checkout, no mounted volume and no runtime fetch.

The only registration seam is `McpToolProvider::skill` (`src/provider.rs`): an
additive, defaulted method returning at most one bundle, bound to the **same
stable provider identity** the owner uses for its Tools. A bundle declared under a
different identity is a rejected candidate, because a host must be able to reason
about one owner, one Skill, one set of Tools. `src/skill_assets.rs` (core) and
`nession-claude-code/src/skill_assets.rs` (Claude capability) are the two
packaging sites; each owns its own source under `skills/<root>/`.

Validation is fail-closed and runs once per catalog generation, never per request:
name equals root, frontmatter parses and carries `name`/`description`, one entry
point and no nested `SKILL.md`, Markdown only, no unsafe or ambiguous path
(absolute, `..`, `.`, `\`, `%`, empty segment), no duplicate path, ≤512 files,
≤16 MiB, ≤500-line entry point. Runtime reads come exclusively from the registered
immutable byte map — no caller-supplied path, no directory scan, no filesystem
fallback.

### Catalog policy

Published Skills ride in the same immutable generation as the Tools
(`catalog.rs`), so one snapshot answers `tools/list`, `skills/list` and
`resources/read` and a revision never mixes two generations:

- an **invalid bundle** rejects the whole candidate; the host keeps its previous
  valid generation and never half-publishes;
- **identical bundles** from several contributors (same owner, version and bytes)
  deduplicate to one Skill, because a Skill describes a capability, not a node;
- a **contested root** (two different packages, or two owners for one root)
  publishes neither and records an `McpSkillExclusion`, surfaced as
  `_meta["nession/skillExclusions"]` and logged. The core bundle and every Tool
  keep working. There is no last-writer-wins and no serving a stale package as
  current.

Ordinary runtime state never churns this. A Skill generation changes only for the
same explicit reasons a Tool generation does.

### Wire and eras

The modern `2026-07-28` surface declares the base Resources capability plus
`extensions["io.modelcontextprotocol/skills"]`, and serves `skills/list`,
`skills/get`, `resources/list` and `resources/read`. `resources/directory/read`
is deliberately **not** advertised: static manifests and direct relative
references from `SKILL.md` are sufficient, so the optional capability stays
unimplemented rather than claimed.

Canonical URIs are `skill://<root>/SKILL.md` and
`skill://<root>/references/<name>.md`. `skills/list` and `skills/get` answer with
the *same* derived entry, so the two shapes cannot disagree, and every listed file
is readable by its advertised URI with bytes matching its advertised size and
digest. An unknown, unlisted or unsafe URI is a protocol-defined refusal
(`-32602`; `rmcp` maps a resource-not-found to invalid-params for modern peers and
keeps `-32002` for older ones) with no filesystem or alternate-owner fallback.

Pagination is deterministic and generation-bound. The cursor is
`{revision}:{offset}`, so a cursor issued by a retired generation fails
deterministically and the client restarts the listing — a page can never mix two
revisions. Listing is `CacheScope::Private` with a bounded TTL, because the
endpoint is authenticated and one principal's registered capability set is another
principal's information; no result is marked publicly cacheable.

A `2025-03-26` peer is **never** told this endpoint serves the extension: the
`initialize` response keeps exactly the capability set it has always had (Tools
only), and `skills/*` and `resources/*` answer method-not-found for that revision.
Legacy Tool discovery and calls, schemas and error shapes are unchanged.

Every one of these handlers stays behind the endpoint's existing fail-closed
bearer authentication, including direct get/read and every page; an unauthenticated
caller never reaches the catalog.

### Cross-host publication (`#4768`)

A bundle is its owner's bytes, so it never rides in a manifest. An Agent's
`McpToolManifest` carries one `McpSkillAnnouncement` per published owner —
identity, owner version, `sha256:` content digest, file count and byte size, all
derived from the packaged bytes. The field is absent from a pre-`#4579` manifest,
which still routes its Tools unchanged. Announcements are the *claim*; the bytes
arrive over two explicit, authenticated Protocol Units:

| Direction | Unit | Carries |
|---|---|---|
| Server → Agent | `agent.mcp.skill.fetch` | the exact announced package from the Agent that advertised it |
| standalone → Server | `server.mcp.skill.get` | the same bytes from the Server's verified store |

Both are internal capability-distribution lanes: they are not MCP Tools, add no
public surface, and are only reachable by an authenticated registered peer. There
is no capability-crate dependency, no filesystem registration, no Git or URL
source, and no manually copied directory — a Server or standalone build needs no
pre-installed capability bundle and no source checkout.

**Acquisition.** When a manifest installs, the Server publishes the generation it
can already satisfy (routed Tools, the core bundle, and every cached package) and
then fetches each announced identity it does not hold in the background, so
registration never blocks on network IO and the catalog lock is never held across
a transfer. Concurrent updates deduplicate: one in-flight transfer per content
identity, and a registration that arrives while it runs joins it, so its
contributor is tried too. The transfer claim is owned by the task that holds it,
so a cancelled request (a closed connection, a request deadline) releases it
rather than blocking the identity forever.

**Announcements are untrusted.** Before an announcement becomes a claim, its root
name, owner identity, version, digest and declared shape are validated; an
unusable claim is logged and ignored, and its Tool routing is unaffected. The core
`nession` bundle is baseline knowledge: no Agent can claim it, so it can never be
contested or withheld by a manifest.

**Verification.** A received package is publishable only when identity
(`owner_id`, `root_name`, `owner_version`), declared digest, recomputed byte
digest, file count and byte size all equal the announcement *and* the shared
package validator accepts the bundle (paths, frontmatter, Markdown-only, nested
roots, limits, reference closure). The digest alone is never trust: it is an
integrity claim about bytes that arrived on an authenticated lane from the owner
that announced them, and the structural validator runs regardless.

**Bounds.** One transfer is bounded by the package limits (512 files / 16 MiB) and
a 20-second deadline; the cache by 32 packages / 64 MiB; a background claim by
three attempts with 2 s and 6 s backoff before it is abandoned with a diagnostic.
An on-demand `server.mcp.skill.get` attempts once per contributor — retrying is the
background task's job, not a request's. The lane carries the package
base64-encoded inside one WebSocket text message, and the transport refuses an
incoming frame above 16 MiB, so a package above 11 MiB of raw bytes cannot
traverse: the owner, the Server and a standalone host all refuse it with a named
diagnostic instead of emitting an oversized message.

**Lifecycle.** A package stays published while any current registration claims its
exact identity: identical announcements from several Agents deduplicate to one
cached package, and an Agent going offline does not remove it. A *different*
version of one root is a different identity; publishing both withholds only the
contested root and records the exclusion, while every compatible Tool keeps
working. Removing the last claim — uninstall, Agent deletion, a manifest without
that announcement — revokes publication and read immediately, even though the
bytes were cached and verified. A transfer that completes after its claim was
revoked is discarded rather than republished, on the background and on the
on-demand lane alike; the cache is never served for an identity no registration
claims. An invalid bundle is refused; an explicit uninstall is honored; the two
are never conflated. A refused manifest update leaves both the previous generation
and the verified cache exactly as they were.

**Standalone convergence.** A standalone host fetches each announced package at
startup and re-reads the Server's manifest on a bounded interval (default 60 s;
`[backend.server] skill_refresh_secs`, minimum 10 s, `0` disables). The loop is
seeded with the state this host actually applied, so it reconfigures only when
the Server's advertised state actually changed — an unchanged catalog, ordinary
traffic and the first tick after startup never churn the local generation. A
capability upgrade, uninstall or re-registration therefore reaches a running
standalone host without a restart. A per-package fetch failure keeps the bundle
this host already verified for the same announcement and retries on the next
tick; only an announcement that disappeared is a removal.

**Diagnostics.** Every non-publication is observable: the log carries the Skill
root, owner, version, digest, contributing Agents and the refusal reason; a
contested root also appears as `_meta["nession/skillExclusions"]` on
`skills/list`; a fetch refusal is a stable `not_found` / `unavailable` /
`invalid_argument` / `backend` kind on the internal unit and on
`server.mcp.skill.get`.

| Host | Published Skills |
|---|---|
| Agent embedded | the core bundle, plus every bundle owned by an extension it composes |
| Server embedded | the core bundle, plus every announced package it has verified and cached |
| Standalone | the core bundle, plus every package it fetched from its Server and verified itself |

The Server therefore stays extension-agnostic: it validates announcements and
bytes, and never depends on a concrete capability crate.

The published digest is **integrity, not trust or authorization**. It lets a client
prove the bytes it read are the bytes that were advertised; it says nothing about
whether the content is good, and it grants no permission. The host/client owns
activation, consent, content verification and Tool permissions. Nession ships
Markdown-only first-party bundles and executes nothing on a client's behalf.

## Backend and routing contract

| Hosting mode | Server-owned discovery, Project, ENV and binding tools | `nession_agent_*` |
|---|---|---|
| Server embedded | Server registry and Project store via the real `server_routes!` dispatch | the unnamed target is routed to the named Agent through the Server's command broker |
| Agent embedded | the configured Server (or an explicit "standalone Agent" unavailable error) | this Agent's local `SessionManager`, refusing any other `agent_id` |
| Standalone, Server routing (default) | configured Server | **through the Server's canonical Agent route**, after the Server registry confirms the target is online |
| Standalone, direct Agent (explicit) | configured Server | the one configured Agent's P2P endpoint, refusing any other `agent_id` |

ENV is managed through the Server's canonical `server.env.*` routes. The
`source` argument defaults to `server`; for `source=agent` an explicit
`agent_id` is required. The Server's existing rules protect files bound to
running Sessions; writes are create-only by default (`overwrite=false`),
and forced overwrite/deletion requires `force=true`. The `get` operation
returns raw file contents, which may contain credentials: MCP callers must
treat them as secrets and not put them into logs or unrelated prompts.
Agent-embedded MCP without a configured Server returns an unavailable error
for Server-owned ENV tools; it never silently substitutes local Agent state.

Session Environment Binding is its own Server-owned capability. The three
binding Tools route through the same `server.session.env.binding.*` units the
Web uses, never through an Agent-local tmux path. `get` reports the desired
revision, the ordered profiles with outdated flags, the Agent-observed
revision/status and the managed key **names** — never values or snapshots.
`set` replaces the whole ordered selection (an empty list clears it) and
`reapply` re-resolves the current selection at a new revision; both require
`expected_revision`, which the Server applies as a durable compare-and-swap. A
stale value is refused with `revision_conflict` before any durable or
Agent-side mutation, and there is no `force`/`ignore_conflict` bypass: the
caller re-reads with `get`. Saving an ENV file never changes a running
Session's materialized revision; only an explicit reapply or a replacement
does. Agent-embedded MCP without a Server fails these Tools with an
unavailable error rather than mutating local tmux through a second path.

The Agent owns Session lifecycle and live state even when a caller reaches it
through the Server. The Server owns Agent discovery, authorization and routing.
There is no Server-local tmux fallback and no alternate management plane. The
inbound MCP token is verified by the hosting endpoint and never forwarded to a
backend; no Tool mints or returns a P2P credential.

## Protocol versions

The service is **dual-era** and claims exactly two versions, both with executed
acceptance proof:

| Version | Lifecycle |
|---|---|
| `2026-07-28` (primary) | stateless: no `initialize`, no `notifications/initialized`, no `Mcp-Session-Id`; every request declares its version, client identity and capabilities in `_meta` |
| `2025-03-26` (legacy) | `initialize` negotiates the version, the server assigns `Mcp-Session-Id`, and the session is terminated with `DELETE /mcp` |

### `2026-07-28`

- `server/discover` reports the supported versions, capabilities and server
  identity; clients may call it before any other request but are not required
  to.
- Every POST carries `MCP-Protocol-Version`, which must match
  `_meta.io.modelcontextprotocol/protocolVersion`, plus `Mcp-Method` equal to
  the JSON-RPC method. `tools/call` additionally carries `Mcp-Name` equal to
  `params.name`. A missing or mismatched header is `400` with JSON-RPC code
  `-32020` (`HeaderMismatch`).
- A version the server does not implement is `400` with `-32022`
  (`UnsupportedProtocolVersionError`) and `data.supported` listing the two
  versions above. There is no fake modern negotiation over a legacy lifecycle.
- Tool parameters may be mirrored into `Mcp-Param-{Name}` headers through the
  `x-mcp-header` schema extension. The validation mechanism is implemented and
  tested; none of the baseline Tools annotates a parameter today, so none
  requires such a header.
- `tools/list` carries `ttlMs` and `cacheScope: private`: the catalog changes
  only on an explicit host reconfiguration, never per request, and is not
  shared across authorization contexts.
- GET and DELETE on the MCP endpoint are `405`; no session is minted or echoed.

### `2025-03-26`

Legacy clients keep the initialize handshake and the `Mcp-Session-Id`
lifecycle, including the GET SSE stream and session `DELETE`. The server selects
the era from how the client opens; the two eras can be served concurrently on
the same endpoint. A request that omits `MCP-Protocol-Version` is treated as
`2025-03-26`, which is what pre-`2025-06-18` clients send.

### Transport ownership

The wire grammar — version negotiation, standard-header mirroring and
validation, `server/discover`, legacy sessions and SSE — comes from the official
Rust [`rmcp`](https://github.com/modelcontextprotocol/rust-sdk) SDK. Nession
keeps its own flat ToolHandler/ToolRegistry and does not adopt SDK macros or
the SDK's tool registry.

Embedded hosts mount the SDK's Streamable HTTP service as an explicit route on
their Axum router (`#3439`): the Agent's `/mcp` path sits beside its P2P upgrade
on the same listener, and the Server's beside `/ws` and the authorized blob
route. The listener's HTTP grammar, routing and WebSocket Upgrade belong to
Axum; the MCP endpoint keeps its own path check, Bearer authentication, Origin
and Host policy. The standalone `nession-mcp` binary owns its own listener and
still drives the shared service through hyper.

### Abandoned MCP mutation requests

The MCP service bounds request execution, but a timeout is **not** proof that a remote Session mutation was rolled back. Agent- and Server-embedded Session create/kill share their owner's keyed mutation lane. The same rule applies to `nession_agent_update_session_metadata`: a timed-out partial update may already have committed at the Agent, so the caller re-reads before retrying rather than automatically repeating it. The request/worker pair uses a one-way admission guard: dropping an MCP request while its operation is queued atomically marks it abandoned, so the queued work skips the side effect when it reaches its turn. Once the worker has claimed execution, a later MCP timeout cannot retract the already-started business operation. The caller receives a timeout with explicit readback-before-retry guidance; it must inspect current Agent Session state rather than assume a failed write or automatically repeat it. The guard does not add a Session state owner, retry daemon or new Tool. Remote backend timeouts are likewise not evidence of rollback.

## Hosting modes

### Standalone

```bash
nession-mcp --config /etc/nession/mcp.toml
```

`--config` takes a path; `NESSION_MCP_CONFIG` supplies one when the flag is
absent, and `mcp.toml` is the default.

```toml
[mcp]
listen_address = "127.0.0.1:9090"
auth_token = "<mcp-inbound-token>"
# allow_query_token = true  # Optional: headerless MCP clients, off by default.

[backend.server]
endpoint = "wss://nession.example.com/ws"
auth_token = "<server-token>"

# Optional: bypass Server routing and manage one Agent directly.
[backend.agent]
endpoint = "ws://127.0.0.1:19091/ws"
auth_token = "<agent-operator-token>"
agent_id = "agent-…"
```

- `[backend.server]` is required. It serves Server-owned discovery and, when
  `[backend.agent]` is absent, the default route for Agent-owned Session tools.
- `[backend.agent]` is optional and explicit. It names one Agent and its
  operator token; there is no implicit fallback between direct and routed mode.
- The inbound token and the backend tokens are separate. The inbound token is
  never forwarded to a backend.
- Standalone can explicitly set `[mcp] allow_query_token = true` to permit
  `https://mcp.example.com/mcp?token=<URL-encoded-inbound-mcp-token>` for
  headerless MCP clients (such as ChatGPT's **No authentication** connector
  configuration). This uses the existing standalone inbound MCP token, **not**
  `[backend.server].auth_token` or any Agent credential. The option defaults
  to false and is not enabled by Server/Agent embedded hosts.
- `token` is case-sensitive and decoded using URL form-query semantics:
  encode reserved characters (notably `+` as `%2B`, `&` as `%26`).
  An empty, malformed or repeated `token` fails authentication. A supplied
  Authorization header must be a valid Bearer with the **same** credential;
  invalid or conflicting credentials are refused, never allowed to fall back.
- URL credentials can be captured by Cloudflare/Higress/Ingress access logs,
  browser history, copied links, monitoring and client connector settings.
  Protect the public connection using HTTPS, configure **every** reverse
  proxy/edge to redact or omit request query strings in logs/traces, and use
  an isolated rotatable inbound MCP token (never the Server/Agent token).
  Nession itself never logs request-target queries or echoes credentials in
  its 401 response. This client-compatibility mode is not OAuth and cannot
  revoke individual clients. Real ChatGPT query persistence requires a
  separate manual client-side verification.
- After binding, the program prints `nession-mcp listening on <addr>` on
  stdout (logs go to stderr). This is what makes `listen_address =
  "127.0.0.1:0"` usable by a supervisor or test.
- `[mcp] tls_cert_path` / `tls_key_path` optionally serve the MCP listener over
  TLS; public deployments should use TLS or a TLS-terminating proxy.
- `SIGINT`/`SIGTERM` stops accepting and drops in-flight connection tasks.

#### Embedded OAuth 2.1 Authorization Server (`#5095`)

Standalone `nession-mcp` optionally hosts an embedded OAuth 2.1 Authorization
Server and server-rendered token login/consent page so native OAuth MCP clients
(such as ChatGPT and Codex) can connect without manual API-key entry:

```toml
[mcp.oauth]
enabled = true
endpoint = "https://mcp-nession.bestnathan.top"
```

- **Disabled by default.** When enabled, `endpoint` must be an exact canonical
  HTTPS origin-only URL (no path, trailing slash, userinfo, query, or fragment).
  Issuer (`IssuerUri`) and protected resource (`ResourceUri`, derived as
  `<endpoint><mcp.path>`) are modeled as distinct typed values so a future
  independent Auth Server can configure them separately. Request-derived public
  origins (`Host`/`Forwarded`) are never used.
- **Exact allowlisted endpoints:** `GET /.well-known/oauth-protected-resource<mcp.path>`
  (plus root fallback `GET /.well-known/oauth-protected-resource`),
  `GET /.well-known/oauth-authorization-server`, `GET`/`POST /oauth/authorize`,
  and `POST /oauth/token`. No `/userinfo`, `/register`, JWKS, or fake stateless
  JWT revocation endpoint is exposed.
- **Credential separation and identity:** Only the existing Standalone inbound
  MCP token is accepted as the super-administrator login credential in this MVP
  (`root` / `root_system` / `mcp:super_admin`). Login resolution is separate
  from bearer access verification; raw credentials never enter `AuthContext`,
  JWT claims, redirects, cookies, or logs. Access tokens cannot re-login,
  refresh tokens and authorization codes never access `/mcp`, and backend
  Server/Agent tokens are never accepted as OAuth login credentials. OAuth JWTs
  are never accepted via `?token=` query parameters.
- **Standards and SSRF defense:** Public clients authenticate via Client ID
  Metadata Documents (CIMD, `client_id_metadata_document_supported: true`),
  PKCE `S256`, exact registered `redirect_uris`, RFC 8707 `resource` binding,
  RFC 9207 `iss` authorization response parameter, and same-origin CSRF
  protection. CIMD fetching validates every resolved IP as globally routable,
  pins the validated socket addresses to prevent DNS rebinding, disables
  redirects, and bounds time, bytes, and cache entries. Legacy stateful MCP
  sessions (`Mcp-Session-Id`) bind to the verified caller identity
  (`principal_id`, `credential_id`, `client_id`, `grant_id`).
- **Ephemeral signing key and revocation limitation:** On every startup, the
  process generates a fresh 256-bit HS256 signing key from the OS CSPRNG
  (never persisted, configured, or logged). Access tokens are self-contained
  `at+jwt` tokens verified statelessly without any token or grant lookup.
  Refresh tokens are opaque random secrets stored hashed in bounded in-memory
  state with atomic rotation and family-wide replay revocation. **Per-access-token
  immediate revocation is intentionally unavailable**: existing access tokens
  survive refresh-family revocation until expiry (default 3600 s) or process
  restart. Restarting the process destroys all pending transactions, codes,
  refresh tokens, and the signing key — clients must reauthorize after 401 and
  failed refresh, while legacy static bearer credentials remain valid. Keep one
  active OAuth-serving replica (including during rollouts).

### Server embedded

```toml
server_auth_token = "<server-token>"

[mcp]
enabled = true
```

The Server mounts `/mcp` on its existing listener (no second port). Server-owned
discovery dispatches through the same `server_routes!` table a Web/CLI
connection uses; Agent-owned Session Tools route to the named Agent through the
existing command broker. The inbound token is the Server's `auth_token`; an Agent Token is
refused. Enabling MCP with an empty token refuses to start (fail closed).

### Agent embedded

```toml
agent_token = "<agent-token>"

[mcp]
enabled = true
```

The Agent mounts `/mcp` on its P2P listener. Its local Tools use the Agent's own
`SessionManager`; Server-owned discovery reuses the Server the Agent reports to
(`server_url`/`auth_token`). The inbound token is the Agent's durable
`agent_token` (#3440) — the same endpoint-owned secret the P2P listener
verifies, so MCP and direct P2P share one authentication contract. The Server
Token is refused here, and the Agent Token is refused by the Server's MCP
endpoint.

In standalone mode (`server_url` empty) the Server-owned Tool remains listed and
returns a structured "standalone Agent has no Server backend" error. Local Tools
keep working — this is the Server-offline path.

### Shared `[mcp]` options

`path` (default `/mcp`), `tool_timeout_secs`, `max_concurrent_calls`,
`allowed_origins` and `allowed_hosts` are available to every host. The last two
bound browser and Host-header access; see below. `listen_address`, `auth_token`
and the TLS fields are standalone-only and ignored by an embedding host.

## Transport, authentication and limits

- Endpoint: `POST /mcp` (configurable path).
- By default every request must carry `Authorization: Bearer <token>`.
  Only explicitly opted-in **standalone** hosts accept `?token=...` instead;
  when both are provided they must identify the same valid token. Missing,
  malformed or wrong credentials receive `401` with `WWW-Authenticate:
  Bearer` and no diagnostic body. Authentication is fail-closed: MCP enabled
  with an empty token refuses to start.
- **Origin policy:** a request carrying an `Origin` header must match
  `[mcp] allowed_origins` (RFC 6454 scheme/host/port). The default list is
  empty, which refuses every present browser Origin — the DNS-rebinding
  boundary. Requests without `Origin` (ordinary MCP clients) pass.
- **Host policy:** `[mcp] allowed_hosts` defaults to the listener's own host plus
  loopback. An unspecified bind (`0.0.0.0`/`::`) cannot derive a finite list, so
  the Host check is disabled there; bearer authentication and the Origin policy
  remain mandatory.
- Request bodies are bounded (4 MiB), request heads are read with a deadline,
  and tool execution is bounded by `tool_timeout_secs` and
  `max_concurrent_calls`. A backend refusal is a `tools/call` result with
  `isError: true` whose text is
  `{"error":{"kind":…,"reason":…,"message":…}}` — lowercase `kind`, bounded
  `snake_case` `reason`, and actionable remediation `message`, with
  `structuredContent` omitted and non-business `ProtocolHint`s strictly in
  `_meta["nession/hints"]` — the same shape in every hosting mode, never a
  JSON-RPC transport error.
- Tokens never appear in a Tool schema, argument, result or log.

## Configuration limits

- MCP is disabled by default (`[mcp] enabled = false`).
- Enabled with no inbound token is a startup error, not an anonymous endpoint.
- The Server's empty-token WebSocket mode does not make MCP anonymous.

## Not provided

The service does not advertise or implement Prompts, Tasks, MRTR-driven tool
interactions, subscriptions, terminal PTY streaming, quick commands, terminal
previews or attach flows. Resources are advertised **only** as the carrier for the
published product Skills described above — a static, first-party, read-only file
set — and there is no resource template, no dynamic or user-supplied resource, and
no `resources/directory/read`. It claims only the base semantics of the two
protocol versions above and does not advertise optional capabilities it does not
implement. No MCP Tool mints or returns a P2P credential.

There is no generic Skill source: no filesystem registration an operator can
point anywhere, no arbitrary mount, no Git provider, no marketplace, no runtime
Skill installer and no third-party Skill aggregation. `skills/execute` does not
exist and no `skills/*` method runs anything.

### OCI image defaults (#3705)

The Server and Agent OCI image entrypoints mount their **existing embedded**
MCP endpoint at `/mcp` by default. Native host configs still default to
disabled. A single `deploy/render-mcp-config.sh` emits the OCI-only table.

Set `NESSION_MCP_ENABLED=false` in the container environment, Compose or
GitOps for emergency rollback; only literal `true` and `false` are valid.
The Server requires an operator-managed inbound `SERVER_AUTH_TOKEN` when MCP
is on, or exits before nginx starts. The Agent MCP endpoint reuses its durable
inbound Agent Token (operator `AGENT_TOKEN` or runtime-provisioned); the
outbound `AGENT_AUTH_TOKEN` does **not** authorize inbound MCP calls.
No token is embedded in the image or printed in logs.

The image's nginx `:10080/mcp`, and configured Server TLS `:443/mcp`,
forward to the same embedded service, without Web HTML fallback. Authorization,
Origin, MCP-Protocol-Version and Mcp-Session-Id are passed through, with SSE
buffering disabled. A smoke probe initializes via POST /mcp, calls tools/list
and a safe read; unauthorized calls must return 401. Public exposure requires
TLS or a trusted TLS-terminating proxy. The source and prebuilt image paths
copy the same entrypoint, nginx template and renderer; no separate MCP
process or listener is launched.

Compose intentionally carries no published Agent default bearer token. Set
`AGENT_TOKEN` to a unique secret to select your own, or leave it unset to use
the Agent's durable token provisioned under `NESSION_HOME` (`/data` in Compose).
Never publish a shared fixture token on an exposed MCP port.

### Standalone OCI image (#3791)

The standalone host is also published as its own image role, independently of
Server/Agent. It is the `nession-mcp` program and `StandaloneConfig` above —
this image adds no MCP runtime, Tool, transport, routing or configuration
owner. It coexists with the embedded mode (#3705) because the two answer the
same question for different topologies: embedded serves MCP from a Server or
Agent that already exists; standalone lets an MCP access layer be deployed,
versioned, scaled, stopped and rolled back on machines that run no Server or
Agent.

**Artifact.** `Dockerfile.mcp.prebuilt` packages only the architecture-matched
`nession-mcp` binary on `debian:bookworm-slim` with CA certificates and a
`curl` liveness probe. The `mcp-bin` build context uses `cargo zigbuild` for
`linux/amd64` and `linux/arm64`; the build fails if the binary is absent or its
ELF machine does not match the target architecture. The image carries no
Server/Agent binary, nginx, Web bundle, tmux, EROFS helper, Sandbox launcher,
Node/Claude toolchain, configuration or token. It runs as uid/gid 10001 with
no writable state and exposes port `9090`; the binary remains PID 1 and its
existing `SIGTERM` handling drains connections.

**Release identity.** CI publishes the same workspace version family:
`mcp-<short-sha>` from a staging push and `mcp-<workspace-version>` from a
production release, each a multi-arch OCI index with `amd64`/`arm64` platform
manifests and `org.opencontainers.image.revision` set to the exact source SHA.
The staging build-provenance document and the authenticated staging source
verifier include `mcp`; the ACR mirror lane copies the already-published index
and records its digest. A missing or failed MCP image job fails publication and
deployment verification rather than being silently skipped. The image is
**not** added to the Server/Agent/UI workload kustomization. Staging and production
advance their independent MCP overlay and the three core roles in one GitOps
commit: staging uses the source SHA, production the released workspace version.
All four GHCR multi-arch manifests must be readable before publication. The
protected production repair lane reuses the current published core version
without rebuilding or changing credentials, ingress or topology.

**Configuration and security.** Mount an operator-managed document read-only at
`/etc/nession/mcp.toml` (the default), or pass `--config` /
`NESSION_MCP_CONFIG`. Start from `deploy/mcp.example.toml`; its required
credentials are empty so an unedited document fails closed. In a container,
bind `0.0.0.0:9090` and state `allowed_hosts` explicitly for any public
ingress; with an unspecified bind the Host allowlist is disabled, while the
inbound bearer token and Origin policy stay mandatory. MCP clients do not send
an `Origin` header; a browser client must be named in `allowed_origins`.
Terminate TLS at a trusted proxy or configure the listener's
`tls_cert_path`/`tls_key_path`. The inbound MCP token is distinct from every
outbound credential and is never forwarded. `[backend.server]` (the real
Server's `/ws` endpoint and credential) remains required; `[backend.agent]` only
narrows the Agent target. Absent, unparsable or incomplete configuration exits
before serving.

**Health.** The image health check only asks the listener for an HTTP response
(a `401` without a token counts, because it proves the process is alive). It
does not authenticate, does not call a Tool and does not report remote-backend
readiness; a Server outage surfaces as `tools/call` errors.

**Independent lifecycle.** `deploy/docker-compose.mcp.yml` is a standalone
Compose sample with profile `mcp`, a read-only configuration bind, dropped
capabilities and a required image reference. It is not a service in
`deploy/docker-compose.yml`, so `docker compose up` never installs MCP with
Server/Agent. Deploy it on a separate machine, Compose project or Kubernetes
workload with its own Secret, ingress and lifecycle. Roll back by pinning a
previous `mcp-*` tag or, preferably, an immutable digest in externally managed
standalone deployments. Nession-managed production uses a common released
version for the four roles; do not independently pin the managed MCP image.

## MCP Apps and behavior annotations (#5196)

The public Tool name remains the capability identity. The protocol contract uses the [MCP Tools specification](https://modelcontextprotocol.io/specification/2025-11-25/server/tools) and the [MCP Apps extension and SDK](https://github.com/modelcontextprotocol/ext-apps). The standard MCP
`ToolAnnotations` are emitted from the same SDK definition for local and
routed handlers. `annotations.rs` owns the four explicit flags; unproven
contributions receive the conservative values. The registry rejects a
definition with missing flags. Authorization remains at the authenticated
MCP and owner execution boundaries on every call.

### Handler behavior inventory

The table is a source audit of the 47 baseline handlers in
`crates/nession-mcp/src/tools/` and the 39 canonical Extension contributions
across `claude-code` (5), `nession-coding-agent` (10), and `nession-chrome`
(24). AGY capability operations route through `nession_coding_agent_*` with
`provider_id="agy"` (the standalone legacy `AgyToolProvider` is not part of the
canonical 86-tool catalog). The names have the common prefix `nession_`. All
entries use `idempotentHint=false` (read-only convention and conservative retry
classification for mutations). The remaining columns are explicitly serialized
in the same order as the standard flags.

| Tools | readOnlyHint | destructiveHint | openWorldHint | Reachable effects / source owner |
| --- | --- | --- | --- | --- |
| server_list_agents | true | false | false | Server registry projection, `server_agent_list_v1.rs` |
| agent_list_sessions | true | false | false | Named Agent report and read-only metadata join, `server_session_list_v1.rs`, `server/mcp.rs`; see observation boundary below |
| agent_session_capture | true | false | false | Agent `session/capture/mod.rs` reads existing identity, observes pane and renders one grid |
| server_project_list, server_project_get | true | false | false | Server Project registry reads |
| server_project_location_observe | true | false | false | Read-only live Agent observation for one unified Location (`server.project.location.observe`), #5820 |
| server_project_create, server_project_update, server_project_location_upsert | false | false | false | Non-destructive Project/Location creates & patches with revision CAS and UUID idempotency, #5820 |
| server_env_list, server_env_get | true | false | false | Server ENV store reads |
| server_session_env_binding_get | true | false | false | Server desired and observed binding read |
| server_image_list | true | false | false | Image catalog list or inspect, no pull |
| server_image_pull_policy_get | true | false | false | Read-only redacted Server OCI pull policy (`server.image.pull.policy.get`), no credentials or mutation (#5790) |
| server_worker_list, server_worker_get | true | false | false | Read-only Server Worker template discovery and detail (`server.worker.{list,get}`), zero ENV secrets (#5884) |
| server_timer_list, server_timer_get, server_timer_assignments, server_timer_runs, server_timer_run_timeline, server_timer_run_log | true | false | false | Read-only Server Timer discovery, diagnostics, run history, and redacted on-demand Agent timeline/log reads (#5884) |
| server_worker_create, server_worker_update, server_timer_create, server_timer_update, server_timer_pause, server_timer_resume, server_timer_keep_session | false | false | false | Non-destructive closed-world Worker/Timer creates, CAS updates, pause/resume, and Session keep-pinning (#5884) |
| server_timer_cancel_run | false | true | false | Cancels an active Timer run fenced by `timer_id` and `run_id` (#5884) |
| server_worker_run, server_timer_trigger | false | true | true | Launches a Worker Session or triggers a Timer run on the target Agent (#5884) |
| server_project_session_list | false | true | false | Optional force refresh reconciles durable registry and can release binding state |
| agent_get_session_metadata | false | true | false | `SessionMetadataStore::read_current` can initialize or replace an invalid legacy tmux identity |
| agent_mounts | false | true | false | Agent mount observation may resolve or repair Session identity |
| agent_kill_session | false | true | false | Guarded incarnation kill and owned-resource cleanup |
| agent_update_session_metadata | false | true | false | Revision-fenced persistent metadata replacement |
| server_env_write, server_env_delete | false | true | false | ENV content overwrite/delete and in-use policy |
| server_session_env_binding_set, server_session_env_binding_reapply | false | true | false | Replace desired binding or reapply environment |
| agent_unmount | false | true | false | Removes Session image mount |
| session_create, server_project_session_create | false | true | true | Launch path can run user-controlled programs and prepare project/environment state (`server_project_session_create` is a deprecated alias delegating to `session_create`) |
| agent_mount, server_image_pull | false | true | true | Mount preparation and image acquisition; pull also has a status-only mode |
| agent_session_input | false | true | true | Arbitrary terminal input under fenced control lease |
| claude_status, claude_get_conversation | false | true | true | Session-local observation can reach the user CLI probe (`claude_control.rs`), including optional Session selector |
| claude_list_conversations | false | true | false | Bounded transcript inventory, but an optional Session binding lookup calls the legacy identity initializer in `claude_session_context.rs` |
| claude_enter, claude_submit | false | true | true | Enter launches/resumes provider; submit delivers arbitrary prompt |
| coding_agent_list_providers | true | false | false | Provider descriptor enumeration |
| coding_agent_get_conversation | true | false | false | Authorized provider history message snapshot |
| coding_agent_status, coding_agent_list_conversations, coding_agent_permissions | false | true | true | Provider dispatch; AGY history list can invoke native CLI, status and permission queries probe provider runtimes |
| coding_agent_enter, coding_agent_submit, coding_agent_cancel, coding_agent_exit, coding_agent_permission_respond | false | true | true | Provider runtime lifecycle, permission responses, and arbitrary prompt effects |
| chrome_list, chrome_status, chrome_auth_status, chrome_tabs, chrome_snapshot, chrome_screenshot | true / conservative | false / conservative | true / conservative | Browser inventory, authorization status, accessibility snapshot, and screenshot capture (exact per-tool flags live in `mcp-canonical-catalog.v1.json`) |
| chrome_create, chrome_start, chrome_stop, chrome_delete, chrome_disconnect, chrome_tab_open, chrome_tab_close, chrome_tab_activate, chrome_navigate, chrome_reload, chrome_back, chrome_forward, chrome_click, chrome_type, chrome_press, chrome_scroll, chrome_lease_acquire, chrome_lease_release | false | true | true | Browser lifecycle, tab/lease mutation, navigation, and input automation |

### Scoped observation boundary

Capture must observe an existing durable instance without initializing its
tmux option. A missing, invalid or mismatched identity refuses capture,
including if the identity changes during observation. Other callers of the
legacy metadata identity initializer keep their established behavior.

The Server-routed Agent Session List uses the existing
`server.session.list` unit with `observe_live=true`, one explicit Agent,
and `force=false`. This reads the existing `agent.session.report`, joins
Project membership and preserves the cached scoped external rows without
replacing the registry or releasing desired ENV bindings. An unavailable
report returns the cached projection with the Agent named stale. The
internal response acknowledges observation with `observed_live=true`;
an older Server ignores the additive request flag and returns a cache
read, which the new standalone adapter rejects as unsupported. The Web
force-reconciliation path and Project force-list behavior remain available.
Ordinary MCP arguments and output fields are unchanged.

### Resources and build

The Apps-capable request declares `io.modelcontextprotocol/ui` with
`text/html;profile=mcp-app` among the supported MIME types. The service adds
standard `_meta.ui.resourceUri` and visibility `["model", "app"]` to the
registered Tools only when the packaged resources and client capability
are present. The URI is content-addressed (base names
`ui://nession/session-capture.html`, `session-list.html`, `agent-list.html`, `chrome-list.html`, `chrome-tabs.html`, `chrome-view.html`, and `chrome-auth.html` with a SHA-256 query). Resources list and read use the
existing authenticated service and standard HTML MIME/CSP metadata. Legacy
clients that negotiate UI can consume the packaged resources independently of
the modern Skills extension; other legacy clients retain Tools only.

From one Web dependency installation:

```sh
cd web
pnpm --dir .. --filter nession-web --fail-if-no-match install --frozen-lockfile
pnpm run build
pnpm run build:mcp
# or pnpm run build:mcp session-capture
cd ..
NESSION_MCP_APPS_DIR="$PWD/web/dist-mcp" cargo build -p nession-mcp
```

The app-specific Vite targets use the same config, React, Tailwind, semantic
tokens and UI primitives. Each independently inlines JavaScript and CSS
and has no SPA root, router, auth bootstrap or WebSocket. A complete build
writes the manifest with the exact Git head, filenames, base resource URIs
and SHA-256 digests. One-target builds invalidate the complete manifest.
The Rust build embeds verified HTML bytes into the existing MCP binary.
A source build without an explicit artifact directory serves no UI
resources. Release and snapshot builds supply the complete source-bound
artifact from the existing Web build, retaining the minimal binary image.

The browser composition uses the official MCP Apps SDK adapter to receive
initial input/results, call the original Tools and handle host context,
display mode, resizing and teardown. Navigation stays within one view's
memory and requires exact Session identity. Refresh atomically replaces
the result or retains stale data on recoverable errors. No background
polling, local terminal persistence or external requests are required.

Chrome list, authorized tabs, and screenshot use the same bridge and resource pack.
The browser view receives a bounded native PNG and checks the returned Agent, instance,
tab, document epoch and image descriptor. Captures are explicit. While a frame is
visible, the App checks tab authorization through the scoped tab inventory. A failed
check, document change, hidden view or teardown clears the frame. The screenshot
Tool requires a native PNG even when the client does not negotiate Apps. ChatGPT
rendering and model receipt each require a separate host observation.

The standard host harness and isolated runtime cases provide local and
CI evidence for protocol, packaging and behavior. Real ChatGPT developer-mode
rendering, repeated-call behavior, optional host-specific interoperability
and resource caching require separate operator-authorized staging evidence.
No real-host compatibility claim has been established by the local harness.
