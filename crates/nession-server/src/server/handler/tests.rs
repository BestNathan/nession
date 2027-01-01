use super::*;
use crate::db::Database;
use crate::env::EnvService;
use crate::registry::{AgentRegistry, SessionRegistry};
use crate::server::client_registry::ClientRegistry;
use crate::server::command_broker::CommandBroker;
use nession_protocol::contracts::agent::v1::AgentMetadata;
use nession_protocol::ProtocolManifest;
use nession_runtime::frame::WsFrame;

/// The shared services of one test Server.
///
/// `test_handler` below builds one connection with services of its own, which
/// is the right default for a test about one connection. Ownership across
/// connections is exactly the case where both connections have to be looking
/// at the same records: a later connection's registration is judged against
/// the earlier one's state, and the earlier one's late frame against the later
/// one's claim (#960). Handing out connections from one `TestDeps` is how a
/// test gets that.
struct TestDeps {
    db: Arc<Database>,
    agent_registry: Arc<AgentRegistry>,
    session_registry: Arc<SessionRegistry>,
    command_broker: Arc<CommandBroker>,
    client_registry: Arc<ClientRegistry>,
    web_client_registry: Arc<WebClientRegistry>,
    env_service: Arc<EnvService>,
    image_manager: Arc<crate::image::ImageManager>,
    sandbox_policies: Arc<crate::sandbox_policy::SandboxPolicyCatalog>,
    agy_accounts: Arc<crate::agy_accounts::AgyAccountService>,
}

impl TestDeps {
    /// A fresh in-memory Server: one DB, one broker, one of each registry.
    async fn new() -> Self {
        Self::with_db(Arc::new(Database::new(":memory:").await.unwrap()))
    }

    /// One Server around a database the test already owns.
    ///
    /// A test that has to break the database itself — for example, to prove a
    /// read failure is reported rather than swallowed — needs the handler
    /// reading from the same `Database` the test broke.
    fn with_db(db: Arc<Database>) -> Self {
        let image_manager = Arc::new(
            crate::image::ImageManager::unavailable(
                Arc::clone(&db),
                std::env::temp_dir().join(format!("nession-image-test-{}", uuid::Uuid::new_v4())),
            )
            .expect("test image manager"),
        );
        Self::assemble(db, image_manager)
    }

    /// One Server whose image manager owns a durable build root (#3334).
    fn with_db_and_builds(db: Arc<Database>, build_root: std::path::PathBuf) -> Self {
        let blobs = nession_erofs::FsBlobStore::new(build_root.join("blobs")).unwrap();
        let image_manager = Arc::new(
            crate::image::ImageManager::new(
                Arc::clone(&db),
                Arc::new(crate::image::UnavailableBackend),
                blobs,
                crate::image::ImageManagerOptions {
                    max_concurrent_builds: 1,
                    build_root,
                    source_root: Some(std::env::temp_dir()),
                    build_stage_timeout: Some(std::time::Duration::from_secs(30)),
                    build_log_max_bytes: crate::image::DEFAULT_BUILD_LOG_MAX_BYTES,
                    build_retention_secs: crate::image::DEFAULT_BUILD_RETENTION_SECS,
                    pull_policy: Default::default(),
                },
            )
            .expect("test image manager with durable builds"),
        );
        Self::assemble(db, image_manager)
    }

    fn assemble(db: Arc<Database>, image_manager: Arc<crate::image::ImageManager>) -> Self {
        Self {
            agent_registry: Arc::new(AgentRegistry::new(60, Arc::clone(&db))),
            session_registry: Arc::new(SessionRegistry::new(Arc::clone(&db))),
            command_broker: Arc::new(CommandBroker::new()),
            client_registry: Arc::new(ClientRegistry::new()),
            web_client_registry: Arc::new(WebClientRegistry::new()),
            env_service: EnvService::new(Arc::clone(&db)),
            image_manager,
            sandbox_policies: Arc::new(crate::sandbox_policy::SandboxPolicyCatalog::empty()),
            agy_accounts: Arc::new(crate::agy_accounts::AgyAccountService::new(
                Arc::clone(&db),
                Arc::new(crate::agy_accounts::AgyMasterKey::from_bytes_for_test(
                    [0x42; 32],
                )),
            )),
            db,
        }
    }

    fn with_sandbox_policies(
        mut self,
        catalog: crate::sandbox_policy::SandboxPolicyCatalog,
    ) -> Self {
        self.sandbox_policies = Arc::new(catalog);
        self
    }

    /// One accepted WebSocket on this Server.
    ///
    /// Each call takes the next connection generation from the shared broker,
    /// so a handler created later is a newer generation — which is the same
    /// ordering the Server's accept loop produces.
    fn handler(&self, auth_token: &str) -> ConnectionHandler {
        ConnectionHandler::new(
            ConnectionHandlerDeps {
                agent_registry: Arc::clone(&self.agent_registry),
                session_registry: Arc::clone(&self.session_registry),
                command_broker: Arc::clone(&self.command_broker),
                client_registry: Arc::clone(&self.client_registry),
                web_client_registry: Arc::clone(&self.web_client_registry),
                env_service: Arc::clone(&self.env_service),
                image_manager: Arc::clone(&self.image_manager),
                db: Arc::clone(&self.db),
                extension_tools: None,
                sandbox_policies: Arc::clone(&self.sandbox_policies),
                agy_accounts: Arc::clone(&self.agy_accounts),
            },
            ConnectionHandlerConfig {
                server_auth: nession_protocol::TokenVerifier::new(auth_token),
                heartbeat_interval_secs: 30,
                terminal_cols: nession_common::config::DEFAULT_TERMINAL_COLS,
                terminal_web_font_size: nession_common::config::DEFAULT_TERMINAL_WEB_FONT_SIZE,
                // The handler tests exercise dispatch, not a mounted listener;
                // the endpoint answer is still a value the handler owns.
                mcp_enabled: true,
                mcp_path: "/mcp".to_string(),
            },
        )
    }
}

/// Build a test handler wired to in-memory DB + tempdir env store.
async fn test_handler(auth_token: &str) -> ConnectionHandler {
    TestDeps::new().await.handler(auth_token)
}

/// Build a test handler around a caller-supplied database.
///
/// `test_handler` gives every test its own in-memory DB. A test that has to
/// break the database itself — for example, to prove a read failure is
/// reported rather than swallowed — needs the handler reading from the same
/// `Database` the test broke.
fn handler_with_db(db: Arc<Database>, auth_token: &str) -> ConnectionHandler {
    TestDeps::with_db(db).handler(auth_token)
}

fn proto_msg(msg_type: &str, payload: serde_json::Value) -> WsFrame {
    let text = json!({
        "msg_type": msg_type,
        "id": "test-1",
        "timestamp": 0,
        "payload": payload,
    })
    .to_string();
    WsFrame::Text(text)
}

fn parse_reply(action: HandlerAction) -> serde_json::Value {
    match action {
        HandlerAction::Reply(Some(WsFrame::Text(text))) => serde_json::from_str(&text).unwrap(),
        _ => panic!("expected Reply(Some(Text))"),
    }
}

// ---- handle_message dispatch ----

/// #3799 SC-02: Library reads and Tag mutations are authenticated Server
/// operations; an unauthenticated connection is refused before any catalog
/// read or write.
#[tokio::test]
async fn the_image_library_and_tag_units_refuse_an_unauthenticated_client() {
    let deps = TestDeps::new().await;
    let mut handler = deps.handler("");
    for (wire, frame) in [
        (
            "server.image.library.list",
            proto_msg("server.image.library.list", json!({})),
        ),
        (
            "server.image.library.get",
            proto_msg("server.image.library.get", json!({ "reference": "demo" })),
        ),
        (
            "server.image.impact.get",
            proto_msg("server.image.impact.get", json!({})),
        ),
        (
            "server.image.tag.set",
            proto_msg("server.image.tag.set", json!({})),
        ),
        (
            "server.image.tag.remove",
            proto_msg("server.image.tag.remove", json!({})),
        ),
    ] {
        let action = handler.handle_message(frame).await.unwrap();
        let payload = parse_reply(action)["payload"].clone();
        assert_eq!(payload["success"], false, "{wire}");
        assert_eq!(payload["error_kind"], "unauthorized", "{wire}");
    }
}

#[tokio::test]
async fn close_message_returns_close() {
    let mut h = test_handler("").await;
    let action = h.handle_message(WsFrame::Close(None)).await.unwrap();
    assert!(matches!(action, HandlerAction::Close));
}

#[tokio::test]
async fn binary_message_returns_empty_reply() {
    let mut h = test_handler("").await;
    let action = h
        .handle_message(WsFrame::Binary(vec![1, 2, 3]))
        .await
        .unwrap();
    assert!(matches!(action, HandlerAction::Reply(None)));
}

// ---- manifest-gated extension relay (#678) ----

/// Register an agent, optionally with a manifest that carries one wire type.
async fn register_agent(h: &ConnectionHandler, manifest: Option<ProtocolManifest>) {
    register_agent_id(h, "agent-a", manifest).await;
}

/// Put an agent in the *registry* under an explicit id.
///
/// Deliberately not the same thing as registering a connection as that
/// agent: this is the state a second connection's registration leaves
/// behind, reachable by a handler that is bound to somebody else (#960).
async fn register_agent_id(
    h: &ConnectionHandler,
    agent_id: &str,
    manifest: Option<ProtocolManifest>,
) {
    h.agent_registry
        .register(AgentInfo {
            agent_id: agent_id.to_string(),
            hostname: "h".to_string(),
            ip_address: "10.0.0.1".to_string(),
            port: 8080,
            display_name: None,
            connect_url: None,
            addresses: vec![],
            registered_at: chrono::Utc::now(),
            last_heartbeat: chrono::Utc::now(),
            status: AgentStatus::Online,
            metadata: AgentMetadata {
                tmux_version: "3.3".to_string(),
                os_version: "Linux".to_string(),
                nession_version: "0.1.0".to_string(),
                image_tag: "test".to_string(),
                architecture: "amd64".to_string(),
                os: "linux".to_string(),
                variant: None,
            },
            session_count: 0,
            active_sessions: 0,
            protocol_manifest: manifest,
            agent_token: None,
            probe_generation: 0,
            offline_generation: 0,
            registry_revision: 1,
            connectivity_generation: 0,
        })
        .await;
}

fn manifest_carrying(wire: &str) -> ProtocolManifest {
    ProtocolManifest::from_descriptors(
        "agent-a",
        &[nession_protocol::ProtocolDescriptor::new(
            "git.status",
            "nession-git",
            vec![nession_protocol::ContractDescriptor::new(
                nession_protocol::ContractVersion::V1,
                &[wire],
            )],
        )
        .unwrap()],
    )
}

async fn relay(h: &mut ConnectionHandler, wire: &str) -> serde_json::Value {
    relay_payload(h, wire, json!({"agent_id": "agent-a"})).await
}

/// Relay an extension message **as an authenticated client**.
///
/// The authentication is part of the helper because it is a precondition
/// now (`#877`): a connection that has not authenticated is refused before
/// the payload is read, so a test that relays without this flag is a test
/// of the refusal, not of the relay. Every other handler in this file has
/// always worked this way — `listed_protocols` below sets the same flag —
/// and these tests only ever got away without it because the extension path
/// was the one that forgot to check.
///
/// Tests asserting the refusal deliberately do **not** call this.
async fn relay_payload(
    h: &mut ConnectionHandler,
    wire: &str,
    payload: serde_json::Value,
) -> serde_json::Value {
    h.authenticated_client = true;
    // not-protocol: a test helper — the wire is the argument the test names.
    let action = h.handle_message(proto_msg(wire, payload)).await.unwrap();
    parse_reply(action)["payload"].clone()
}

/// A manifest offering `git.status` at v1 and v2.
fn manifest_with_two_versions() -> ProtocolManifest {
    use nession_protocol::{ContractDescriptor, ContractVersion, ProtocolDescriptor};
    ProtocolManifest::from_descriptors(
        "agent-a",
        &[ProtocolDescriptor::new(
            "git.status",
            "nession-git",
            vec![
                ContractDescriptor::new(ContractVersion::V1, &["git.status"]),
                ContractDescriptor::new(ContractVersion::new(2).unwrap(), &["git.status.v2"]),
            ],
        )
        .unwrap()],
    )
}

