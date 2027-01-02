//! Server's canonical protocol route declaration and derived policy/manifest.
use super::{ConnectionHandler, HandlerAction, ProtocolMessage, Value};
use crate::protocol::server_routes;
use crate::server::execution::ExecutionPolicy::{Inline, Key, Ordered, Query};
use crate::server::execution::ResourceKey;

// ── The Protocol Units this server serves ──
//
// One invocation, three artefacts: `server_descriptors()` (the manifest's
// half), `SERVER_WIRES` (what the message loop tests) and `dispatch_server()`
// (the routing half). A unit cannot be advertised without a handler, or handled
// without being advertised, because there is one list.
//
// The ids are the *operations*, not the wire types. Where an operation has a
// provider on each side — `session.create` is served by this server for a
// browser and by the agent for this server — both declare the same id and each
// declares its own wire projection, which is exactly the model: one contract,
// several providers, `ContractSupport.wire` carrying the difference.

/// The session a payload names by its parts, as the registry names it.
///
/// `server.session.create` is the unit that does this: it takes an `agent_id`
/// and a `name` and joins them, because the session does not exist yet and
/// there is no id to take. The join is written as the registry writes it
/// (`{agent_id}:{name}`), which is what makes it the *same key* as
/// [`session_by_id`] produces for the same session — the property the key lane
/// exists for, and the one its test pins.
pub(super) fn session_by_parts(payload: &Value) -> ResourceKey {
    let agent_id = payload
        .get("agent_id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let name = payload
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    ResourceKey::Session(format!("{agent_id}:{name}"))
}

/// The session a payload names by its joined id, as the registry names it.
///
/// `server.session.kill` and the two `session.env.*` units take the `session_id`
/// the registry hands out, which is already `agent_id:session_name`.
///
/// A payload with neither part in it produces the empty key rather than an
/// error, and that is deliberate: the frame is still dispatched, still counted,
/// and still answered — with the refusal its handler has always produced —
/// while a classifier that refused to produce a key would have to decide what
/// lane a malformed mutation runs on, and there is no honest answer to that.
/// Every such frame shares one queue, which is a queue of frames that are about
/// to be refused.
pub(super) fn session_by_id(payload: &Value) -> ResourceKey {
    ResourceKey::Session(
        payload
            .get("session_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    )
}

/// The env file a payload names, qualified by the side of the fleet it lives on.
///
/// `source` decides the spelling, because an agent's `staging.env` and the
/// Server's `staging.env` are two files with one name: a key that ignored the
/// source would serialise two unrelated writes, and the variant would be
/// carrying half of what it says it carries.
pub(super) fn env_file_key(payload: &Value) -> ResourceKey {
    let name = payload
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let agent_source = payload.get("source").and_then(Value::as_str) == Some("agent");
    if agent_source {
        let agent_id = payload
            .get("agent_id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        ResourceKey::Env(format!("{agent_id}:{name}"))
    } else {
        ResourceKey::Env(name.to_string())
    }
}

/// The Project a payload names by its Server-minted identity (#3021).
///
/// Update and delete both address one stored declaration, so they share this
/// key and are serialised against each other. Create mints a new identity and
/// therefore takes no existing resource's queue.
pub(super) fn project_by_id(payload: &Value) -> ResourceKey {
    ResourceKey::Project(
        payload
            .get("project_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    )
}

/// The Server-owned Timer a payload names by its `timer_id` (#3807).
pub(super) fn timer_by_id(payload: &Value) -> ResourceKey {
    ResourceKey::Timer(
        payload
            .get("timer_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    )
}

/// The Native Work a payload names by its Server-minted `work_id` (#2541).
pub(super) fn work_by_id(payload: &Value) -> ResourceKey {
    ResourceKey::Work(
        payload
            .get("work_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    )
}

/// The Server-owned Worker a payload names by its `worker_id` (#5770).
pub(super) fn worker_by_id(payload: &Value) -> ResourceKey {
    ResourceKey::Worker(
        payload
            .get("worker_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    )
}

/// The Server-managed AGY account a payload names by its `account_id` (#5835).
pub(super) fn agy_account_by_id(payload: &Value) -> ResourceKey {
    ResourceKey::AgyAccount(
        payload
            .get("account_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    )
}

/// The Agent host targeted by an AGY login/sync/activate mutation (#5835).
pub(super) fn agy_agent_by_id(payload: &Value) -> ResourceKey {
    ResourceKey::AgyAgent(
        payload
            .get("agent_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    )
}

/// The Project whose opt-in Memory policy is updated (#5894).
pub(super) fn memory_project_by_id(payload: &Value) -> ResourceKey {
    ResourceKey::MemoryProject(
        payload
            .get("project_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    )
}

/// The Agent targeted by a curated Memory record mutation (#5894).
pub(super) fn memory_agent_by_id(payload: &Value) -> ResourceKey {
    ResourceKey::MemoryAgent(
        payload
            .get("agent_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    )
}

/// The Work–Session binding a payload names by `binding_id` (#2541).
pub(super) fn work_binding_by_id(payload: &Value) -> ResourceKey {
    ResourceKey::WorkBinding(
        payload
            .get("binding_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    )
}

/// Serialise concurrent binding creates targeting the same canonical WorkRef (#2541).
pub(super) fn work_binding_ref_key(payload: &Value) -> ResourceKey {
    let kind = payload
        .get("work_ref_kind")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let key = payload
        .get("work_ref_key")
        .and_then(Value::as_str)
        .unwrap_or_default();
    ResourceKey::WorkBinding(format!("{kind}:{key}"))
}
server_routes!(handler, msg, payload;
    "server.agent.register" => "server.agent.register" => 1 => Ordered => handler.handle_agent_register(msg).await,
    // `control.heartbeat` is deliberately **not** an arm here. It is a control
    // message, not an operation: nothing answers it (the agent used to read an
    // acknowledgement on a wire of its own, and that is gone because control
    // has no acknowledgement), and an arm would put it in the manifest as a
    // unit the server offers. It is handled in `handle_protocol_message`, ahead
    // of the relay path — see the match there for why the position matters.
    "server.agent.session-update" => "server.agent.session-update" => 1 => Inline => handler.handle_agent_session_update(msg).await,
    // Activity is its own unit, not an update field: it must not stamp
    // `last_activity`, and a level has its own incarnation/epoch/generation
    // fence (#3804).
    "server.agent.session-activity" => "server.agent.session-activity" => 1 => Inline => handler.handle_agent_session_activity(msg).await,
    "server.agent.session-env-binding" => "server.agent.session-env-binding" => 1 => Inline => handler.handle_agent_session_env_binding(msg).await,
    "server.agent.command-response" => "server.agent.command-response" => 1 => Inline => handler.handle_agent_command_response(msg).await,
    "server.agent.git-invalidated" => "server.agent.git-invalidated" => 1 => Inline => handler.handle_agent_git_invalidated(msg).await,
    "server.agent.terminal-resize" => "server.agent.terminal-resize" => 1 => Inline => handler.handle_agent_terminal_resize(msg).await,
    "server.agent.address-update" => "server.agent.address-update" => 1 => Inline => handler.handle_agent_address_update(msg).await,
    "server.auth" => "server.auth" => 1 => Ordered => handler.handle_client_auth(msg).await,
    "server.agent.list" => "server.agent.list" => 1 => Query => handler.handle_client_agents_list(msg).await,
    "server.session.list" => "server.session.list" => 1 => Query => handler.handle_client_sessions_list(msg).await,
    // Canonical Session Event System & Attention Projection (#5581, #5658).
    "server.session.event.publish" => "server.session.event.publish" => 1 => Inline => handler.handle_agent_session_event_publish(msg).await,
    "server.session.event.list" => "server.session.event.list" => 1 => Query => handler.handle_client_session_event_list(msg).await,
    "server.session.event.subscribe" => "server.session.event.subscribe" => 1 => Ordered => handler.handle_client_session_event_subscribe(msg).await,
    "server.session.event.ack" => "server.session.event.ack" => 1 => Ordered => handler.handle_client_session_event_ack(msg).await,
    "server.session.attention.act" => "server.session.attention.act" => 1 => Key(session_by_id(payload)) => handler.handle_client_session_attention_act(msg).await,
    // Explicit-Agent, read-only directory navigation (#4869). It addresses
    // one Agent by id and never resolves a Session, the Server host or a
    // fallback Agent. The result is immediate child directories only and
    // bounded by the unit's contract.
    "server.agent.directory.list" => "server.agent.directory.list" => 1 => Query => handler.handle_client_agent_directory_list(msg).await,
    // Read-only and Agent-scoped (#2514): it observes the Panes of one
    // Session on that Session's Agent and never enumerates the host.
    "server.session.processes" => "server.session.processes" => 1 => Query => handler.handle_client_session_processes(msg).await,
    // Sandbox context capability (#3124). Reads observe the Agent's active
    // Pane; Enter/Return/Focus are session-serialized mutations. Generation
    // and Enter idempotency are owned by the Agent, which alone can prove the
    // Pane and execution identity.
    "server.session.sandbox.context" => "server.session.sandbox.context" => 1 => Query => handler.handle_client_session_sandbox_context(msg).await,
    "server.session.sandbox.preflight" => "server.session.sandbox.preflight" => 1 => Query => handler.handle_client_session_sandbox_preflight(msg).await,
    // Explicit one-Agent cache preparation (#3796). It is a Session-scoped
    // mutation: an observation read never downloads, and a second prepare
    // queues behind the same Session rather than racing it.
    "server.session.sandbox.image-prepare" => "server.session.sandbox.image-prepare" => 1 => Key(session_by_id(payload)) => handler.handle_client_session_sandbox_image_prepare(msg).await,
    "server.session.sandbox.enter" => "server.session.sandbox.enter" => 1 => Key(session_by_id(payload)) => handler.handle_client_session_sandbox_enter(msg).await,
    "server.session.sandbox.return-to-native" => "server.session.sandbox.return-to-native" => 1 => Key(session_by_id(payload)) => handler.handle_client_session_sandbox_return(msg).await,
    "server.session.sandbox.focus" => "server.session.sandbox.focus" => 1 => Key(session_by_id(payload)) => handler.handle_client_session_sandbox_focus(msg).await,
    // Agent-owned managed Workspace resources (#3407). The Agent owns the
    // registry and the bytes; the Server authorizes the Session target and
    // relays. Mutations serialize with the Session's other mutations.
    "server.workspace.list" => "server.workspace.list" => 1 => Query => handler.handle_client_workspace_list(msg).await,
    "server.workspace.create" => "server.workspace.create" => 1 => Key(session_by_id(payload)) => handler.handle_client_workspace_create(msg).await,
    "server.workspace.delete" => "server.workspace.delete" => 1 => Key(session_by_id(payload)) => handler.handle_client_workspace_delete(msg).await,
    "server.session.attach" => "server.session.attach" => 1 => Ordered => handler.handle_client_session_attach(msg).await,
    "server.session.relay.begin" => "server.session.relay.begin" => 1 => Ordered => handler.handle_client_session_relay_begin(msg).await,
    // `server.session.relay.end` is intercepted by the relay function
    // (`relay_bidirectional_via_channel`) and never reaches the dispatcher
    // during active relay. It is declared here anyway, because the Server does
    // serve it — the relay loop is the handler — and a manifest that omitted it
    // would understate what this peer answers. `Ordered`, because it is the
    // other half of the mode transition: leaving relay mode must be as
    // deterministic as entering it.
    "server.session.relay.end" => "server.session.relay.end" => 1 => Ordered => Ok(HandlerAction::Reply(None)),
    // The keyed mutations (`#961-E`). Each carries the resource it mutates,
    // read from its own payload: the session ones by the session they name, the
    // env ones by the file. Create and kill name one session two ways and must
    // land on one key — see `session_by_parts` / `session_by_id`.
    "server.session.create" => "server.session.create" => 1 => Key(session_by_parts(payload)) => handler.handle_client_session_create(msg).await,
    "server.session.create" => "server.session.create" => 2 => Key(session_by_parts(payload)) => handler.handle_client_scoped_session_create(msg).await,
    "server.session.kill" => "server.session.kill" => 1 => Key(session_by_id(payload)) => handler.handle_client_session_kill(msg).await,
    // Agent-owned observation and input (#4860). Capture is a read: it never
    // attaches, resizes or takes the ControlLease, so it runs on the query
    // lane. Input is a mutation of the Session's existing writer and shares
    // the session's keyed lane with every other mutation.
    "server.session.capture" => "server.session.capture" => 1 => Query => handler.handle_client_session_capture(msg).await,
    "server.session.input" => "server.session.input" => 1 => Key(session_by_id(payload)) => handler.handle_client_session_input(msg).await,
    // Session-owned metadata (#2789). Both name one session by the same
    // `session_id` the rest of the Session family uses, so they share its key.
    "server.session.metadata.get" => "server.session.metadata.get" => 1 => Key(session_by_id(payload)) => handler.handle_client_session_metadata_get(msg).await,
    "server.session.metadata.update" => "server.session.metadata.update" => 1 => Key(session_by_id(payload)) => handler.handle_client_session_metadata_update(msg).await,
    "server.session.metadata.patch" => "server.session.metadata.patch" => 1 => Key(session_by_id(payload)) => handler.handle_client_session_metadata_patch(msg).await,
    // The Server-owned Session→Project membership (#3082). One unit replaces
    // the whole membership: `project_id: null` removes it.
    "server.session.project.set" => "server.session.project.set" => 1 => Key(session_by_id(payload)) => handler.handle_client_session_project_set(msg).await,
    "server.session.capture-preview" => "server.session.capture-preview" => 1 => Query => handler.handle_client_session_capture_preview(msg).await,
    "server.env.list" => "server.env.list" => 1 => Query => handler.handle_client_env_list(msg).await,
    "server.env.get" => "server.env.get" => 1 => Query => handler.handle_client_env_get(msg).await,
    "server.env.write" => "server.env.write" => 1 => Key(env_file_key(payload)) => handler.handle_client_env_write(msg).await,
    "server.env.delete" => "server.env.delete" => 1 => Key(env_file_key(payload)) => handler.handle_client_env_delete(msg).await,
    "server.session.env.apply" => "server.session.env.apply" => 1 => Key(session_by_id(payload)) => handler.handle_client_session_env_apply(msg).await,
    "server.session.env.unset" => "server.session.env.unset" => 1 => Key(session_by_id(payload)) => handler.handle_client_session_env_unset(msg).await,
    "server.session.env.active" => "server.session.env.active" => 1 => Query => handler.handle_client_session_env_active(msg).await,
    "server.session.env.query" => "server.session.env.query" => 1 => Query => handler.handle_client_session_env_query(msg).await,
    // The canonical Session Environment Binding units (#170). Set and reapply
    // are whole-binding replacements, so they take the session's key lane; get
    // is a query and never competes with a materialization.
    "server.session.env.binding.get" => "server.session.env.binding.get" => 1 => Query => handler.handle_client_session_env_binding_get(msg).await,
    "server.session.env.binding.set" => "server.session.env.binding.set" => 1 => Key(session_by_id(payload)) => handler.handle_client_session_env_binding_set(msg).await,
    "server.session.env.binding.reapply" => "server.session.env.binding.reapply" => 1 => Key(session_by_id(payload)) => handler.handle_client_session_env_binding_reapply(msg).await,
    // The value-free effective-environment observation (#4711). A query: it
    // reads what the owning Agent last materialized and never mutates.
    "server.session.env.effective.get" => "server.session.env.effective.get" => 1 => Query => handler.handle_client_session_env_effective_get(msg).await,
    "server.info" => "server.info" => 1 => Query => handler.handle_client_server_info(msg).await,
    // The Server's own MCP endpoint metadata (#3600). A query: it reports the
    // configuration mounted at startup and mutates nothing. It exists because
    // a Claude client must resolve "is `/mcp` really on, and at which path?"
    // from the host rather than invent a port or assume the default.
    "server.mcp.endpoint" => "server.mcp.endpoint" => 1 => Query => handler.handle_client_mcp_endpoint(msg).await,
    // Extension-contributed MCP Tool discovery and routing (#3778). `list`
    // answers the validated merged manifest; `call` authorizes the named Agent
    // against its own manifest and brokers one call. Neither is a new
    // management plane: the Agent remains the execution authority.
    "server.mcp.tools.list" => "server.mcp.tools.list" => 1 => Query => handler.handle_client_mcp_tools_list(msg).await,
    "server.mcp.tool.call" => "server.mcp.tool.call" => 1 => Query => handler.handle_client_mcp_tool_call(msg).await,
    // One exact verified capability Skill package for a standalone host (#4768).
    // The Server answers from bytes it verified against the caller's identity, or
    // fetches them from an advertising Agent and verifies before answering.
    "server.mcp.skill.get" => "server.mcp.skill.get" => 1 => Query => handler.handle_client_mcp_skill_get(msg).await,
    "server.agent.rename" => "server.agent.rename" => 1 => Inline => handler.handle_client_agent_rename(msg).await,
    "server.agent.delete" => "server.agent.delete" => 1 => Inline => handler.handle_client_agent_delete(msg).await,
    "server.agent.get" => "server.agent.get" => 1 => Query => handler.handle_client_agent_get(msg).await,
    "server.agent.remove.preview" => "server.agent.remove.preview" => 1 => Query => handler.handle_client_agent_remove_preview(msg).await,
    "server.agent.remove" => "server.agent.remove" => 1 => Inline => handler.handle_client_agent_remove(msg).await,
    "server.agent.reenroll" => "server.agent.reenroll" => 1 => Inline => handler.handle_client_agent_reenroll(msg).await,
    "server.commands.list" => "server.commands.list" => 1 => Query => handler.handle_client_commands_list(msg).await,
    "server.commands.add" => "server.commands.add" => 1 => Inline => handler.handle_client_commands_add(msg).await,
    "server.commands.remove" => "server.commands.remove" => 1 => Inline => handler.handle_client_commands_remove(msg).await,
    "server.commands.update" => "server.commands.update" => 1 => Inline => handler.handle_client_commands_update(msg).await,
    // First-class Project declarations (#3021). Reads are independent of
    // Session/Agent selection; the two units that address an existing
    // declaration share its key lane so concurrent edits of one Project are
    // ordered, while create mints a new identity and needs no existing key.
    "server.project.list" => "server.project.list" => 1 => Query => handler.handle_client_project_list(msg).await,
    "server.project.get" => "server.project.get" => 1 => Query => handler.handle_client_project_get(msg).await,
    "server.project.create" => "server.project.create" => 1 => Inline => handler.handle_client_project_create(msg).await,
    "server.project.update" => "server.project.update" => 1 => Key(project_by_id(payload)) => handler.handle_client_project_update(msg).await,
    "server.project.delete" => "server.project.delete" => 1 => Key(project_by_id(payload)) => handler.handle_client_project_delete(msg).await,
    // Unified Project Location & Git Worktree Isolation (#5787).
    "server.project.location.list" => "server.project.location.list" => 1 => Query => handler.handle_client_project_location_list(msg).await,
    "server.project.location.get" => "server.project.location.get" => 1 => Query => handler.handle_client_project_location_get(msg).await,
    "server.project.location.create" => "server.project.location.create" => 1 => Key(project_by_id(payload)) => handler.handle_client_project_location_create(msg).await,
    "server.project.location.update" => "server.project.location.update" => 1 => Key(project_by_id(payload)) => handler.handle_client_project_location_update(msg).await,
    "server.project.location.delete" => "server.project.location.delete" => 1 => Key(project_by_id(payload)) => handler.handle_client_project_location_delete(msg).await,
    "server.project.location.observe" => "server.project.location.observe" => 1 => Query => handler.handle_client_project_location_observe(msg).await,
    "server.project.location.worktree.list" => "server.project.location.worktree.list" => 1 => Query => handler.handle_client_project_location_worktree_list(msg).await,
    "server.project.location.worktree.create" => "server.project.location.worktree.create" => 1 => Key(project_by_id(payload)) => handler.handle_client_project_location_worktree_create(msg).await,
    "server.project.location.worktree.remove" => "server.project.location.worktree.remove" => 1 => Key(project_by_id(payload)) => handler.handle_client_project_location_worktree_remove(msg).await,
    // Work V1 (#2541): pure-reference Native Works and M:N Session bindings.
    "server.work.list" => "server.work.list" => 1 => Query => handler.handle_client_work_list(msg).await,
    "server.work.get" => "server.work.get" => 1 => Query => handler.handle_client_work_get(msg).await,
    "server.work.create" => "server.work.create" => 1 => Inline => handler.handle_client_work_create(msg).await,
    "server.work.update" => "server.work.update" => 1 => Key(work_by_id(payload)) => handler.handle_client_work_update(msg).await,
    "server.work.delete" => "server.work.delete" => 1 => Key(work_by_id(payload)) => handler.handle_client_work_delete(msg).await,
    "server.work.binding.list" => "server.work.binding.list" => 1 => Query => handler.handle_client_work_binding_list(msg).await,
    "server.work.binding.create" => "server.work.binding.create" => 1 => Key(work_binding_ref_key(payload)) => handler.handle_client_work_binding_create(msg).await,
    "server.work.binding.update" => "server.work.binding.update" => 1 => Key(work_binding_by_id(payload)) => handler.handle_client_work_binding_update(msg).await,
    "server.work.binding.delete" => "server.work.binding.delete" => 1 => Key(work_binding_by_id(payload)) => handler.handle_client_work_binding_delete(msg).await,
    // Server-owned Timer definitions, placement, CAS and observed state (#3807).
    "server.timer.create" => "server.timer.create" => 1 => Inline => handler.handle_client_timer_create(msg).await,
    "server.timer.get" => "server.timer.get" => 1 => Query => handler.handle_client_timer_get(msg).await,
    "server.timer.list" => "server.timer.list" => 1 => Query => handler.handle_client_timer_list(msg).await,
    "server.timer.update" => "server.timer.update" => 1 => Key(timer_by_id(payload)) => handler.handle_client_timer_update(msg).await,
    "server.timer.delete" => "server.timer.delete" => 1 => Key(timer_by_id(payload)) => handler.handle_client_timer_delete(msg).await,
    "server.timer.pause" => "server.timer.pause" => 1 => Key(timer_by_id(payload)) => handler.handle_client_timer_pause(msg).await,
    "server.timer.resume" => "server.timer.resume" => 1 => Key(timer_by_id(payload)) => handler.handle_client_timer_resume(msg).await,
    "server.timer.assignments" => "server.timer.assignments" => 1 => Query => handler.handle_client_timer_assignments(msg).await,
    "server.timer.runs" => "server.timer.runs" => 1 => Query => handler.handle_client_timer_runs(msg).await,
    "server.timer.trigger" => "server.timer.trigger" => 1 => Key(timer_by_id(payload)) => handler.handle_client_timer_trigger(msg).await,
    "server.timer.cancel-run" => "server.timer.cancel-run" => 1 => Key(timer_by_id(payload)) => handler.handle_client_timer_cancel_run(msg).await,
    "server.timer.keep-session" => "server.timer.keep-session" => 1 => Key(timer_by_id(payload)) => handler.handle_client_timer_keep_session(msg).await,
    "server.timer.run-timeline" => "server.timer.run-timeline" => 1 => Query => handler.handle_client_timer_run_timeline(msg).await,
    "server.timer.run-log" => "server.timer.run-log" => 1 => Query => handler.handle_client_timer_run_log(msg).await,
    "server.agent.timer-observed" => "server.agent.timer-observed" => 1 => Inline => handler.handle_agent_timer_observed(msg).await,
    "server.agent.timer-runs" => "server.agent.timer-runs" => 1 => Inline => handler.handle_agent_timer_runs(msg).await,
    // Server-owned reusable Worker V1 templates (#5770).
    "server.worker.create" => "server.worker.create" => 1 => Inline => handler.handle_client_worker_create(msg).await,
    "server.worker.get" => "server.worker.get" => 1 => Query => handler.handle_client_worker_get(msg).await,
    "server.worker.list" => "server.worker.list" => 1 => Query => handler.handle_client_worker_list(msg).await,
    "server.worker.update" => "server.worker.update" => 1 => Key(worker_by_id(payload)) => handler.handle_client_worker_update(msg).await,
    "server.worker.delete" => "server.worker.delete" => 1 => Key(worker_by_id(payload)) => handler.handle_client_worker_delete(msg).await,
    "server.worker.run" => "server.worker.run" => 1 => Key(worker_by_id(payload)) => handler.handle_client_worker_run(msg).await,
    // Global image manager (#3022). Build is a bounded worker on the
    // connection's inline lane; reads are queries; a grant is a small write.
    "server.image.build" => "server.image.build" => 1 => Inline => handler.handle_client_image_build(msg).await,
    // Legacy image registry reads (superseded by `server.image.library.*`, #5791).
    // Retained only for historical backward compatibility with older clients.
    "server.image.list" => "server.image.list" => 1 => Query => handler.handle_client_image_list(msg).await,
    "server.image.get" => "server.image.get" => 1 => Query => handler.handle_client_image_get(msg).await,
    // Server Catalog Library and mutable Tag lifecycle (#3799, #5791). Reads are
    // queries; Tag mutations are small CAS-guarded catalog writes.
    "server.image.library.get" => "server.image.library.get" => 1 => Query => handler.handle_client_image_library_get(msg).await,
    "server.image.library.list" => "server.image.library.list" => 1 => Query => handler.handle_client_image_library_list(msg).await,
    "server.image.impact.get" => "server.image.impact.get" => 1 => Query => handler.handle_client_image_impact_get(msg).await,
    "server.image.tag.set" => "server.image.tag.set" => 1 => Inline => handler.handle_client_image_tag_set(msg).await,
    "server.image.tag.remove" => "server.image.tag.remove" => 1 => Inline => handler.handle_client_image_tag_remove(msg).await,
    // Asynchronous durable build lifecycle (#3334). Submit/cancel/retry are
    // small writes to the durable build directory; get/list read it.
    "server.image.build.submit" => "server.image.build.submit" => 1 => Inline => handler.handle_client_image_build_submit(msg).await,
    "server.image.build.get" => "server.image.build.get" => 1 => Query => handler.handle_client_image_build_get(msg).await,
    "server.image.build.list" => "server.image.build.list" => 1 => Query => handler.handle_client_image_build_list(msg).await,
    "server.image.build.cancel" => "server.image.build.cancel" => 1 => Inline => handler.handle_client_image_build_cancel(msg).await,
    "server.image.build.retry" => "server.image.build.retry" => 1 => Inline => handler.handle_client_image_build_retry(msg).await,
    // OCI Distribution Registry Pull (#4887). Resolve and get are queries;
    // submit validates CAS tag expectation and starts a bounded pull task.
    "server.image.pull.resolve" => "server.image.pull.resolve" => 1 => Query => handler.handle_client_image_pull_resolve(msg).await,
    "server.image.pull.submit" => "server.image.pull.submit" => 1 => Inline => handler.handle_client_image_pull_submit(msg).await,
    "server.image.pull.get" => "server.image.pull.get" => 1 => Query => handler.handle_client_image_pull_get(msg).await,
    "server.image.pull.policy.get" => "server.image.pull.policy.get" => 1 => Query => handler.handle_client_image_pull_policy_get(msg).await,
    // Session-scoped EROFS Image mounts & usage observation (#4887, #4930).
    "server.session.image.mount" => "server.session.image.mount" => 1 => Key(session_by_id(payload)) => handler.handle_client_session_image_mount(msg).await,
    "server.session.image.unmount" => "server.session.image.unmount" => 1 => Key(session_by_id(payload)) => handler.handle_client_session_image_unmount(msg).await,
    "server.session.image.mounts" => "server.session.image.mounts" => 1 => Query => handler.handle_client_session_image_mounts(msg).await,
    // Agent-wide physical image mount pool & durable bindings (#4930).
    "server.agent.image.mount" => "server.agent.image.mount" => 1 => Inline => handler.handle_client_agent_image_mount(msg).await,
    "server.agent.image.unmount" => "server.agent.image.unmount" => 1 => Inline => handler.handle_client_agent_image_unmount(msg).await,
    "server.agent.image.mounts" => "server.agent.image.mounts" => 1 => Query => handler.handle_client_agent_image_mounts(msg).await,
    "server.agent.image.operation" => "server.agent.image.operation" => 1 => Query => handler.handle_client_agent_image_operation(msg).await,
    // Unified OpenTelemetry Telemetry Capability (#4851).
    "server.telemetry.status" => "server.telemetry.status" => 1 => Query => handler.handle_client_telemetry_status(msg).await,
    "server.telemetry.config.get" => "server.telemetry.config.get" => 1 => Query => handler.handle_client_telemetry_config_get(msg).await,
    "server.telemetry.config.update" => "server.telemetry.config.update" => 1 => Inline => handler.handle_client_telemetry_config_update(msg).await,
    "server.telemetry.preview" => "server.telemetry.preview" => 1 => Query => handler.handle_client_telemetry_preview(msg).await,
    "server.telemetry.test-destination" => "server.telemetry.test-destination" => 1 => Inline => handler.handle_client_telemetry_test_destination(msg).await,
    "server.telemetry.snapshot" => "server.telemetry.snapshot" => 1 => Query => handler.handle_client_telemetry_snapshot(msg).await,
    "server.telemetry.history" => "server.telemetry.history" => 1 => Query => handler.handle_client_telemetry_history(msg).await,
    // Non-project, user-level Skills Management (#3251).
    "server.skills.adapters" => "server.skills.adapters" => 1 => Query => handler.handle_client_skills_adapters(msg).await,
    "server.skills.list" => "server.skills.list" => 1 => Query => handler.handle_client_skills_list(msg).await,
    "server.skills.get" => "server.skills.get" => 1 => Query => handler.handle_client_skills_get(msg).await,
    "server.skills.install" => "server.skills.install" => 1 => Key(session_by_id(payload)) => handler.handle_client_skills_install(msg).await,
    "server.skills.update" => "server.skills.update" => 1 => Key(session_by_id(payload)) => handler.handle_client_skills_update(msg).await,
    "server.skills.remove" => "server.skills.remove" => 1 => Key(session_by_id(payload)) => handler.handle_client_skills_remove(msg).await,
    "server.skills.files-list" => "server.skills.files-list" => 1 => Query => handler.handle_client_skills_files_list(msg).await,
    "server.skills.file-read" => "server.skills.file-read" => 1 => Query => handler.handle_client_skills_file_read(msg).await,
    "server.skills.share-preview" => "server.skills.share-preview" => 1 => Query => handler.handle_client_skills_share_preview(msg).await,
    "server.skills.share-apply" => "server.skills.share-apply" => 1 => Key(session_by_id(payload)) => handler.handle_client_skills_share_apply(msg).await,
    "server.skills.share-remove" => "server.skills.share-remove" => 1 => Key(session_by_id(payload)) => handler.handle_client_skills_share_remove(msg).await,
    "server.skills.share-resync" => "server.skills.share-resync" => 1 => Key(session_by_id(payload)) => handler.handle_client_skills_share_resync(msg).await,
    // Non-project, user-level MCP Configuration Management (#3251).
    "server.mcp-config.adapters" => "server.mcp-config.adapters" => 1 => Query => handler.handle_client_mcp_config_adapters(msg).await,
    "server.mcp-config.list" => "server.mcp-config.list" => 1 => Query => handler.handle_client_mcp_config_list(msg).await,
    "server.mcp-config.get" => "server.mcp-config.get" => 1 => Query => handler.handle_client_mcp_config_get(msg).await,
    "server.mcp-config.create" => "server.mcp-config.create" => 1 => Key(session_by_id(payload)) => handler.handle_client_mcp_config_create(msg).await,
    "server.mcp-config.update" => "server.mcp-config.update" => 1 => Key(session_by_id(payload)) => handler.handle_client_mcp_config_update(msg).await,
    "server.mcp-config.remove" => "server.mcp-config.remove" => 1 => Key(session_by_id(payload)) => handler.handle_client_mcp_config_remove(msg).await,
    "server.mcp-config.share-preview" => "server.mcp-config.share-preview" => 1 => Query => handler.handle_client_mcp_config_share_preview(msg).await,
    "server.mcp-config.share-apply" => "server.mcp-config.share-apply" => 1 => Key(session_by_id(payload)) => handler.handle_client_mcp_config_share_apply(msg).await,
    "server.mcp-config.share-remove" => "server.mcp-config.share-remove" => 1 => Key(session_by_id(payload)) => handler.handle_client_mcp_config_share_remove(msg).await,
    "server.mcp-config.share-resync" => "server.mcp-config.share-resync" => 1 => Key(session_by_id(payload)) => handler.handle_client_mcp_config_share_resync(msg).await,
    // Server-managed AGY multi-account library, managed login, host sync & activation (#5835).
    "server.agy-account.list" => "server.agy-account.list" => 1 => Query => handler.handle_client_agy_account_list(msg).await,
    "server.agy-account.login-start" => "server.agy-account.login-start" => 1 => Key(agy_agent_by_id(payload)) => handler.handle_client_agy_account_login_start(msg).await,
    "server.agy-account.login-complete" => "server.agy-account.login-complete" => 1 => Inline => handler.handle_client_agy_account_login_complete(msg).await,
    "server.agy-account.login-cancel" => "server.agy-account.login-cancel" => 1 => Inline => handler.handle_client_agy_account_login_cancel(msg).await,
    "server.agy-account.sync-from-agent" => "server.agy-account.sync-from-agent" => 1 => Key(agy_agent_by_id(payload)) => handler.handle_client_agy_account_sync_from_agent(msg).await,
    "server.agy-account.activate" => "server.agy-account.activate" => 1 => Key(agy_agent_by_id(payload)) => handler.handle_client_agy_account_activate(msg).await,
    "server.agy-account.update-alias" => "server.agy-account.update-alias" => 1 => Key(agy_account_by_id(payload)) => handler.handle_client_agy_account_update_alias(msg).await,
    "server.agy-account.delete" => "server.agy-account.delete" => 1 => Key(agy_account_by_id(payload)) => handler.handle_client_agy_account_delete(msg).await,
    // Memory Runtime P2b policy/catalog & cross-node orchestration (#5894).
    "server.memory.config.get" => "server.memory.config.get" => 1 => Query => handler.handle_client_memory_config_get(msg).await,
    "server.memory.config.update" => "server.memory.config.update" => 1 => Key(memory_project_by_id(payload)) => handler.handle_client_memory_config_update(msg).await,
    "server.memory.status" => "server.memory.status" => 1 => Query => handler.handle_client_memory_status(msg).await,
    "server.memory.search" => "server.memory.search" => 1 => Query => handler.handle_client_memory_search(msg).await,
    "server.memory.retrieve" => "server.memory.retrieve" => 1 => Query => handler.handle_client_memory_retrieve(msg).await,
    "server.memory.record.stage" => "server.memory.record.stage" => 1 => Key(memory_agent_by_id(payload)) => handler.handle_client_memory_record_stage(msg).await,
    "server.memory.record.promote" => "server.memory.record.promote" => 1 => Key(memory_agent_by_id(payload)) => handler.handle_client_memory_record_promote(msg).await,
    "server.memory.record.resolve" => "server.memory.record.resolve" => 1 => Key(memory_agent_by_id(payload)) => handler.handle_client_memory_record_resolve(msg).await,
    "server.memory.record.retract" => "server.memory.record.retract" => 1 => Key(memory_agent_by_id(payload)) => handler.handle_client_memory_record_retract(msg).await,
);
