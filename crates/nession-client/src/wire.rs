//! The wires this consumer speaks, named once.
//!
//! Until this file existed, **no Rust consumer could name a wire without a
//! string literal**: the name lived only as a literal in a provider's route
//! table and as a `wires:` entry in the codegen catalog, and the generated
//! `PROTOCOL`/`WIRE` constants were emitted for TypeScript only. That is why
//! `nession-cli` spelled `"server.agent.list"` at a call site, and why #1015's
//! requirement that a wire rename fail compilation had nothing to hook onto.
//!
//! These are **consumer references, not declarations of things that exist.**
//! The provider declares its wire; this file is the claim that this consumer
//! intends to speak it. A claim can be wrong, and being told so is the point —
//! `just check-protocol` resolves each constant used at a call site against the
//! generated tree and reports `no runtime answers \`…\`` (rule 1b) when it names
//! a wire nobody serves.
//!
//! ## The rule for editing this file
//!
//! **Do not write an envelope key here — not in a constant, not in a doc
//! comment, not in an example.** Spell the field by name in prose if you must
//! discuss it; never write the quoted key followed by a colon.
//!
//! The reason is mechanical and hostile to good intentions. `declaringFiles()`
//! in `scripts/protocol-gate.mjs` reads **raw file text with no comment
//! masking**, and classifies a file as "declares wires" if it either contains a
//! route-table macro or contains an envelope key. A declaring file has every
//! dotted `pub const` in it added to the **advertised** set — so the moment this
//! file qualifies, the constants below stop being checked and start being the
//! standard they are checked against, and a misspelling at a call site is
//! accepted because it advertises itself. That is the #913 failure, which the
//! gate's own comment records as measured and reverted once already, and
//! `just protocol-check-selftest` now pins it so this file cannot acquire the
//! property quietly.
//!
//! Being outside the advertised set is also just true: these name wires the
//! *Server* answers, and this crate answers nothing.

/// `server.auth` — the handshake, sent by [`crate::ClientConnection::connect`].
pub const SERVER_AUTH: &str = "server.auth";

/// Agent-direct authentication: the first frame on a P2P socket (#3440).
pub const CLIENT_AUTH: &str = "client.auth";

/// `server.agent.list` — every agent the Server knows about.
pub const SERVER_AGENT_LIST: &str = "server.agent.list";

/// `server.session.list` — sessions, optionally scoped to one agent.
pub const SERVER_SESSION_LIST: &str = "server.session.list";

/// `server.project.list` — every Project declaration the Server owns.
pub const SERVER_PROJECT_LIST: &str = "server.project.list";

/// `server.project.get` — one Project declaration by identity.
pub const SERVER_PROJECT_GET: &str = "server.project.get";

/// `server.project.create` — create a new Project declaration.
pub const SERVER_PROJECT_CREATE: &str = "server.project.create";

/// `server.project.update` — update or partially patch a Project declaration.
pub const SERVER_PROJECT_UPDATE: &str = "server.project.update";

/// `server.project.location.create` — create a unified Project Location.
pub const SERVER_PROJECT_LOCATION_CREATE: &str = "server.project.location.create";

/// `server.project.location.update` — update a unified Project Location.
pub const SERVER_PROJECT_LOCATION_UPDATE: &str = "server.project.location.update";

/// `server.project.location.observe` — live observation for a unified Project Location.
pub const SERVER_PROJECT_LOCATION_OBSERVE: &str = "server.project.location.observe";

/// `server.work.list` — list Nession-owned Native Works (#5879).
pub const SERVER_WORK_LIST: &str = "server.work.list";

/// `server.work.get` — read one Nession-owned Native Work (#5879).
pub const SERVER_WORK_GET: &str = "server.work.get";

/// `server.work.create` — create one Nession-owned Native Work (#5879).
pub const SERVER_WORK_CREATE: &str = "server.work.create";

/// `server.work.update` — update one Nession-owned Native Work (#5879).
pub const SERVER_WORK_UPDATE: &str = "server.work.update";

/// `server.work.binding.list` — list pure-reference Work-Session bindings (#5879).
pub const SERVER_WORK_BINDING_LIST: &str = "server.work.binding.list";

/// `server.work.binding.create` — bind a WorkRef to a Smart Session incarnation (#5879).
pub const SERVER_WORK_BINDING_CREATE: &str = "server.work.binding.create";