#[tokio::test]
async fn a_target_that_does_not_carry_the_wire_type_is_refused() {
    // The first thing that consults the manifest an agent advertised.
    let mut h = test_handler("").await;
    register_agent(&h, Some(manifest_carrying("git.status"))).await;

    let payload = relay(&mut h, "git.diff").await;
    assert_eq!(payload["error"], "contract_not_supported");
    assert!(
        payload["message"]
            .as_str()
            .unwrap_or("")
            .contains("git.diff"),
        "the refusal should name what was asked for: {payload}"
    );
}

#[tokio::test]
async fn a_target_that_does_carry_it_is_relayed_rather_than_refused() {
    // The discriminating half. With no live agent connection the relay
    // fails — but it fails *later*, with a different error, which is what
    // proves the manifest check let it through instead of refusing.
    let mut h = test_handler("").await;
    register_agent(&h, Some(manifest_carrying("git.status"))).await;

    let payload = relay(&mut h, "git.status").await;
    assert_ne!(
        payload["error"], "contract_not_supported",
        "a carried wire type must not be refused by the manifest check"
    );
    assert_eq!(payload["error"], "agent_disconnected");
}

#[tokio::test]
async fn an_agent_that_advertised_no_manifest_is_refused_not_relayed() {
    // The rule this replaced said a peer that has not spoken is not a peer
    // that said no, and relayed to it exactly as before manifests existed.
    // `#678` is a breaking upgrade: it is now a peer this server cannot
    // route for, and guessing at a shape nobody declared is the failure the
    // manifest exists to prevent.
    //
    // Reached by registering directly into the registry, because that is
    // the only way this state arises now — `agent.register` refuses it, so
    // this is the straggler that registered before the upgrade.
    let mut h = test_handler("").await;
    register_agent(&h, None).await;

    let payload = relay(&mut h, "git.diff").await;
    assert_eq!(payload["error"], "contract_not_supported");
    assert!(
        payload["message"]
            .as_str()
            .unwrap()
            .contains("no protocol manifest"),
        "the refusal must say which absence it is: {payload}"
    );
    // Refusing is unit-scoped, so the connection and every other unit are
    // untouched — the difference between this and a registration refusal.
    assert_eq!(payload["available"], false);
}

// ---- the pipeline's first step (#877) ----

/// Relay without authenticating, which is the state the gate exists for.
///
/// Deliberately not `relay_payload`: that helper authenticates, so using it
/// here would assert nothing about the refusal.
async fn relay_unauthenticated(h: &mut ConnectionHandler, wire: &str) -> serde_json::Value {
    let action = h
        // not-protocol: a test helper — the wire is the argument the test names.
        .handle_message(proto_msg(wire, json!({ "agent_id": "agent-a" })))
        .await
        .unwrap();
    parse_reply(action)["payload"].clone()
}

#[tokio::test]
async fn an_unauthenticated_extension_request_is_refused_before_it_reaches_an_agent() {
    // The finding in `#877`: every other client-facing handler checked
    // `authenticated_client` and this one did not, so any client that could
    // open a socket could relay to any agent with no credentials — and the
    // target was named by the caller, so it was not merely "some agent".
    //
    // The target here *does* carry the wire type and *is* registered, so
    // without the gate this would get as far as the relay and fail with
    // `agent_disconnected`. `not_authenticated` is therefore the proof it
    // stopped at the gate rather than somewhere further down.
    let mut h = test_handler("tok").await;
    register_agent(&h, Some(manifest_carrying("git.status"))).await;

    let payload = relay_unauthenticated(&mut h, "git.status").await;
    assert_eq!(payload["error"], "not_authenticated");
    assert_eq!(payload["available"], false);
}

#[tokio::test]
async fn the_refusal_does_not_depend_on_which_target_was_named() {
    // The property that decides where the gate sits. Below it, the answers
    // differ by target: an agent that does not exist and one that exists
    // but does not carry the unit are both `contract_not_supported`, with
    // different text naming the agent. An unauthenticated caller able to
    // tell those apart has a way to enumerate the fleet without a
    // credential.
    //
    // The gate reads nothing from the payload, so the two are not merely
    // similar — they are the same bytes.
    let mut h = test_handler("tok").await;
    register_agent(&h, Some(manifest_carrying("git.status"))).await;

    let known_target = relay_unauthenticated(&mut h, "git.status").await;

    let action = h
        .handle_message(proto_msg(
            "git.status",
            json!({ "agent_id": "an-agent-that-was-never-registered" }),
        ))
        .await
        .unwrap();
    let unknown_target = parse_reply(action)["payload"].clone();

    assert_eq!(
        known_target, unknown_target,
        "the refusal must not vary with the target"
    );
}

#[tokio::test]
async fn an_authenticated_client_still_relays() {
    // The other half of the gate: it must refuse exactly the connections
    // that have not authenticated and nothing else. Without this, deleting
    // the relay would leave the two tests above passing.
    let mut h = test_handler("tok").await;
    register_agent(&h, Some(manifest_carrying("git.status"))).await;

    let payload = relay(&mut h, "git.status").await;
    assert_ne!(
        payload["error"], "not_authenticated",
        "an authenticated client must get past the gate"
    );
}

// ---- the target's protocol support is queryable (#678, Phase 3) ----

/// List agents and return the first agent's `protocols` field.
async fn listed_protocols(h: &mut ConnectionHandler) -> serde_json::Value {
    h.authenticated_client = true;
    let action = h
        .handle_message(proto_msg("server.agent.list", json!({})))
        .await
        .unwrap();
    parse_reply(action)["payload"]["agents"][0]["protocols"].clone()
}

#[tokio::test]
async fn the_server_advertises_what_it_serves() {
    // The Server is a provider like any other (`#678`), and this is where a
    // client learns what it answers — on the call a client already makes to
    // ask what this server is, rather than a message of its own.
    let mut h = test_handler("").await;
    h.authenticated_client = true;

    let action = h
        .handle_message(proto_msg("server.info", json!({})))
        .await
        .unwrap();
    let reply = parse_reply(action);
    let manifest = &reply["payload"]["protocol_manifest"];

    assert_eq!(manifest["provider"], "nession-server");
    // Named units, not a count: the manifest answers "may I send this peer
    // this message?", so the assertion should be about a message. These two
    // are the ones Phase 6 named and that had no declaration anywhere.
    assert!(manifest["protocols"]["server.session.attach"].is_object());
    assert!(manifest["protocols"]["server.agent.register"].is_object());
    // And a unit this server does not serve stays absent — the manifest
    // exists to refuse, so claiming an offer that does not exist would be
    // the one failure it cannot make.
    assert!(manifest["protocols"]["git.status"].is_null());

    // The release-selected terminal configuration is part of what this server
    // is (#2487): a Web build compares its embedded value with these.
    assert_eq!(
        reply["payload"]["terminal_cols"],
        nession_common::config::DEFAULT_TERMINAL_COLS
    );
    assert_eq!(
        reply["payload"]["terminal_web_font_size"],
        nession_common::config::DEFAULT_TERMINAL_WEB_FONT_SIZE
    );
}

#[tokio::test]
async fn the_mcp_endpoint_answer_states_the_startup_configuration() {
    // #3600. A Claude client must learn "is /mcp mounted, and where?" from the
    // host. The answer is the configuration applied at startup, not a probe;
    // reachability is the caller's own bounded handshake.
    let mut h = test_handler("").await;
    h.authenticated_client = true;

    let action = h
        .handle_message(proto_msg("server.mcp.endpoint", json!({})))
        .await
        .unwrap();
    let reply = parse_reply(action);
    assert_eq!(reply["payload"]["enabled"], true);
    assert_eq!(reply["payload"]["path"], "/mcp");
    assert_eq!(reply["payload"]["auth"], "host_token");
}

#[test]
fn every_unit_the_server_dispatches_is_in_its_manifest() {
    // The derivation, asserted. `SERVER_WIRES` and `server_descriptors()`
    // come from one `server_routes!` invocation, so neither can name a unit
    // the other does not — and this is the test that says so rather than
    // the comment that claims it.
    //
    // It matters in one direction especially: a wire this server answers
    // but does not advertise would make its manifest understate it, and a
    // consumer resolving against that manifest would refuse a call this
    // server would have served.
    let manifest = crate::protocol::server_manifest().unwrap();
    assert!(
        !SERVER_WIRES.is_empty(),
        "a declaration with no units is a mistake, not a peer that serves nothing"
    );
    for wire in SERVER_WIRES {
        assert!(
            manifest.carries(wire),
            "`{wire}` is dispatched but not advertised"
        );
    }
}

#[test]
fn every_unit_the_server_dispatches_declares_an_execution_policy() {
    // The same derivation as the test above, for the column #961-C added:
    // `unit_policy` is emitted by the same `server_routes!` invocation that
    // emits `SERVER_WIRES`, so a unit cannot be dispatched without a policy
    // — and this is the assertion that says so rather than the comment on
    // the macro. `policy_for_wire` is what the read loop calls, and a `None`
    // there is not a failure: it is how a wire this server does *not* serve
    // is recognised, which is why the negative case is asserted too.
    //
    // The payload is empty here because this test is about the *declaration*
    // and not about any one key: a policy that reads the payload has to
    // survive being asked about a payload that carries nothing, since a
    // malformed request is dispatched on a lane like every other frame and
    // is refused by the handler rather than by the classifier.
    let nothing = serde_json::json!({});
    for wire in SERVER_WIRES {
        assert!(
            crate::server::handler::unit_policy(wire, &nothing).is_some(),
            "`{wire}` is dispatched but declares no execution policy"
        );
    }
    assert!(
        crate::server::handler::unit_policy("git.status", &nothing).is_none(),
        "a wire this server does not serve must not declare a policy for it"
    );
    assert_eq!(
        crate::server::execution::policy_for_wire("git.status", &nothing),
        crate::server::execution::ExecutionPolicy::Inline,
        "an undeclared wire is dispatched inline rather than guessed at"
    );
}

#[test]
fn a_session_mutation_is_keyed_by_the_session_it_names() {
    // The two spellings the wire uses for one resource, and the property
    // that makes the keyed lane mean anything: `create` names a session by
    // its parts and `kill` names the *same* session joined, so a lane that
    // keyed them differently would let a kill overtake the create it is
    // about — the exact ordering `#961` calls out by name.
    //
    // Asserted as an equality rather than two literals so that it is the
    // *agreement* under test.
    let created = session_by_parts(&serde_json::json!({
        "agent_id": "a1",
        "name": "s1",
    }));
    let killed = session_by_id(&serde_json::json!({ "session_id": "a1:s1" }));
    assert_eq!(created, killed);
    assert_eq!(created.to_string(), "session:a1:s1");

    // And the other direction: two different sessions must not share a key,
    // which is what makes them independent rather than merely fast.
    assert_ne!(
        session_by_parts(&serde_json::json!({ "agent_id": "a1", "name": "s1" })),
        session_by_parts(&serde_json::json!({ "agent_id": "a1", "name": "s2" }))
    );
    assert_ne!(
        session_by_parts(&serde_json::json!({ "agent_id": "a1", "name": "s1" })),
        session_by_parts(&serde_json::json!({ "agent_id": "a2", "name": "s1" }))
    );
}

#[test]
fn an_env_file_is_keyed_by_the_source_it_lives_on() {
    // An agent's `staging.env` and the server's `staging.env` are two files
    // with one name. Keying them together would serialise two unrelated
    // writes; keying the *resource* rather than the name is what the
    // variant is for.
    assert_eq!(
        env_file_key(&serde_json::json!({ "name": "staging.env" })).to_string(),
        "env:staging.env"
    );
    assert_eq!(
        env_file_key(&serde_json::json!({
            "name": "staging.env",
            "source": "agent",
            "agent_id": "a1",
        }))
        .to_string(),
        "env:a1:staging.env"
    );
    assert_ne!(
        env_file_key(&serde_json::json!({ "name": "staging.env" })),
        env_file_key(&serde_json::json!({
            "name": "staging.env",
            "source": "agent",
            "agent_id": "a1",
        }))
    );
}

#[test]
fn the_mutations_are_declared_keyed_and_the_queries_are_not() {
    // The declaration, read back — the stage-E half of the same derivation
    // the two tests above make for stages C and D. A mutation that someone
    // later marks `Inline` would run in the reader and lose its ordering
    // silently, and nothing else in the tree would say so.
    let nothing = serde_json::json!({});
    for wire in [
        "server.session.create",
        "server.session.kill",
        "server.session.env.apply",
        "server.session.env.unset",
        "server.env.write",
        "server.env.delete",
    ] {
        assert!(
            matches!(
                crate::server::handler::unit_policy(wire, &nothing),
                Some(crate::server::execution::ExecutionPolicy::Key(_))
            ),
            "`{wire}` mutates a resource and must be declared `Key`"
        );
    }
    for wire in ["server.env.list", "server.env.get", "server.session.list"] {
        assert!(
            matches!(
                crate::server::handler::unit_policy(wire, &nothing),
                Some(crate::server::execution::ExecutionPolicy::Query)
            ),
            "`{wire}` reads and must not be declared `Key`"
        );
    }
}

#[tokio::test]
async fn the_agents_list_carries_what_each_agent_can_serve() {
    // Served from the list rather than a query of its own: it is already
    // the discover-agents call, so a consumer resolving per target has the
    // manifests in hand without a second round trip per agent.
    let mut h = test_handler("").await;
    register_agent(&h, Some(manifest_carrying("git.status"))).await;

    let protocols = listed_protocols(&mut h).await;
    assert_eq!(protocols["provider"], "agent-a");
    assert_eq!(protocols["protocols"]["git.status"]["versions"][0], 1);
    assert_eq!(
        protocols["protocols"]["git.status"]["wire"][0],
        "git.status"
    );
}

#[tokio::test]
async fn a_rename_reply_carries_the_manifest_and_the_image_tag() {
    // The test the defect needed. `server.agent.rename` built its own agent
    // block, and it carried neither `protocols` nor `metadata.image_tag` —
    // the two fields `agent_view`'s doc comment names as the drift that
    // consolidating the builders was supposed to end. The block is gone and
    // the reply is `WebAgentInfo` now, so this asserts the two fields rather
    // than the absence of a `json!` call: a future hand-built block would
    // have to reproduce both to pass.
    let mut h = test_handler("").await;
    h.authenticated_client = true;
    register_agent(&h, Some(manifest_carrying("git.status"))).await;

    let action = h
        .handle_message(proto_msg(
            "server.agent.rename",
            json!({ "agent_id": "agent-a", "display_name": "Renamed" }),
        ))
        .await
        .unwrap();
    let payload = parse_reply(action)["payload"].clone();

    let parsed: AgentRenameReply = serde_json::from_value(payload.clone()).unwrap_or_else(|e| {
        panic!("server.agent.rename replies {payload} but its contract does not accept it: {e}")
    });
    let AgentRenameReply::Renamed(reply) = parsed else {
        panic!("a rename of a registered agent is not a refusal: {payload}");
    };

    assert!(
        reply.agent.protocols.is_some(),
        "the reply carries the manifest — losing it makes the Web's next call to this \
         agent go out unversioned, which looks like nothing being wrong"
    );
    assert_eq!(reply.agent.metadata.image_tag, "test");
}

// ---- a named contract version is checked against the target (#678) ----

#[tokio::test]
async fn a_named_version_the_target_does_not_offer_is_refused() {
    // The caller resolved against a manifest and picked v3. The target
    // offers v1 and v2 — so either the caller read a manifest that is no
    // longer current (the design's "target manifest stale"), or it invented
    // the version. Either way it must not be relayed.
    let mut h = test_handler("").await;
    register_agent(&h, Some(manifest_with_two_versions())).await;

    let payload = relay_payload(
        &mut h,
        "git.status",
        json!({"agent_id": "agent-a", "contract_version": 3}),
    )
    .await;

    assert_eq!(payload["error"], "contract_not_supported");
    assert_eq!(payload["protocol"], "git.status");
    assert_eq!(payload["named_version"], 3);
    // Both sides, so a reader learns who has to move rather than only that
    // something did not line up.
    assert_eq!(payload["offered_versions"], json!([1, 2]));
    assert!(
        payload["message"].as_str().unwrap_or("").contains("v3"),
        "the refusal should name the version asked for: {payload}"
    );
}

#[tokio::test]
async fn a_named_version_the_target_offers_is_relayed() {
    // The discriminating half, as in the wire-type gate: with no live agent
    // the relay fails later and differently, which is how this test knows
    // the version check let it through.
    let mut h = test_handler("").await;
    register_agent(&h, Some(manifest_with_two_versions())).await;

    for version in [1, 2] {
        let payload = relay_payload(
            &mut h,
            "git.status",
            json!({"agent_id": "agent-a", "contract_version": version}),
        )
        .await;
        assert_ne!(
            payload["error"], "contract_not_supported",
            "v{version} is offered and must not be refused"
        );
        assert_eq!(payload["error"], "agent_disconnected");
    }
}

#[tokio::test]
async fn an_unversioned_call_to_a_two_version_unit_is_refused() {
    // `#963` Scope 2. A unit the target serves at more than one generation
    // is the one case where naming no version is genuinely ambiguous — the
    // caller could have meant either, and nothing on the wire says which.
    //
    // This test used to assert the opposite, under the reasoning that
    // "absence is not a claim about versions, any more than it is about wire
    // types". The premise was right and the conclusion did not follow: a
    // claim is exactly what the caller *cannot* make here, so relaying hands
    // the target a request whose version nobody checked — which is the
    // failure the scope names.
    let mut h = test_handler("").await;
    register_agent(&h, Some(manifest_with_two_versions())).await;

    let payload = relay(&mut h, "git.status").await;
    assert_eq!(payload["error"], "contract_not_supported");
    assert_eq!(payload["protocol"], "git.status");
    assert_eq!(payload["offered_versions"], json!([1, 2]));
    assert!(
        payload["message"]
            .as_str()
            .unwrap_or("")
            .contains("name one"),
        "the refusal should say what the caller has to do: {payload}"
    );
}

#[tokio::test]
async fn an_unversioned_call_to_a_single_version_unit_is_relayed() {
    // The discriminating half, and the reason the rule is the *ambiguity*
    // rather than the absence. Every `agent.file.*`, `agent.env.*` and
    // `agent.session.*` call is unversioned today and every one of those
    // units has a single version — where the call has exactly one possible
    // meaning. Refusing those would break every caller while catching
    // nothing, which is why `#963` Scope 2's literal wording was not taken.
    let mut h = test_handler("").await;
    register_agent(&h, Some(manifest_carrying("git.status"))).await;

    let payload = relay(&mut h, "git.status").await;
    assert_ne!(
        payload["error"], "contract_not_supported",
        "a single-version unit has one thing an unversioned call can mean"
    );
    assert_eq!(payload["error"], "agent_disconnected");
}

#[tokio::test]
async fn an_agent_without_a_manifest_reports_null_rather_than_an_empty_set() {
    // The distinction the whole legacy rule rests on. `{}` would say "this
    // peer has a protocol set and it is empty" — a peer that serves
    // nothing. `null` says "this peer predates manifests", which the design
    // resolves as a Legacy Peer. A consumer that collapsed the two would
    // refuse to talk to every old agent.
    let mut h = test_handler("").await;
    register_agent(&h, None).await;

    let protocols = listed_protocols(&mut h).await;
    assert!(
        protocols.is_null(),
        "expected null for a legacy peer, got {protocols}"
    );
}

#[tokio::test]
async fn invalid_json_returns_error() {
    let mut h = test_handler("").await;
    let result = h.handle_message(WsFrame::Text("not json".into())).await;
    assert!(result.is_err());
}

#[tokio::test]
async fn unknown_msg_type_returns_empty_reply() {
    let mut h = test_handler("").await;
    let action = h
        // not-protocol: the wire being unknown is what this test asserts.
        .handle_message(proto_msg("unknown.type", json!({})))
        .await
        .unwrap();
    assert!(matches!(action, HandlerAction::Reply(None)));
}

// ---- agent.register ----

// ---- control.heartbeat ----

// ---- agent.session.update ----

// ---- server.auth ----

// ---- unauthenticated client rejection ----

#[tokio::test]
async fn unauthenticated_agents_list_rejected() {
    let mut h = test_handler("").await;
    let action = h
        .handle_message(proto_msg("server.agent.list", json!({})))
        .await
        .unwrap();
    let reply = parse_reply(action);
    assert_eq!(reply["payload"]["status"], "error");
}

#[tokio::test]
async fn unauthenticated_sessions_list_rejected() {
    let mut h = test_handler("").await;
    let action = h
        .handle_message(proto_msg("server.session.list", json!({})))
        .await
        .unwrap();
    let reply = parse_reply(action);
    assert_eq!(reply["payload"]["status"], "error");
}

#[tokio::test]
async fn unauthenticated_session_attach_rejected() {
    let mut h = test_handler("").await;
    let action = h
        .handle_message(proto_msg(
            "server.session.attach",
            json!({ "session_id": "a1:s1" }),
        ))
        .await
        .unwrap();
    let reply = parse_reply(action);
    assert_eq!(reply["payload"]["status"], "error");
}

#[tokio::test]
async fn unauthenticated_session_create_rejected() {
    let mut h = test_handler("").await;
    let action = h
        .handle_message(proto_msg(
            "server.session.create",
            json!({ "agent_id": "a1", "name": "dev" }),
        ))
        .await
        .unwrap();
    let reply = parse_reply(action);
    assert_eq!(reply["payload"]["success"], false);
}

#[tokio::test]
async fn unauthenticated_session_kill_rejected() {
    let mut h = test_handler("").await;
    let action = h
        .handle_message(proto_msg(
            "server.session.kill",
            json!({ "session_id": "a1:s1" }),
        ))
        .await
        .unwrap();
    let reply = parse_reply(action);
    assert_eq!(reply["payload"]["success"], false);
}

// ---- server.agent.list ----

// ---- server.session.list ----

// ---- server.session.list force refresh ----

/// Registering via `agent.register` marks the agent Online but does not
/// give it a CommandBroker control connection, so a force refresh will
/// find it unreachable — exactly the "agent went away" case.
async fn register_online_agent(h: &mut ConnectionHandler) {
    h.handle_message(proto_msg(
        "server.agent.register",
        json!({
            "agent_id": "a1",
            "hostname": "host",
            "ip_address": "1.2.3.4",
            "port": 19091,
            "auth_token": "",
            "protocol_manifest": {"provider": "test-agent", "protocols": {"git.status": {"versions": [1], "wire": ["git.status"]}}},
            "addresses": [],
            "connect_url": null,
            "metadata": { "tmux_version": "3.3", "os_version": "linux", "nession_version": "0.1" },
        }),
    ))
    .await
    .unwrap();
}

async fn handler_with_online_agent() -> ConnectionHandler {
    let mut h = test_handler("").await;
    h.authenticated_client = true;
    register_online_agent(&mut h).await;
    h
}

async fn add_session(h: &mut ConnectionHandler, agent_id: &str, name: &str) {
    h.handle_message(proto_msg(
        "server.agent.session-update",
        json!({
            "agent_id": agent_id,
            "session_name": name,
            "status": "detached",
            "window_count": 1,
            "attached_clients": 0,
        }),
    ))
    .await
    .unwrap();
}

/// Without `force`, no agent is contacted, so nothing is ever stale.
#[tokio::test]
async fn non_force_list_never_reports_stale() {
    let mut h = handler_with_online_agent().await;
    add_session(&mut h, "a1", "s1").await;

    let action = h
        .handle_message(proto_msg("server.session.list", json!({})))
        .await
        .unwrap();
    let reply = parse_reply(action);

    assert_eq!(reply["payload"]["sessions"].as_array().unwrap().len(), 1);
    assert!(reply["payload"]["stale_agents"]
        .as_array()
        .unwrap()
        .is_empty());
}