/// `server.work.binding.update` — update a Work-Session binding (#5879).
pub const SERVER_WORK_BINDING_UPDATE: &str = "server.work.binding.update";

/// `server.work.binding.delete` — unbind a Work-Session binding (#5879).
pub const SERVER_WORK_BINDING_DELETE: &str = "server.work.binding.delete";

/// `server.session.attach` — ask the Server how to reach a session.
pub const SERVER_SESSION_ATTACH: &str = "server.session.attach";

/// `server.session.relay.begin` — start the relay stream after a relay attach.
pub const SERVER_SESSION_RELAY_BEGIN: &str = "server.session.relay.begin";

/// `server.session.relay.ready` — the Server's receipt that the relay's Agent
/// attach was accepted, correlated by the begin request's id.
pub const SERVER_SESSION_RELAY_READY: &str = "server.session.relay.ready";

/// `server.session.create` — create a session on one agent.
pub const SERVER_SESSION_CREATE: &str = "server.session.create";

/// `server.session.kill` — kill one session.
pub const SERVER_SESSION_KILL: &str = "server.session.kill";

/// `server.session.capture` — one Session's Agent-owned snapshot (#4860).
pub const SERVER_SESSION_CAPTURE: &str = "server.session.capture";

/// `server.session.input` — one validated literal input batch (#4860).
pub const SERVER_SESSION_INPUT: &str = "server.session.input";

/// `server.session.metadata.get` — one Session's Agent-owned work context.
pub const SERVER_SESSION_METADATA_GET: &str = "server.session.metadata.get";

/// `server.session.metadata.patch` — partial update with the required
/// incarnation and revision preconditions.
pub const SERVER_SESSION_METADATA_PATCH: &str = "server.session.metadata.patch";

/// `server.info` — Server version, uptime and protocol manifest.
pub const SERVER_INFO: &str = "server.info";

/// `server.mcp.tools.list` — the Server's validated contribution manifest
/// (`#3778`).
pub const SERVER_MCP_TOOLS_LIST: &str = "server.mcp.tools.list";

/// `server.mcp.tool.call` — one authorized Extension-contributed Tool call,
/// routed by the Server to the explicitly named Agent (`#3778`).
pub const SERVER_MCP_TOOL_CALL: &str = "server.mcp.tool.call";

/// `agent.mcp.tool.call` — the same call on a direct Agent connection.
pub const AGENT_MCP_TOOL_CALL: &str = "agent.mcp.tool.call";

/// `server.mcp.skill.get` — one exact verified Skill package from the Server's
/// store, for a standalone host that must publish it locally (`#4768`).
pub const SERVER_MCP_SKILL_GET: &str = "server.mcp.skill.get";

/// `agent.mcp.skill.fetch` — the same package requested from its owning Agent
/// over a direct Agent connection (`#4768`).
pub const AGENT_MCP_SKILL_FETCH: &str = "agent.mcp.skill.fetch";

/// `server.session.capture-preview` — read-only scrollback capture.
pub const SERVER_SESSION_CAPTURE_PREVIEW: &str = "server.session.capture-preview";

/// `server.agent.rename` — set or clear an Agent display name.
pub const SERVER_AGENT_RENAME: &str = "server.agent.rename";

/// `server.agent.delete` — legacy endpoint (fail-closed disabled in #5660).
pub const SERVER_AGENT_DELETE: &str = "server.agent.delete";

/// `server.agent.get` — read one Agent record or its tombstone (#5660).
pub const SERVER_AGENT_GET: &str = "server.agent.get";

/// `server.agent.remove.preview` — inspect removal eligibility and blockers (#5660).
pub const SERVER_AGENT_REMOVE_PREVIEW: &str = "server.agent.remove.preview";

/// `server.agent.remove` — CAS-guarded non-cascading registry removal (#5660).
pub const SERVER_AGENT_REMOVE: &str = "server.agent.remove";

/// `server.agent.reenroll` — explicitly authorize a tombstoned Agent to re-register (#5660).
pub const SERVER_AGENT_REENROLL: &str = "server.agent.reenroll";

/// Server-owned ENV file management (including Agent files routed by Server).
pub const SERVER_ENV_LIST: &str = "server.env.list";
pub const SERVER_ENV_GET: &str = "server.env.get";
pub const SERVER_ENV_WRITE: &str = "server.env.write";
pub const SERVER_ENV_DELETE: &str = "server.env.delete";