// ---- parse_agent_sessions ----
#[test]
fn parse_agent_sessions_reads_the_foreground_command() {
    let resp = json!({
        "sessions": [
            { "name": "running", "window_count": 1, "attached_clients": 1, "created_at": 1, "foreground_command": "claude" },
            { "name": "empty", "window_count": 1, "attached_clients": 0, "created_at": 1, "foreground_command": "" },
            { "name": "missing", "window_count": 1, "attached_clients": 0, "created_at": 1 },
        ],
    });
    let sessions = parse_agent_sessions("a1", &resp);
    assert_eq!(sessions[0].foreground_command.as_deref(), Some("claude"));
    assert_eq!(
        sessions[1].foreground_command, None,
        "an empty command is no observation"
    );
    assert_eq!(
        sessions[2].foreground_command, None,
        "an absent field is tolerated"
    );
}

#[test]
fn parse_agent_sessions_derives_status_from_attached_clients() {
    let resp = json!({
        "sessions": [
            { "name": "idle", "window_count": 1, "attached_clients": 0, "created_at": 1000 },
            { "name": "busy", "window_count": 2, "attached_clients": 3, "created_at": 2000 },
        ]
    });
    let mut got = parse_agent_sessions("a1", &resp);
    got.sort_by(|a, b| a.session_name.cmp(&b.session_name));

    assert_eq!(got.len(), 2);
    assert_eq!(got[0].session_id, "a1:busy");
    assert_eq!(got[0].status, SessionStatus::Active);
    assert_eq!(got[0].window_count, 2);
    assert_eq!(got[1].session_id, "a1:idle");
    assert_eq!(got[1].status, SessionStatus::Detached);
}

#[test]
fn parse_agent_sessions_handles_missing_and_empty() {
    assert!(parse_agent_sessions("a1", &json!({})).is_empty());
    assert!(parse_agent_sessions("a1", &json!({ "sessions": [] })).is_empty());
    // Entries without a usable name are skipped, not fatal.
    let resp = json!({ "sessions": [{ "window_count": 1 }, { "name": "" }] });
    assert!(parse_agent_sessions("a1", &resp).is_empty());
}

#[test]
fn parse_agent_sessions_tolerates_absent_optional_fields() {
    let resp = json!({ "sessions": [{ "name": "bare" }] });
    let got = parse_agent_sessions("a1", &resp);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].window_count, 0);
    assert_eq!(got[0].attached_clients, 0);
    assert_eq!(got[0].status, SessionStatus::Detached);
}

// ---- server.session.attach ----

// ---- server.session.create ----

// ---- server.session.kill ----

// ---- server.agent.command-response ----

// ---- env handlers (unauthenticated) ----

#[tokio::test]
async fn session_list_reply_is_what_its_contract_says_it_is() {
    // The first unit whose contract is a union of two *disjoint* shapes.
    // Both halves have to round-trip — the refusal is what eleven handlers
    // send and what no contract described until now.
    let mut h = test_handler("").await;
    let action = h
        .handle_message(proto_msg("server.session.list", json!({})))
        .await
        .unwrap();
    let payload = parse_reply(action)["payload"].clone();
    let parsed: ServerSessionListReply =
        serde_json::from_value(payload.clone()).unwrap_or_else(|e| {
            panic!("server.session.list replies {payload} but its contract does not accept it: {e}")
        });
    assert!(
        matches!(parsed, ServerSessionListReply::Refused(_)),
        "an unauthenticated caller is refused, not handed an empty list"
    );

    let mut h = test_handler("").await;
    h.authenticated_client = true;
    let action = h
        .handle_message(proto_msg("server.session.list", json!({})))
        .await
        .unwrap();
    let payload = parse_reply(action)["payload"].clone();
    let parsed: ServerSessionListReply =
        serde_json::from_value(payload.clone()).unwrap_or_else(|e| {
            panic!("server.session.list replies {payload} but its contract does not accept it: {e}")
        });
    assert!(matches!(parsed, ServerSessionListReply::Listed(_)));
}

// ---- env handlers (authenticated, server files) ----

// ---- session env handlers ----

// ---- env payload contracts ----
//
// These replace the three `parse_env_ref` tests. That helper is gone — the
// handlers parse into the contract types now — and the leniency it had is
// expressed by those types' serde defaults, so that is what these pin. The
// behaviour they describe is unchanged; only the place it is written down
// has moved.

#[test]
fn a_missing_source_is_a_server_file() {
    let p: ClientEnvWritePayload = serde_json::from_value(json!({ "name": "x.env" })).unwrap();
    assert_eq!(p.source, EnvSource::Server);
    assert!(p.agent_id.is_none());
}

#[test]
fn an_agent_source_carries_its_agent() {
    let p: ClientEnvWritePayload =
        serde_json::from_value(json!({ "name": "x.env", "source": "agent", "agent_id": "a1" }))
            .unwrap();
    assert_eq!(p.source, EnvSource::Agent);
    assert_eq!(p.agent_id.as_deref(), Some("a1"));
}

#[test]
fn a_payload_with_no_name_does_not_parse() {
    // `parse_env_ref` returned an empty name and let the handler refuse it.
    // The type refuses it now, and the handler maps that failure to the
    // same reply — so the wire is unchanged, which is the point.
    assert!(serde_json::from_value::<ClientEnvWritePayload>(json!({})).is_err());
}

// ---- env write in-use lock ----

// ---- agent.env.get without agent_id ----

// ---- agent.terminal.resize ----

// ---- agent.address_update ----

// ---- agent identity is bound to the connection that registered it (#960) ----

/// Send `agent_id`'s `server.agent.register` frame and return the reply, as
/// the body the Server answers with. Judging the reply is the caller's, so
/// that the tests about the *answer* (a refusal) and the tests about the
/// binding can share one frame.
async fn register(h: &mut ConnectionHandler, agent_id: &str) -> serde_json::Value {
    parse_reply(
        h.handle_message(proto_msg(
            "server.agent.register",
            json!({
                "agent_id": agent_id,
                "hostname": "host",
                "ip_address": "1.2.3.4",
                "port": 19091,
                "auth_token": "",
                "protocol_manifest": {"provider": "test-agent", "protocols": {"git.status": {"versions": [1], "wire": ["git.status"]}}},
                "addresses": [],
                "connect_url": null,
                "metadata": { "tmux_version": "3.3", "os_version": "linux", "nession_version": "0.1" },
            }),
        ))
        .await
        .unwrap(),
    )
}

/// Register `agent_id` **through the wire**, the way its own connection
/// does. This is the binding: from here on the handler answers as that
/// agent, and what its payloads name is checked against it.
async fn register_agent_connection(h: &mut ConnectionHandler, agent_id: &str) {
    let reply = register(h, agent_id).await;
    assert_eq!(reply["payload"]["status"], "accepted");
}

/// Register `agent_id` through the wire, synchronizing `agent_token` (#3440).
async fn register_with_agent_token(
    h: &mut ConnectionHandler,
    agent_id: &str,
    agent_token: &str,
) -> serde_json::Value {
    parse_reply(
        h.handle_message(proto_msg(
            "server.agent.register",
            json!({
                "agent_id": agent_id,
                "hostname": "host",
                "ip_address": "1.2.3.4",
                "port": 19091,
                "auth_token": "",
                "agent_token": agent_token,
                "protocol_manifest": {"provider": "test-agent", "protocols": {"git.status": {"versions": [1], "wire": ["git.status"]}}},
                "addresses": [],
                "connect_url": null,
                "metadata": { "tmux_version": "3.3", "os_version": "linux", "nession_version": "0.1" },
            }),
        ))
        .await
        .unwrap(),
    )
}

/// The Agent Token cache is part of the registration generation, not a
/// last-writer-wins field (#3440).
///
/// An older connection's registration can arrive late, after a newer
/// connection has taken the agent over. It must be refused as stale by the
/// same gate that protects the rest of the agent record — otherwise the
/// refused frame would still replace the token attach and relay hand out,
/// and every dial would present a credential the Agent no longer accepts.
#[tokio::test]
async fn a_superseded_registration_cannot_overwrite_the_agents_token() {
    let (mut c1, mut c2) = connections_on_one_server().await;

    // The newer connection registers first and synchronizes its token.
    let reply = register_with_agent_token(&mut c2, "a1", "new-agent-token").await;
    assert_eq!(
        reply["payload"]["status"], "accepted",
        "the newer connection registers: {reply}"
    );

    // The older connection's late registration is stale, whatever it carries.
    let reply = register_with_agent_token(&mut c1, "a1", "stale-agent-token").await;
    assert_eq!(
        reply["payload"]["status"], "rejected",
        "a superseded registration must not be applied: {reply}"
    );

    let agent = c2.agent_registry.get("a1").await.expect("a1 is registered");
    assert_eq!(
        agent
            .agent_token
            .as_ref()
            .map(nession_protocol::SecretString::as_str),
        Some("new-agent-token"),
        "the stale registration must not replace the synchronized token"
    );
}

/// A connection registered as `a1` must not move `a2`'s heartbeat state,
/// whatever id its payload carries. Heartbeats are what keeps an agent
/// online and carry its session counts, so a cross-agent write here is one
/// agent silently speaking for another.
#[tokio::test]
async fn heartbeat_for_another_agent_is_refused() {
    let mut h = test_handler("").await;
    register_agent_connection(&mut h, "a1").await;
    register_agent_id(&h, "a2", None).await;

    let action = h
        .handle_message(proto_msg(
            "control.heartbeat",
            json!({ "agent_id": "a2", "session_count": 9, "active_sessions": 9 }),
        ))
        .await
        .unwrap();
    assert!(matches!(action, HandlerAction::Reply(None)));

    let a2 = h.agent_registry.get("a2").await.expect("a2 is registered");
    assert_eq!(
        a2.session_count, 0,
        "a1's connection must not write a2's session count"
    );
    assert_eq!(a2.active_sessions, 0);

    // The refusal is about identity, not about heartbeats: the same message
    // for the agent this connection *did* register as still lands.
    h.handle_message(proto_msg(
        "control.heartbeat",
        json!({ "agent_id": "a1", "session_count": 3, "active_sessions": 1 }),
    ))
    .await
    .unwrap();
    let a1 = h.agent_registry.get("a1").await.expect("a1 is registered");
    assert_eq!(a1.session_count, 3);
}

/// The other half of the same invariant: a connection that never registered
/// has no identity to speak with — not even for an agent the registry
/// knows, because registering is what makes a connection authoritative.
#[tokio::test]
async fn heartbeat_from_a_connection_that_never_registered_is_refused() {
    let mut h = test_handler("").await;
    register_agent_id(&h, "a1", None).await;

    h.handle_message(proto_msg(
        "control.heartbeat",
        json!({ "agent_id": "a1", "session_count": 9, "active_sessions": 9 }),
    ))
    .await
    .unwrap();

    let a1 = h.agent_registry.get("a1").await.expect("a1 is registered");
    assert_eq!(
        a1.session_count, 0,
        "an unregistered connection has no authority to write agent state"
    );
}

/// Advertised addresses decide where P2P clients dial, so a connection
/// registered as `a1` must not be able to point `a2` somewhere else.
#[tokio::test]
async fn address_update_for_another_agent_is_refused() {
    let mut h = test_handler("").await;
    register_agent_connection(&mut h, "a1").await;
    register_agent_id(&h, "a2", None).await;

    h.handle_message(proto_msg(
        "server.agent.address-update",
        json!({
            "agent_id": "a2",
            "addresses": [{ "url": "ws://elsewhere.example:19091/ws", "network_type": "lan" }],
        }),
    ))
    .await
    .unwrap();

    let a2 = h.agent_registry.get("a2").await.expect("a2 is registered");
    assert!(
        a2.addresses.is_empty(),
        "a1's connection must not move a2's advertised addresses"
    );
}

// ---- ownership is a generation, not an identity (#960) ----

/// Two connections on **one** server: one broker, one pair of registries,
/// one client registry.
///
/// `test_handler` gives every handler its own services, which is the right
/// default for a test about one connection. Ownership across connections is
/// exactly the case where both have to be looking at the same records: the
/// second connection's registration clears state the first one wrote, and
/// the first one's late frames are judged against the second one's claim.
async fn connections_on_one_server() -> (ConnectionHandler, ConnectionHandler) {
    let deps = TestDeps::new().await;
    (deps.handler(""), deps.handler(""))
}

/// The claim `server/websocket.rs` makes after every frame from a registered
/// agent connection: the connection that just spoke is the agent's control
/// channel.
///
/// Returns the sender and its receiver, for the tests that claim more than
/// once or watch where a command lands; **keep both alive** — a dropped
/// receiver is a control channel that cannot be sent to.
async fn claim_control_channel(
    h: &ConnectionHandler,
) -> (
    crate::server::outbound::WsMessageSender,
    crate::server::outbound::OutboundReceiver,
) {
    let (sender, rx) = crate::server::outbound::WsMessageSender::new();
    if let Some(agent_id) = h.registered_agent_id() {
        h.command_broker
            .claim_agent(agent_id, h.connection_generation(), sender.clone())
            .await;
    }
    (sender, rx)
}

/// Hand one agent-originated frame to this connection's handler.
///
/// No reply is expected from any of them — a refusal and an applied update
/// are both silent — so the assertions live in the caller, on the state the
/// frame was or was not allowed to move. The frame is built at the call
/// site on purpose: a wire name passed through here would be invisible to
/// `scripts/protocol-gate.mjs`, which is what catches a name that no
/// runtime answers.
async fn report(h: &mut ConnectionHandler, frame: WsFrame) {
    let action = h.handle_message(frame).await.unwrap();
    assert!(matches!(action, HandlerAction::Reply(None)));
}

async fn has_session(h: &ConnectionHandler, session_id: &str) -> bool {
    h.session_registry
        .list()
        .await
        .iter()
        .any(|session| session.session_id == session_id)
}

/// #960, the state-write half: a connection a reconnect has superseded must
/// not write the current agent's state.
///
/// The window is the reconnect's own. The new connection's registration
/// clears the sessions the *previous* agent instance left behind, and the
/// old connection — half closed, not yet reaped, still delivering — reports
/// the session it remembers. Judged by identity alone that report was
/// believed, and the cleared session came back as if the registration had
/// never happened.
#[tokio::test]
async fn a_superseded_connection_cannot_restore_a_cleared_session() {
    let (mut c1, mut c2) = connections_on_one_server().await;

    register_agent_connection(&mut c1, "a1").await;
    let (_sender, _rx) = claim_control_channel(&c1).await;
    report(
        &mut c1,
        proto_msg(
            "server.agent.session-update",
            json!({ "agent_id": "a1", "session_name": "dev", "status": "active", "window_count": 1 }),
        ),
    )
    .await;
    assert!(has_session(&c1, "a1:dev").await, "c1's report is placed");

    // The agent reconnects. Registering clears the previous instance's
    // sessions; the loop claims the agent for the new connection right after
    // — in that order, and both here in the test rather than raced between
    // two tasks.
    register_agent_connection(&mut c2, "a1").await;
    let (_sender2, _rx2) = claim_control_channel(&c2).await;
    assert!(
        !has_session(&c1, "a1:dev").await,
        "re-registration clears the sessions of the agent instance before it"
    );

    // c1's late frame, arriving after all of that.
    report(
        &mut c1,
        proto_msg(
            "server.agent.session-update",
            json!({ "agent_id": "a1", "session_name": "dev", "status": "active", "window_count": 1 }),
        ),
    )
    .await;
    assert!(
        !has_session(&c1, "a1:dev").await,
        "a superseded connection's late report must not restore the cleared session"
    );

    // The refusal is about which connection this is, not about the message:
    // the generation that took the agent over still writes its state.
    report(
        &mut c2,
        proto_msg(
            "server.agent.session-update",
            json!({ "agent_id": "a1", "session_name": "dev", "status": "active", "window_count": 1 }),
        ),
    )
    .await;
    assert!(
        has_session(&c1, "a1:dev").await,
        "the current generation's report must still be placed"
    );
}

/// The same rule for the other three wires an agent writes state with.
///
/// A heartbeat is what keeps an agent online and carries its counts, so a
/// superseded connection's heartbeat is not a stale number — it is the
/// previous agent instance speaking for the current one.
///
/// One test per wire rather than one test over all of them: each wire's
/// check is its own call site, and a test that asserted three refusals in a
/// row would stop at the first one and say nothing about the other two.
#[tokio::test]
async fn a_superseded_connection_cannot_heartbeat() {
    let (mut c1, mut c2) = connections_on_one_server().await;
    register_agent_connection(&mut c1, "a1").await;
    let (_sender, _rx) = claim_control_channel(&c1).await;
    register_agent_connection(&mut c2, "a1").await;
    let (_sender2, _rx2) = claim_control_channel(&c2).await;

    let action = c1
        .handle_message(proto_msg(
            "control.heartbeat",
            json!({ "agent_id": "a1", "session_count": 9, "active_sessions": 9 }),
        ))
        .await
        .unwrap();
    assert!(
        matches!(action, HandlerAction::CloseSuperseded),
        "idle superseded connection must close on heartbeat so a surviving Agent reconnects (#5535)"
    );

    let a1 = c1.agent_registry.get("a1").await.expect("a1 is registered");
    assert_eq!(
        a1.session_count, 0,
        "a superseded connection's heartbeat must not be believed"
    );

    report(
        &mut c2,
        proto_msg(
            "control.heartbeat",
            json!({ "agent_id": "a1", "session_count": 4, "active_sessions": 1 }),
        ),
    )
    .await;
    let a1 = c1.agent_registry.get("a1").await.expect("a1 is registered");
    assert_eq!(
        a1.session_count, 4,
        "the current generation's heartbeat must be believed"
    );
}

/// #5535 + #743: a superseded connection that still owns an in-flight command
/// must stay open across `control.heartbeat` until its response resolves, then
/// close cleanly on the next heartbeat once idle.
#[tokio::test]
async fn superseded_heartbeat_waits_for_in_flight_command_before_closing() {
    let (mut c1, mut c2) = connections_on_one_server().await;
    register_agent_connection(&mut c1, "a1").await;
    let (_sender, _rx) = claim_control_channel(&c1).await;

    let waiter = c1
        .command_broker
        .send_command("a1", "server.session.create", "req-in-flight", json!({}))
        .await;

    register_agent_connection(&mut c2, "a1").await;
    let (_sender2, _rx2) = claim_control_channel(&c2).await;

    // Heartbeat while c1 still owns an in-flight command: refused without
    // writing state, and does NOT close c1 yet so #743 reply can still land.
    let while_busy = c1
        .handle_message(proto_msg(
            "control.heartbeat",
            json!({ "agent_id": "a1", "session_count": 7, "active_sessions": 7 }),
        ))
        .await
        .unwrap();
    assert!(matches!(while_busy, HandlerAction::Reply(None)));
    assert_eq!(c1.agent_registry.get("a1").await.unwrap().session_count, 0);

    // c1 delivers its in-flight command response (#743).
    report(
        &mut c1,
        proto_msg(
            "server.agent.command-response",
            json!({ "request_id": "req-in-flight", "success": true, "session_name": "dev" }),
        ),
    )
    .await;
    let response = tokio::time::timeout(std::time::Duration::from_millis(500), waiter)
        .await
        .expect("in-flight command response must resolve")
        .expect("waiter must receive response");
    assert_eq!(response["success"], json!(true));

    // Now c1 has no remaining pending commands -> next heartbeat closes c1.
    let after_drain = c1
        .handle_message(proto_msg(
            "control.heartbeat",
            json!({ "agent_id": "a1", "session_count": 7, "active_sessions": 7 }),
        ))
        .await
        .unwrap();
    assert!(matches!(after_drain, HandlerAction::CloseSuperseded));
}

/// #5535 + #960: pending commands belonging to the *newer* generation must not
/// keep an older superseded connection alive.
#[tokio::test]
async fn superseded_heartbeat_ignores_newer_generations_pending_commands() {
    let (mut c1, mut c2) = connections_on_one_server().await;
    register_agent_connection(&mut c1, "a1").await;
    let (_sender, _rx) = claim_control_channel(&c1).await;

    register_agent_connection(&mut c2, "a1").await;
    let (_sender2, _rx2) = claim_control_channel(&c2).await;
    let _c2_waiter = c2
        .command_broker
        .send_command("a1", "server.session.create", "req-c2", json!({}))
        .await;

    let action = c1
        .handle_message(proto_msg(
            "control.heartbeat",
            json!({ "agent_id": "a1", "session_count": 5, "active_sessions": 5 }),
        ))
        .await
        .unwrap();
    assert!(matches!(action, HandlerAction::CloseSuperseded));
}

/// The address update decides where P2P clients dial an agent, so it is the
/// one report a stale generation could aim at a *different* host entirely.
#[tokio::test]
async fn a_superseded_connection_cannot_move_the_agents_addresses() {
    let (mut c1, mut c2) = connections_on_one_server().await;
    register_agent_connection(&mut c1, "a1").await;
    let (_sender, _rx) = claim_control_channel(&c1).await;
    register_agent_connection(&mut c2, "a1").await;
    let (_sender2, _rx2) = claim_control_channel(&c2).await;

    report(
        &mut c1,
        proto_msg(
            "server.agent.address-update",
            json!({ "agent_id": "a1", "addresses": [{ "url": "ws://elsewhere.example:19091/ws", "network_type": "lan" }] }),
        ),
    )
    .await;

    let a1 = c1.agent_registry.get("a1").await.expect("a1 is registered");
    assert!(
        !a1.addresses
            .iter()
            .any(|probed| probed.address.url.contains("elsewhere.example")),
        "a superseded connection must not move the agent's addresses"
    );

    report(
        &mut c2,
        proto_msg(
            "server.agent.address-update",
            json!({ "agent_id": "a1", "addresses": [{ "url": "ws://here.example:19091/ws", "network_type": "lan" }] }),
        ),
    )
    .await;
    let a1 = c1.agent_registry.get("a1").await.expect("a1 is registered");
    assert!(
        a1.addresses
            .iter()
            .any(|probed| probed.address.url.contains("here.example")),
        "the current generation's address update must be applied"
    );
}

/// A resize is a *level* pushed to whoever is watching a session, and the
/// session belongs to an agent. A superseded connection's resize would move
/// the screen a client is looking at on behalf of an instance that is gone.
#[tokio::test]
async fn a_superseded_connection_cannot_resize_a_session() {
    use crate::server::outbound::WsMessageSender;

    let (mut c1, mut c2) = connections_on_one_server().await;
    register_agent_connection(&mut c1, "a1").await;
    let (_sender, _rx) = claim_control_channel(&c1).await;
    register_agent_connection(&mut c2, "a1").await;
    let (_sender2, _rx2) = claim_control_channel(&c2).await;

    // A client watching a session of a1's. The client registry is shared, so
    // either connection's broadcast reaches it.
    let (client, mut client_rx) = WsMessageSender::new();
    c1.client_registry
        .register("a1:dev", "client-1", client)
        .await;

    report(
        &mut c1,
        proto_msg(
            "server.agent.terminal-resize",
            json!({ "session_id": "a1:dev", "cols": 120, "rows": 40 }),
        ),
    )
    .await;
    assert!(
        client_rx.try_recv().is_err(),
        "a superseded connection must not resize a session it no longer serves"
    );

    report(
        &mut c2,
        proto_msg(
            "server.agent.terminal-resize",
            json!({ "session_id": "a1:dev", "cols": 100, "rows": 30 }),
        ),
    )
    .await;
    assert!(
        client_rx.try_recv().is_ok(),
        "the current generation's resize must reach the session's client"
    );
}

/// The one wire deliberately left out of the generation rule.
///
/// `server.agent.command-response` answers a request the *Server* sent. A
/// connection that has since been superseded is still the connection the
/// request went to, so its answer is still the answer to that request —
/// refusing it would report "Agent disconnected" for work the agent may
/// already have completed, which is exactly what #743 fixed. The rule the
/// generation check enforces is about whose *state* a connection may write,
/// and a response writes no state: it resolves one waiter.
#[tokio::test]
async fn a_superseded_connection_may_still_answer_an_in_flight_command() {
    let (mut c1, mut c2) = connections_on_one_server().await;
    register_agent_connection(&mut c1, "a1").await;
    let (_sender, _rx) = claim_control_channel(&c1).await;

    // A command the Server sent while c1 was the agent's connection.
    let waiter = c1
        .command_broker
        .send_command("a1", "server.session.create", "req-1", json!({}))
        .await;

    // The agent reconnects; a newer connection takes the agent over.
    register_agent_connection(&mut c2, "a1").await;
    let (_sender2, _rx2) = claim_control_channel(&c2).await;

    report(
        &mut c1,
        proto_msg(
            "server.agent.command-response",
            json!({ "request_id": "req-1", "success": true, "session_name": "dev" }),
        ),
    )
    .await;

    let response = tokio::time::timeout(std::time::Duration::from_millis(500), waiter)
        .await
        .expect("a superseded connection's answer must still resolve the request")
        .expect("the waiter must be resolved with the answer");
    assert_eq!(response["success"], json!(true));
}