/// Server-owned Session Environment Binding (#170): the durable desired
/// selection, its observed materialization, and the two explicit mutations.
pub const SERVER_SESSION_ENV_BINDING_GET: &str = "server.session.env.binding.get";
pub const SERVER_SESSION_ENV_BINDING_SET: &str = "server.session.env.binding.set";
pub const SERVER_SESSION_ENV_BINDING_REAPPLY: &str = "server.session.env.binding.reapply";

// ── The agent-facing wires ──────────────────────────────────────────────────
//
// These are sent on a socket to an **agent**, not to the Server, and they are
// the terminal's traffic rather than a management path — see
// [`crate::p2p`] for why that distinction is load-bearing. They are named here
// for the same reason the server wires are: until this list existed, the only
// place a consumer could get one was `nession_agent`'s own `msg_types`, which
// made a provider's private module the source of a consumer's wire names.

/// `agent.attach` — attach a PTY to a session.
///
/// Sent on **two** transports: a fresh agent socket in P2P mode, and the Server
/// connection in relay mode.
pub const AGENT_ATTACH: &str = "agent.attach";

/// `agent.terminal.input` — keystrokes. One-way: nothing answers them.
pub const AGENT_TERMINAL_INPUT: &str = "agent.terminal.input";

/// `agent.terminal.resize` — a size change. One-way, like input.
pub const AGENT_TERMINAL_RESIZE: &str = "agent.terminal.resize";

/// `agent.terminal.output` — the agent pushing PTY output to a client.
///
/// A **notification**, not an operation: the agent emits it and nothing
/// answers. It is declared in the file that sends it rather than carried by the
/// catalog, which is why it has no sibling entry here for a reply.
pub const AGENT_TERMINAL_OUTPUT: &str = "agent.terminal.output";

/// `agent.terminal.control.acquire` — request the Session ControlLease.
pub const AGENT_TERMINAL_CONTROL_ACQUIRE: &str = "agent.terminal.control.acquire";

/// `agent.terminal.control.changed` — Session ControlLease transition notice.
pub const AGENT_TERMINAL_CONTROL_CHANGED: &str = "agent.terminal.control.changed";

/// `agent.terminal.input.ack` — Agent cursor confirming applied PTY input.
pub const AGENT_TERMINAL_INPUT_ACK: &str = "agent.terminal.input.ack";

/// `agent.terminal.stream.resume` — request contiguous stream replay after seq.
pub const AGENT_TERMINAL_STREAM_RESUME: &str = "agent.terminal.stream.resume";

/// `agent.terminal.reconcile-required` — Agent exception notice for stream drift.
pub const AGENT_TERMINAL_RECONCILE_REQUIRED: &str = "agent.terminal.reconcile-required";

// ── The Agent management wires (`#565`) ─────────────────────────────────────
//
// These are not terminal traffic. They answer for one Agent node's own Session
// state and are reached only through [`crate::AgentConnection`], which carries
// the operator credential an Agent configured for direct management honours.
// The Server is still the normal management path; this exists because a
// standalone MCP host and Server-embedded MCP both need Agent truth when the
// tool names the Agent explicitly.

/// `agent.session.list` — the Agent's real tmux Sessions.
pub const AGENT_SESSION_LIST: &str = "agent.session.list";

/// `agent.session.create` — create a tmux Session on the Agent.
pub const AGENT_SESSION_CREATE: &str = "agent.session.create";

/// `agent.session.kill` — kill a tmux Session on the Agent.
pub const AGENT_SESSION_KILL: &str = "agent.session.kill";

/// `agent.session.capture` — one Session's Agent-owned snapshot (#4860).
pub const AGENT_SESSION_CAPTURE: &str = "agent.session.capture";

/// `agent.session.input` — one validated literal input batch (#4860).
pub const AGENT_SESSION_INPUT: &str = "agent.session.input";

/// `agent.session.metadata.get` — one Agent Session's work context.
pub const AGENT_SESSION_METADATA_GET: &str = "agent.session.metadata.get";

/// `agent.session.metadata.patch` — partial update with the Agent's required
/// incarnation and revision preconditions.
pub const AGENT_SESSION_METADATA_PATCH: &str = "agent.session.metadata.patch";