/// A liveness verdict is a statement about the *agent*, not about which
/// connection is newest.
///
/// The heartbeat sweep evicts an agent that has gone quiet without dropping
/// its WebSocket. The connection it evicted is still the agent's current
/// generation — nothing newer has claimed it — so its next report is still
/// believed, and the claim the loop makes for it puts its channel back. That
/// recovery is the reason the mark is a high-water mark rather than "the
/// owner, or nothing".
#[tokio::test]
async fn the_current_generation_recovers_after_a_liveness_eviction() {
    let mut h = test_handler("").await;
    register_agent_connection(&mut h, "a1").await;
    let (_sender, _rx) = claim_control_channel(&h).await;

    h.command_broker.evict_agent("a1").await;

    report(
        &mut h,
        proto_msg(
            "control.heartbeat",
            json!({ "agent_id": "a1", "session_count": 4, "active_sessions": 1 }),
        ),
    )
    .await;
    let a1 = h.agent_registry.get("a1").await.expect("a1 is registered");
    assert_eq!(
        a1.session_count, 4,
        "the evicted generation is still the agent's current one, so its report lands"
    );

    // The loop re-claims on the next inbound frame, which is the only way
    // back for an agent that went quiet without reconnecting.
    let (_sender, mut rx) = claim_control_channel(&h).await;
    let _waiter = h
        .command_broker
        .send_command("a1", "server.session.create", "req-1", json!({}))
        .await;
    assert!(
        rx.try_recv().is_ok(),
        "the current generation must recover its control channel after a false eviction"
    );
}

/// Registration is a transition — `Unregistered -> Agent(A)` — and never a
/// rebind.
///
/// What the rebind left behind was a ghost: the broker still claiming `A`
/// from a socket whose handler now remembered only `B`. Nothing released
/// `A` — not the disconnect path, which releases the one id the handler
/// remembers, and not `B`, which no claim ever named.
#[tokio::test]
async fn registering_twice_on_one_connection_is_refused() {
    let mut h = test_handler("").await;
    register_agent_connection(&mut h, "a1").await;
    let (sender, mut rx) = claim_control_channel(&h).await;

    let reply = register(&mut h, "a2").await;
    assert_eq!(
        reply["payload"]["status"], "rejected",
        "a connection that already answers for one agent may not become another"
    );
    assert!(
        h.agent_registry.get("a2").await.is_none(),
        "the refused registration must not create the second agent"
    );
    assert_eq!(
        h.registered_agent_id(),
        Some(&"a1".to_string()),
        "the connection keeps the identity it established"
    );

    // The claim the loop makes after that frame still names a1, which is the
    // point: `a1` is what the disconnect path will release, and what this
    // connection is judged by.
    let agent_id = h.registered_agent_id().unwrap().clone();
    h.command_broker
        .claim_agent(&agent_id, h.connection_generation(), sender)
        .await;
    let _waiter = h
        .command_broker
        .send_command("a1", "server.session.create", "req-1", json!({}))
        .await;
    assert!(
        rx.try_recv().is_ok(),
        "a1 must still be served from this connection — no ghost, and no ghost's replacement"
    );
}

/// A resize names its session and nothing else — there is no `agent_id` in
/// the frame to check — so the session id's own prefix is the identity this
/// wire is judged by.
///
/// This one used to be checked by nothing at all: it parsed, then broadcast
/// to whatever session the payload named. A connection registered as `a1`
/// could therefore move `a2`'s screen.
#[tokio::test]
async fn terminal_resize_for_another_agents_session_is_refused() {
    use crate::server::outbound::WsMessageSender;

    let mut h = test_handler("").await;
    register_agent_connection(&mut h, "a1").await;
    let (_sender, _rx) = claim_control_channel(&h).await;

    let (client, mut client_rx) = WsMessageSender::new();
    h.client_registry
        .register("a2:dev", "client-1", client)
        .await;

    report(
        &mut h,
        proto_msg(
            "server.agent.terminal-resize",
            json!({ "session_id": "a2:dev", "cols": 120, "rows": 40 }),
        ),
    )
    .await;
    assert!(
        client_rx.try_recv().is_err(),
        "a connection registered as a1 must not resize a2's session"
    );

    // Whose session it is, not whether resizes work: the same frame for one
    // of its own still reaches the attached client.
    let (client, mut client_rx) = WsMessageSender::new();
    h.client_registry
        .register("a1:dev", "client-2", client)
        .await;
    report(
        &mut h,
        proto_msg(
            "server.agent.terminal-resize",
            json!({ "session_id": "a1:dev", "cols": 120, "rows": 40 }),
        ),
    )
    .await;
    assert!(
        client_rx.try_recv().is_ok(),
        "a resize for one of its own sessions must still be broadcast"
    );
}

// ---- Git invalidation retirement (#4455) ----

/// The retired Git invalidation input is authenticated and discarded.
///
/// Git Capability V2 package A removed the Agent producer, the Web push and
/// the fanout. An older Agent that still runs may send the legacy frame, so
/// the route stays for a compatibility window: it must be consumed silently
/// and must never reach a connected Web client. The call site also exercises
/// the wire so the Protocol Kernel's "nothing calls it" rule does not treat a
/// deliberately retained legacy input as dead.
#[tokio::test]
async fn legacy_git_invalidation_is_authenticated_and_discarded_without_fanout() {
    use crate::server::outbound::WsMessageSender;

    // One Server, so the unregistered connection below is judged against the
    // same Web-client registry the first connection's broadcast would reach.
    let deps = TestDeps::new().await;
    let mut h = deps.handler("");
    register_agent_connection(&mut h, "a1").await;
    let (_sender, _rx) = claim_control_channel(&h).await;

    let (client, mut client_rx) = WsMessageSender::new();
    let _subscription = h.web_client_registry.subscribe(client, false);

    report(
        &mut h,
        proto_msg(
            "server.agent.git-invalidated",
            json!({ "agent_id": "a1", "session": "a1:dev", "epoch": 1 }),
        ),
    )
    .await;

    // A delivered broadcast crosses a spawned forwarder task, so a bare
    // `try_recv` on a current-thread runtime can run before that task is
    // polled and would pass even if the handler still broadcast. A timed
    // receive gives the forwarder its chance: `Ok(_)` means a frame arrived
    // (or the channel closed), which is exactly the fanout this test forbids.
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(200), client_rx.recv())
            .await
            .is_err(),
        "the retired Git invalidation must not fan out to Web clients"
    );

    // A connection that has not registered an Agent is refused by the same
    // authenticated-input gate every other agent-originated state uses.
    let mut unregistered = deps.handler("");
    report(
        &mut unregistered,
        proto_msg(
            "server.agent.git-invalidated",
            json!({ "agent_id": "a1", "session": "a1:dev", "epoch": 2 }),
        ),
    )
    .await;
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(200), client_rx.recv())
            .await
            .is_err(),
        "an unauthenticated legacy frame must not reach Web clients"
    );
}

// ---- Quick Commands (issue #95, part 3) ----

#[tokio::test]
async fn commands_update() {
    let mut h = test_handler("tok").await;
    // Auth as client
    let _ = h
        .handle_message(proto_msg("server.auth", json!({ "auth_token": "tok" })))
        .await
        .unwrap();
    // Add a command
    let action = h
        .handle_message(proto_msg(
            "server.commands.add",
            json!({ "label": "Old", "command": "old cmd" }),
        ))
        .await
        .unwrap();
    let reply = parse_reply(action);
    let cmd_id = reply["payload"]["id"].as_str().unwrap().to_string();

    // Update it
    let action = h
        .handle_message(proto_msg(
            "server.commands.update",
            json!({ "id": cmd_id, "label": "New", "command": "new cmd" }),
        ))
        .await
        .unwrap();
    let reply = parse_reply(action);
    assert!(reply["payload"]["success"].as_bool().unwrap());

    // List should show updated values
    let action = h
        .handle_message(proto_msg("server.commands.list", json!({})))
        .await
        .unwrap();
    let reply = parse_reply(action);
    let cmds = reply["payload"]["commands"].as_array().unwrap();
    assert_eq!(cmds.len(), 1);
    assert_eq!(cmds[0]["label"], "New");
    assert_eq!(cmds[0]["command"], "new cmd");
}

/// Bind a Session to a set of files the way the canonical set unit does, so
/// the in-use lock tests exercise the durable authority rather than the removed
/// in-memory usage registry.
pub(super) async fn bind_for_test(
    handler: &ConnectionHandler,
    session_id: &str,
    files: &[EnvFileRef],
) {
    let (agent_id, session_name) = session_id.split_once(':').expect("agent:name");
    let now = chrono::Utc::now();
    // A bound Session is a live Session: the in-use lock is filtered through
    // the registry, so the fixture has to say both halves.
    handler
        .session_registry
        .insert_session_if_absent(crate::registry::session::SessionInfo {
            session_id: session_id.to_string(),
            agent_id: agent_id.to_string(),
            session_name: session_name.to_string(),
            status: crate::registry::session::SessionStatus::Detached,
            window_count: 1,
            attached_clients: 0,
            foreground_command: None,
            working_dir: None,
            instance_id: None,
            server_instance_id: None,
            native_session_id: None,
            parent: None,
            metadata: None,
            activity: None,
            activity_epoch: None,
            activity_generation: 0,
            created_at: now,
            last_activity: now,
        })
        .await;
    let profiles = crate::env::binding::materialized_profiles(&[], files, "create");
    handler
        .env_service
        .bindings
        .put(&crate::env::BindingRecord {
            session_id: session_id.to_string(),
            agent_id: agent_id.to_string(),
            desired_revision: 1,
            profiles,
            updated_at: 0,
        })
        .await
        .expect("the test binding is durable");
}

mod control;
mod server_agent_address_update_v1;
mod server_agent_command_response_v1;
mod server_agent_list_v1;
mod server_agent_register_v1;
mod server_agent_session_activity_v1;
mod server_agent_session_update_v1;
mod server_agent_terminal_resize_v1;
mod server_agy_account_v1;
mod server_ai_resources_v1;
mod server_auth_v1;
mod server_commands_add_v1;
mod server_commands_list_v1;
mod server_commands_remove_v1;
mod server_commands_update_v1;
mod server_env_delete_v1;
mod server_env_get_v1;
mod server_env_list_v1;
mod server_env_write_v1;
mod server_image_build_lifecycle_v1;
mod server_memory_v1;
mod server_project_create_v1;
mod server_project_delete_v1;
mod server_project_get_v1;
mod server_project_list_v1;
mod server_project_location_v1;
mod server_project_update_v1;
mod server_session_attach_v1;
mod server_session_create_v1;
mod server_session_env_active_v1;
mod server_session_env_apply_v1;
mod server_session_env_binding_v1;
mod server_session_env_effective_get_v1;
mod server_session_env_query_v1;
mod server_session_env_unset_v1;
mod server_session_kill_v1;
mod server_session_list_v1;
mod server_session_managed_v1;
mod server_session_metadata_v1;
mod server_session_processes_v1;
mod server_session_project_v1;
mod server_session_sandbox_v1;
mod server_timer_v1;
mod server_worker_v1;
mod server_workspace_v1;

// ── Scoped Session id resolution (#4601) ───────────────────────────────────

#[test]
fn the_session_resolver_uses_the_protocol_codec() {
    assert_eq!(
        ConnectionHandler::session_agent_and_name("agent-a:work").expect("legacy"),
        ("agent-a".to_string(), "work".to_string())
    );
    assert_eq!(
        ConnectionHandler::session_agent_and_name("agent-a:work:logs").expect("colon name"),
        ("agent-a".to_string(), "work:logs".to_string())
    );
    assert!(ConnectionHandler::session_agent_and_name("bare-name").is_err());
    assert!(ConnectionHandler::session_agent_and_name(":name").is_err());
    assert!(ConnectionHandler::session_agent_and_name("agent-a:").is_err());
}

#[test]
fn the_session_resolver_refuses_a_scoped_id_rather_than_splitting_it() {
    // A scoped id has no colon; it must be decoded by the per-server route
    // owner, never reinterpreted as a name by this resolver.
    let scoped = nession_protocol::contracts::session::v1::SessionRoute::scoped(
        "agent-a",
        "work",
        "srv_0123456789abcdef0123456789abcdef",
        "$42",
        Some("0f14a5f7-6f2e-4f4b-9a4c-2d3f6c1b8e90".to_string()),
    );
    let id = nession_protocol::contracts::session::v1::encode_session_id(&scoped)
        .expect("encode scoped");
    let error = ConnectionHandler::session_agent_and_name(&id)
        .expect_err("a scoped id is not routable yet");
    assert!(error.contains("scoped"), "{error}");
    for malformed in ["s1_", "s1_!!!", "s1_agent-a:work"] {
        // The last one is a legacy id whose agent id begins with the prefix;
        // it resolves as legacy, not scoped.
        if malformed == "s1_agent-a:work" {
            assert!(
                ConnectionHandler::session_agent_and_name(malformed).is_ok(),
                "a legacy id beginning with the prefix must keep resolving"
            );
        } else {
            assert!(
                ConnectionHandler::session_agent_and_name(malformed).is_err(),
                "{malformed} must be refused"
            );
        }
    }
}

#[tokio::test]
async fn chrome_remote_relay_requires_auth_and_does_not_stamp_browser_client_principal_5767() {
    let mut h = test_handler("tok").await;
    let manifest = ProtocolManifest::from_descriptors(
        "agent-a",
        &[
            nession_protocol::ProtocolDescriptor::new(
                "chrome.auth-status",
                "nession-chrome",
                vec![nession_protocol::ContractDescriptor::new(
                    nession_protocol::ContractVersion::V1,
                    &["chrome.auth-status"],
                )],
            )
            .unwrap(),
            nession_protocol::ProtocolDescriptor::new(
                "chrome.tab-open",
                "nession-chrome",
                vec![nession_protocol::ContractDescriptor::new(
                    nession_protocol::ContractVersion::V1,
                    &["chrome.tab-open"],
                )],
            )
            .unwrap(),
        ],
    );
    register_agent(&h, Some(manifest)).await;

    // Unauthenticated calls remain rejected before reaching the agent.
    let unauth_status = relay_unauthenticated(&mut h, "chrome.auth-status").await;
    assert_eq!(unauth_status["error"], "not_authenticated");
    let unauth_open = relay_unauthenticated(&mut h, "chrome.tab-open").await;
    assert_eq!(unauth_open["error"], "not_authenticated");

    let (sender, mut rx) = crate::server::outbound::WsMessageSender::new();
    let gen = h.command_broker.new_connection_generation();
    let broker = Arc::clone(&h.command_broker);
    broker.claim_agent("agent-a", gen, sender).await;

    h.authenticated_client = true;
    h.browser_client_id = Some("browser-client-5767".to_string());

    let status_reply = {
        let mut task = std::pin::pin!(h.handle_message(proto_msg(
            "chrome.auth-status",
            json!({ "agent_id": "agent-a", "chrome_id": "chr-1" }),
        )));
        let queued = tokio::select! {
            _ = &mut task => panic!("handler returned before agent reply for chrome.auth-status"),
            msg = rx.recv() => msg.expect("relayed frame"),
        };
        let WsFrame::Text(raw) = queued.message else {
            panic!("expected text frame");
        };
        let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert!(
            parsed["payload"].get("authenticated_principal").is_none(),
            "chrome.auth-status must not inject browser_client_id as authenticated_principal"
        );
        let req_id = parsed["payload"]["request_id"].as_str().unwrap();
        assert!(
            broker
                .resolve_command("agent-a", req_id, json!({ "outcome": "ok" }))
                .await
        );
        parse_reply(task.await.unwrap())
    };
    assert_eq!(status_reply["payload"]["outcome"], "ok");

    let mut open_task = std::pin::pin!(h.handle_message(proto_msg(
        "chrome.tab-open",
        json!({
            "agent_id": "agent-a",
            "chrome_id": "chr-1",
            "expected_instance_id": "inst-1",
            "url": "https://example.com"
        }),
    )));
    let queued = tokio::select! {
        _ = &mut open_task => panic!("handler returned before agent reply for chrome.tab-open"),
        msg = rx.recv() => msg.expect("relayed frame"),
    };
    let WsFrame::Text(raw) = queued.message else {
        panic!("expected text frame");
    };
    let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert!(
        parsed["payload"].get("authenticated_principal").is_none(),
        "chrome.tab-open must not inject browser_client_id as authenticated_principal"
    );
    let req_id = parsed["payload"]["request_id"].as_str().unwrap();
    assert!(
        broker
            .resolve_command("agent-a", req_id, json!({ "outcome": "ok" }))
            .await
    );
    let open_reply = parse_reply(open_task.await.unwrap());
    assert_eq!(open_reply["payload"]["outcome"], "ok");
}

// ---- Telemetry Capability handlers (#4851) ----

fn valid_telemetry_doc() -> serde_json::Value {
    json!({
        "revision": 0,
        "enabled": true,
        "policies": {
            "runtime-mem": {
                "id": "runtime-mem",
                "name": "Runtime Memory",
                "revision": 1,
                "enabled": true,
                "local_snapshot": true,
                "interval": { "secs": 30, "nanos": 0 },
                "delivery": "best_effort",
                "temporality": "cumulative",
                "signals": { "metrics": true, "logs": true, "traces": false },
                "destinations": []
            }
        },
        "destinations": {},
        "global_bindings": {
            "runtime": "runtime-mem",
            "business": "runtime-mem"
        },
        "node_overrides": {}
    })
}

async fn authenticate_client_handler(h: &mut ConnectionHandler, token: &str) {
    let _reply = parse_reply(
        h.handle_message(proto_msg("server.auth", json!({ "auth_token": token })))
            .await
            .unwrap(),
    );
    assert!(h.authenticated_client);
}

#[tokio::test]
async fn telemetry_handlers_reject_unauthenticated_clients() {
    let mut h = test_handler("secret-token").await;
    let replies = [
        h.handle_message(proto_msg("server.telemetry.status", json!({})))
            .await
            .unwrap(),
        h.handle_message(proto_msg("server.telemetry.config.get", json!({})))
            .await
            .unwrap(),
        h.handle_message(proto_msg(
            "server.telemetry.config.update",
            json!({ "expected_revision": 0, "document": valid_telemetry_doc(), "secrets": [] }),
        ))
        .await
        .unwrap(),
        h.handle_message(proto_msg(
            "server.telemetry.preview",
            json!({ "document": valid_telemetry_doc() }),
        ))
        .await
        .unwrap(),
        h.handle_message(proto_msg(
            "server.telemetry.test-destination",
            json!({ "destination_id": "d1", "destination": {} }),
        ))
        .await
        .unwrap(),
        h.handle_message(proto_msg("server.telemetry.snapshot", json!({})))
            .await
            .unwrap(),
        h.handle_message(proto_msg("server.telemetry.history", json!({})))
            .await
            .unwrap(),
    ];
    for action in replies {
        let reply = parse_reply(action);
        assert_eq!(reply["payload"]["ok"], false);
        assert_eq!(reply["payload"]["error_kind"], "unauthorized");
    }
}