/// Canonical Server Catalog Library & OCI pull units (#3799, #4887, #4930, #5791).
pub const SERVER_IMAGE_LIBRARY_LIST: &str = "server.image.library.list";
pub const SERVER_IMAGE_LIBRARY_GET: &str = "server.image.library.get";
/// Legacy image registry units superseded by `server.image.library.*` (#5791).
/// Retained only for historical backward compatibility.
pub const SERVER_IMAGE_LIST: &str = "server.image.list";
pub const SERVER_IMAGE_GET: &str = "server.image.get";
pub const SERVER_IMAGE_PULL_RESOLVE: &str = "server.image.pull.resolve";
pub const SERVER_IMAGE_PULL_SUBMIT: &str = "server.image.pull.submit";
pub const SERVER_IMAGE_PULL_GET: &str = "server.image.pull.get";
pub const SERVER_IMAGE_PULL_POLICY_GET: &str = "server.image.pull.policy.get";

/// Agent-wide physical image mount pool & Session virtual mount units (#4887, #4930).
pub const SERVER_AGENT_IMAGE_MOUNT: &str = "server.agent.image.mount";
pub const SERVER_AGENT_IMAGE_UNMOUNT: &str = "server.agent.image.unmount";
pub const SERVER_AGENT_IMAGE_MOUNTS: &str = "server.agent.image.mounts";
pub const SERVER_AGENT_IMAGE_OPERATION: &str = "server.agent.image.operation";
pub const SERVER_SESSION_IMAGE_MOUNT: &str = "server.session.image.mount";
pub const SERVER_SESSION_IMAGE_UNMOUNT: &str = "server.session.image.unmount";
pub const SERVER_SESSION_IMAGE_MOUNTS: &str = "server.session.image.mounts";
pub const AGENT_IMAGE_MOUNT: &str = "agent.image.mount";
pub const AGENT_IMAGE_UNMOUNT: &str = "agent.image.unmount";
pub const AGENT_IMAGE_MOUNTS: &str = "agent.image.mounts";
pub const AGENT_IMAGE_OPERATION: &str = "agent.image.operation";
pub const AGENT_SESSION_IMAGE_MOUNT: &str = "agent.session.image.mount";
pub const AGENT_SESSION_IMAGE_UNMOUNT: &str = "agent.session.image.unmount";
pub const AGENT_SESSION_IMAGE_MOUNTS: &str = "agent.session.image.mounts";

/// Chrome runtime and unified automation wires (#5307, #5309).
pub const CHROME_LIST: &str = "chrome.list";
pub const CHROME_STATUS: &str = "chrome.status";
pub const CHROME_CREATE: &str = "chrome.create";
pub const CHROME_START: &str = "chrome.start";
pub const CHROME_STOP: &str = "chrome.stop";
pub const CHROME_DELETE: &str = "chrome.delete";
pub const CHROME_DISCONNECT: &str = "chrome.disconnect";
pub const CHROME_TABS: &str = "chrome.tabs";
pub const CHROME_TAB_OPEN: &str = "chrome.tab-open";
pub const CHROME_TAB_CLOSE: &str = "chrome.tab-close";
pub const CHROME_TAB_ACTIVATE: &str = "chrome.tab-activate";
pub const CHROME_NAVIGATE: &str = "chrome.navigate";
pub const CHROME_RELOAD: &str = "chrome.reload";
pub const CHROME_BACK: &str = "chrome.back";
pub const CHROME_FORWARD: &str = "chrome.forward";
pub const CHROME_SNAPSHOT: &str = "chrome.snapshot";
pub const CHROME_SCREENSHOT: &str = "chrome.screenshot";
pub const CHROME_CLICK: &str = "chrome.click";
pub const CHROME_TYPE: &str = "chrome.type";
pub const CHROME_PRESS: &str = "chrome.press";
pub const CHROME_SCROLL: &str = "chrome.scroll";
pub const CHROME_SELECT_OPTION: &str = "chrome.select-option";
pub const CHROME_LEASE_ACQUIRE: &str = "chrome.lease-acquire";
pub const CHROME_LEASE_RELEASE: &str = "chrome.lease-release";
pub const CHROME_VIEW_SUBSCRIBE: &str = "chrome.view-subscribe";
pub const CHROME_VIEW_UNSUBSCRIBE: &str = "chrome.view-unsubscribe";
pub const CHROME_VIEW_FRAME: &str = "chrome.view-frame";
pub const CHROME_EVENTS: &str = "chrome.events";