#[tokio::test]
async fn telemetry_handlers_cover_config_preview_probe_snapshot_and_history() {
    let mut h = test_handler("secret-token").await;
    authenticate_client_handler(&mut h, "secret-token").await;

    // Initial config.get & status
    let got = parse_reply(
        h.handle_message(proto_msg("server.telemetry.config.get", json!({})))
            .await
            .unwrap(),
    );
    assert_eq!(got["payload"]["revision"], 0);

    let st = parse_reply(
        h.handle_message(proto_msg("server.telemetry.status", json!({})))
            .await
            .unwrap(),
    );
    assert_eq!(st["payload"]["history_available"], true);

    // Malformed update payload & invalid doc
    let bad_payload = parse_reply(
        h.handle_message(proto_msg(
            "server.telemetry.config.update",
            json!({ "wrong": 1 }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(bad_payload["payload"]["ok"], false);

    let bad_doc = parse_reply(
        h.handle_message(proto_msg(
            "server.telemetry.config.update",
            json!({ "expected_revision": 0, "document": "not-an-object", "secrets": [] }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(bad_doc["payload"]["ok"], false);

    // Valid update + secret ref + ingest_mode
    let updated = parse_reply(
        h.handle_message(proto_msg(
            "server.telemetry.config.update",
            json!({
                "expected_revision": 0,
                "document": valid_telemetry_doc(),
                "secrets": [{
                    "ref_id": "tok-1",
                    "scheme": "bearer",
                    "header_name": null,
                    "value": "never-expose-me"
                }],
                "ingest_mode": "store_and_forward"
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(updated["payload"]["ok"], true);
    assert_eq!(updated["payload"]["revision"], 1);
    assert!(!updated.to_string().contains("never-expose-me"));

    // Stale revision conflict
    let stale = parse_reply(
        h.handle_message(proto_msg(
            "server.telemetry.config.update",
            json!({
                "expected_revision": 0,
                "document": valid_telemetry_doc(),
                "secrets": []
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(stale["payload"]["ok"], false);

    // Preview: malformed, invalid doc, valid with policy_id impact
    let p_bad = parse_reply(
        h.handle_message(proto_msg("server.telemetry.preview", json!({ "bad": 1 })))
            .await
            .unwrap(),
    );
    assert_eq!(p_bad["payload"]["valid"], false);

    let p_doc = parse_reply(
        h.handle_message(proto_msg(
            "server.telemetry.preview",
            json!({ "document": 42 }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(p_doc["payload"]["valid"], false);

    let p_ok = parse_reply(
        h.handle_message(proto_msg(
            "server.telemetry.preview",
            json!({
                "document": valid_telemetry_doc(),
                "node_id": "server",
                "policy_id": "runtime-mem"
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(p_ok["payload"]["valid"], true);
    assert!(p_ok["payload"]["preview"].is_object());
    assert!(p_ok["payload"]["impact"].is_object());

    // test-destination: malformed, forbidden SSRF metadata IP
    let probe_bad = parse_reply(
        h.handle_message(proto_msg(
            "server.telemetry.test-destination",
            json!({ "bad": true }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(probe_bad["payload"]["ok"], false);

    let probe_ssrf = parse_reply(
        h.handle_message(proto_msg(
            "server.telemetry.test-destination",
            json!({
                "destination_id": "meta",
                "destination": {
                    "endpoint": "http://169.254.169.254/latest/meta-data",
                    "allow_insecure_loopback": false,
                    "signals": { "metrics": true, "logs": false, "traces": false }
                }
            }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(probe_ssrf["payload"]["ok"], false);

    // Local server snapshot
    let snap_srv = parse_reply(
        h.handle_message(proto_msg("server.telemetry.snapshot", json!({})))
            .await
            .unwrap(),
    );
    assert_eq!(snap_srv["payload"]["node_id"], "server");

    // Unregistered agent snapshot -> offline
    let snap_missing = parse_reply(
        h.handle_message(proto_msg(
            "server.telemetry.snapshot",
            json!({ "agent_id": "ghost-agent" }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(snap_missing["payload"]["quality"], "offline");

    // History query
    let hist = parse_reply(
        h.handle_message(proto_msg(
            "server.telemetry.history",
            json!({ "limit": 10 }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(hist["payload"]["history_available"], true);
    assert!(hist["payload"]["events"].is_array());
}

#[tokio::test]
async fn telemetry_agent_status_snapshot_and_reconcile_cover_all_states() {
    let deps = TestDeps::new().await;
    let mut h = deps.handler("secret-token");
    authenticate_client_handler(&mut h, "secret-token").await;

    let ctrl = Arc::clone(h.telemetry_controller());
    let doc: nession_telemetry::TelemetryConfigDocument =
        serde_json::from_value(valid_telemetry_doc()).unwrap();
    let (rev, _) = ctrl
        .apply_config_update(0, doc.clone(), &[], Some("store_only"))
        .await
        .unwrap();
    let mut persisted = doc;
    persisted.revision = rev;

    // 1. Offline agent (stale heartbeat -> check_offline_agents transitions it to Offline)
    register_agent_id(&h, "agent-offline", None).await;
    {
        let mut info = deps.agent_registry.get("agent-offline").await.unwrap();
        info.last_heartbeat = chrono::Utc::now() - chrono::Duration::seconds(3600);
        deps.agent_registry.register(info).await;
        let _ = deps.agent_registry.check_offline_agents().await;
    }
    h.reconcile_agent_telemetry("agent-offline").await;
    let snap_off = parse_reply(
        h.handle_message(proto_msg(
            "server.telemetry.snapshot",
            json!({ "agent_id": "agent-offline" }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(snap_off["payload"]["quality"], "offline");

    // 2. Online agent with manifest lacking telemetry units -> unsupported
    let no_tel_manifest = ProtocolManifest::from_descriptors(
        "nession-agent",
        &[nession_protocol::ProtocolDescriptor::new(
            "agent.ping",
            "nession-agent",
            vec![nession_protocol::ContractDescriptor::new(
                nession_protocol::ContractVersion::V1,
                &["agent.ping"],
            )],
        )
        .unwrap()],
    );
    register_agent_id(&h, "agent-legacy", Some(no_tel_manifest)).await;
    h.reconcile_agent_telemetry_with_doc("agent-legacy", &persisted)
        .await;
    let snap_unsup = parse_reply(
        h.handle_message(proto_msg(
            "server.telemetry.snapshot",
            json!({ "agent_id": "agent-legacy" }),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(snap_unsup["payload"]["quality"], "unsupported");

    // 3. Online agent supporting telemetry, no channel -> pending on reconcile & stale on snapshot
    let tel_manifest = ProtocolManifest::from_descriptors(
        "nession-agent",
        &[
            nession_protocol::ProtocolDescriptor::new(
                "agent.telemetry.apply",
                "nession-agent",
                vec![nession_protocol::ContractDescriptor::new(
                    nession_protocol::ContractVersion::V1,
                    &["agent.telemetry.apply"],
                )],
            )
            .unwrap(),
            nession_protocol::ProtocolDescriptor::new(
                "agent.telemetry.snapshot",
                "nession-agent",
                vec![nession_protocol::ContractDescriptor::new(
                    nession_protocol::ContractVersion::V1,
                    &["agent.telemetry.snapshot"],
                )],
            )
            .unwrap(),
            nession_protocol::ProtocolDescriptor::new(
                "agent.telemetry.status",
                "nession-agent",
                vec![nession_protocol::ContractDescriptor::new(
                    nession_protocol::ContractVersion::V1,
                    &["agent.telemetry.status"],
                )],
            )
            .unwrap(),
        ],
    );
    register_agent_id(&h, "agent-tel", Some(tel_manifest)).await;
    h.reconcile_agent_telemetry_with_doc("agent-tel", &persisted)
        .await;
    let nodes = ctrl.nodes_dto();
    assert!(nodes
        .iter()
        .any(|n| n.node_id == "agent-tel" && n.sync_state == "pending"));

    // 4. Attach broker sender and answer status, apply (ok + error + malformed), and snapshot
    let (sender, mut rx) = crate::server::outbound::WsMessageSender::new();
    let gen = h.command_broker.new_connection_generation();
    let broker = Arc::clone(&deps.command_broker);
    broker.claim_agent("agent-tel", gen, sender).await;

    // status refresh -> applied
    let st_reply = {
        let mut status_task =
            std::pin::pin!(h.handle_message(proto_msg("server.telemetry.status", json!({}))));
        let frame = tokio::select! {
            _ = &mut status_task => panic!("expected agent.telemetry.status dispatch"),
            f = rx.recv() => f.expect("status frame"),
        };
        let WsFrame::Text(raw) = frame.message else {
            panic!("expected text frame");
        };
        let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let req_id = parsed["payload"]["request_id"].as_str().unwrap();
        assert!(
            broker
                .resolve_command(
                    "agent-tel",
                    req_id,
                    json!({
                        "enabled": true,
                        "applied_revision": rev,
                        "plan_generation": 1,
                        "snapshot_quality": "no_data",
                        "scopes": [],
                        "destinations": []
                    })
                )
                .await
        );
        parse_reply(status_task.await.unwrap())
    };
    assert!(st_reply["payload"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n["node_id"] == "agent-tel" && n["sync_state"] == "applied"));

    // snapshot relay success
    let snap_ok = {
        let mut snap_task = std::pin::pin!(h.handle_message(proto_msg(
            "server.telemetry.snapshot",
            json!({ "agent_id": "agent-tel" }),
        )));
        let frame = tokio::select! {
            _ = &mut snap_task => panic!("expected agent.telemetry.snapshot dispatch"),
            f = rx.recv() => f.expect("snapshot frame"),
        };
        let WsFrame::Text(raw) = frame.message else {
            panic!("expected text frame");
        };
        let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let req_id = parsed["payload"]["request_id"].as_str().unwrap();
        assert!(
            broker
                .resolve_command(
                    "agent-tel",
                    req_id,
                    json!({
                        "quality": "no_data",
                        "generation": 1,
                        "age_ms": 0,
                        "truncated": false,
                        "metrics": []
                    })
                )
                .await
        );
        parse_reply(snap_task.await.unwrap())
    };
    assert_eq!(snap_ok["payload"]["node_id"], "agent-tel");
    assert_eq!(snap_ok["payload"]["quality"], "no_data");

    // reconcile apply ACK ok, ACK error, and malformed ACK
    for (ack, expected_state) in [
        (
            json!({
                "ok": true,
                "applied_revision": rev,
                "plan_generation": 1,
                "enabled": true
            }),
            "applied",
        ),
        (
            json!({
                "ok": false,
                "applied_revision": 0,
                "plan_generation": 0,
                "enabled": false,
                "error": "rejected"
            }),
            "error",
        ),
        (json!({ "unexpected": true }), "error"),
    ] {
        let mut rec_task =
            std::pin::pin!(h.reconcile_agent_telemetry_with_doc("agent-tel", &persisted));
        let frame = tokio::select! {
            _ = &mut rec_task => panic!("expected agent.telemetry.apply dispatch"),
            f = rx.recv() => f.expect("apply frame"),
        };
        let WsFrame::Text(raw) = frame.message else {
            panic!("expected text frame");
        };
        let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let req_id = parsed["payload"]["request_id"].as_str().unwrap();
        assert!(broker.resolve_command("agent-tel", req_id, ack).await);
        rec_task.await;
        let nodes = ctrl.nodes_dto();
        assert!(
            nodes
                .iter()
                .any(|n| n.node_id == "agent-tel" && n.sync_state == expected_state),
            "expected sync_state={expected_state}, got {nodes:?}"
        );
    }
}

#[test]
fn telemetry_controller_helpers_cover_ingest_mode_and_bearer_verification() {
    let ctrl = crate::telemetry::ServerTelemetryController::open_default(":memory:").unwrap();
    assert!(!ctrl.verify_ingest_bearer(None));
    assert!(!ctrl.verify_ingest_bearer(Some("Bearer anything")));
    assert!(ctrl.set_ingest_mode("store_only").is_ok());
    assert!(ctrl.set_ingest_mode("forward_only").is_ok());
    assert!(ctrl.set_ingest_mode("store_and_forward").is_ok());
    assert!(ctrl.set_ingest_mode("off").is_ok());
    assert!(ctrl.set_ingest_mode("bogus").is_err());
    assert!(crate::telemetry::ServerTelemetryController::is_valid_class(
        "runtime"
    ));
    assert!(!crate::telemetry::ServerTelemetryController::is_valid_class("INVALID CLASS!"));
    ctrl.set_self_endpoints(vec!["http://127.0.0.1:8080".to_owned()]);
    assert_eq!(ctrl.self_endpoints(), vec!["http://127.0.0.1:8080"]);
    assert!(ctrl.configured_forward_sinks().is_empty());
    let shared = crate::telemetry::shared_default(":memory:").unwrap();
    assert_eq!(shared.status_dto().ingest_mode, "store_only");
}

#[tokio::test]
async fn image_pull_policy_get_fails_closed_when_unauthenticated_and_returns_redacted_summary() {
    use nession_protocol::contracts::image::v1::{
        ImagePullErrorKind, ImagePullPolicyGetResponsePayload,
    };

    let deps = TestDeps::new().await;
    let mut unauth = deps.handler("tok");
    let unauth_reply = parse_reply(
        unauth
            .handle_message(proto_msg("server.image.pull.policy.get", json!({})))
            .await
            .unwrap(),
    );
    let unauth_payload: ImagePullPolicyGetResponsePayload =
        serde_json::from_value(unauth_reply["payload"].clone()).unwrap();
    assert!(!unauth_payload.success);
    assert!(unauth_payload.policy.is_none());
    assert_eq!(
        unauth_payload.error_kind,
        Some(ImagePullErrorKind::Unauthorized)
    );

    // Authenticate and verify empty default fails closed (`enabled: false`).
    let mut authed = deps.handler("tok");
    let _ = authed
        .handle_message(proto_msg("server.auth", json!({ "auth_token": "tok" })))
        .await
        .unwrap();
    let empty_reply = parse_reply(
        authed
            .handle_message(proto_msg("server.image.pull.policy.get", json!({})))
            .await
            .unwrap(),
    );
    let empty_payload: ImagePullPolicyGetResponsePayload =
        serde_json::from_value(empty_reply["payload"].clone()).unwrap();
    assert!(empty_payload.success);
    let empty_policy = empty_payload.policy.expect("policy summary");
    assert!(!empty_policy.enabled);
    assert!(empty_policy.origins.is_empty());
    assert!(empty_policy.redirect_hosts.is_empty());

    // Unknown fields in request payload are rejected.
    let bad_reply = parse_reply(
        authed
            .handle_message(proto_msg(
                "server.image.pull.policy.get",
                json!({ "unexpected": true }),
            ))
            .await
            .unwrap(),
    );
    let bad_payload: ImagePullPolicyGetResponsePayload =
        serde_json::from_value(bad_reply["payload"].clone()).unwrap();
    assert!(!bad_payload.success);
    assert_eq!(
        bad_payload.error_kind,
        Some(ImagePullErrorKind::InvalidReference)
    );

    // Configured policy returns redacted origins/redirect_hosts without credentials.
    deps.image_manager.pull_manager().set_policy(
        crate::image::pull::RegistryOriginPolicy::with_origins(vec![
            crate::image::pull::ApprovedRegistryOrigin {
                authority: "alice:supersecret@ghcr.io".to_string(),
                repository_prefix: Some("bestnathan/".to_string()),
                allow_http: false,
                credential_ref: Some("ghcr-pat".to_string()),
                credential: Some(
                    nession_erofs::registry::RegistryCredential::new("u", "p-secret").unwrap(),
                ),
            },
        ])
        .with_redirect_hosts(vec!["pkg-containers.githubusercontent.com".to_string()]),
    );
    let configured_reply = parse_reply(
        authed
            .handle_message(proto_msg("server.image.pull.policy.get", json!({})))
            .await
            .unwrap(),
    );
    let raw = configured_reply.to_string();
    for forbidden in ["alice", "supersecret", "ghcr-pat", "p-secret"] {
        assert!(
            !raw.contains(forbidden),
            "handler response leaked {forbidden:?}: {raw}"
        );
    }
    let configured_payload: ImagePullPolicyGetResponsePayload =
        serde_json::from_value(configured_reply["payload"].clone()).unwrap();
    assert!(configured_payload.success);
    let policy = configured_payload.policy.expect("configured policy");
    assert!(policy.enabled);
    assert_eq!(policy.origins, vec!["ghcr.io/bestnathan/".to_string()]);
    assert_eq!(
        policy.redirect_hosts,
        vec!["pkg-containers.githubusercontent.com".to_string()]
    );
}