/// Server-owned Timer definition and placement units (#3807).
pub const SERVER_TIMER_CREATE: &str = "server.timer.create";
pub const SERVER_TIMER_GET: &str = "server.timer.get";
pub const SERVER_TIMER_LIST: &str = "server.timer.list";
pub const SERVER_TIMER_UPDATE: &str = "server.timer.update";
pub const SERVER_TIMER_DELETE: &str = "server.timer.delete";
pub const SERVER_TIMER_PAUSE: &str = "server.timer.pause";
pub const SERVER_TIMER_RESUME: &str = "server.timer.resume";
pub const SERVER_TIMER_ASSIGNMENTS: &str = "server.timer.assignments";
pub const SERVER_TIMER_RUNS: &str = "server.timer.runs";
pub const SERVER_TIMER_TRIGGER: &str = "server.timer.trigger";
pub const SERVER_TIMER_CANCEL_RUN: &str = "server.timer.cancel-run";
pub const SERVER_TIMER_KEEP_SESSION: &str = "server.timer.keep-session";
pub const SERVER_TIMER_RUN_TIMELINE: &str = "server.timer.run-timeline";
pub const SERVER_TIMER_RUN_LOG: &str = "server.timer.run-log";

/// Server-owned reusable Worker V1 units (#5770, #5884).
/// Phase 1 intentionally omits Worker deletion over MCP.
pub const SERVER_WORKER_CREATE: &str = "server.worker.create";
pub const SERVER_WORKER_GET: &str = "server.worker.get";
pub const SERVER_WORKER_LIST: &str = "server.worker.list";
pub const SERVER_WORKER_UPDATE: &str = "server.worker.update";
pub const SERVER_WORKER_RUN: &str = "server.worker.run";

/// Server-owned Memory Runtime P2b policy & orchestration units (#5894).
pub const SERVER_MEMORY_CONFIG_GET: &str = "server.memory.config.get";
pub const SERVER_MEMORY_CONFIG_UPDATE: &str = "server.memory.config.update";
pub const SERVER_MEMORY_STATUS: &str = "server.memory.status";
pub const SERVER_MEMORY_SEARCH: &str = "server.memory.search";
pub const SERVER_MEMORY_RETRIEVE: &str = "server.memory.retrieve";
pub const SERVER_MEMORY_RECORD_STAGE: &str = "server.memory.record.stage";
pub const SERVER_MEMORY_RECORD_PROMOTE: &str = "server.memory.record.promote";
pub const SERVER_MEMORY_RECORD_RESOLVE: &str = "server.memory.record.resolve";
pub const SERVER_MEMORY_RECORD_RETRACT: &str = "server.memory.record.retract";

/// Unified Coding Agent Protocol P0 units (#5710).
pub const AGENT_CODING_AGENT_PROVIDERS: &str = "agent.coding-agent.providers";
pub const AGENT_CODING_AGENT_STATUS: &str = "agent.coding-agent.status";
pub const AGENT_CODING_AGENT_CONVERSATIONS: &str = "agent.coding-agent.conversations";
pub const AGENT_CODING_AGENT_MESSAGES: &str = "agent.coding-agent.messages";
pub const AGENT_CODING_AGENT_CHANGES: &str = "agent.coding-agent.changes";
pub const AGENT_CODING_AGENT_PERMISSIONS: &str = "agent.coding-agent.permissions";
pub const AGENT_CODING_AGENT_ENTER: &str = "agent.coding-agent.enter";
pub const AGENT_CODING_AGENT_SUBMIT: &str = "agent.coding-agent.submit";
pub const AGENT_CODING_AGENT_CANCEL: &str = "agent.coding-agent.cancel";
pub const AGENT_CODING_AGENT_EXIT: &str = "agent.coding-agent.exit";
pub const AGENT_CODING_AGENT_PERMISSION_RESPOND: &str = "agent.coding-agent.permission.respond";
pub const AGENT_CODING_AGENT_RECEIPT: &str = "agent.coding-agent.receipt";
pub const AGENT_CODING_AGENT_EVENTS_SUBSCRIBE: &str = "agent.coding-agent.events.subscribe";
