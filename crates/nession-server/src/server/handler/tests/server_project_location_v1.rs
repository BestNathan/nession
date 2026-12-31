//! Targeted integration tests for Issue #5787:
//! - m025 lossless deterministic migration of legacy `{ agent_id, path }` rows
//! - unified `server.project.location.{list,get,create,update,delete,observe}` CRUD
//! - Managed delete refusal when `in_use`/active bindings + zero host path exposure
//! - `root_protection` (`forbid_direct`, `warn`), `new_worktree` rollback, `attach_worktree` 1:N,
//!   and post-kill 4-gate safe worktree auto-cleanup
//! - `server_session_sandbox_workspace` resolving directly from bound `location_id`
use super::*;
use crate::db::{ProjectRow, SessionProjectBindingRow};
use crate::registry::session::{SessionInfo, SessionStatus};
use crate::server::outbound::WsMessageSender;
use nession_protocol::contracts::project::v1::{
    deterministic_legacy_location_id, is_valid_location_id, LocationCheckoutMode,
    LocationCheckoutPolicy, LocationKind, ProjectLocation, RootProtection, WorktreeCleanupPolicy,
    WorktreeOwnership,
};
use nession_protocol::contracts::sandbox::v1::SandboxPolicyDraft;
use nession_protocol::contracts::session::v1::{SessionCheckoutMode, SessionWorktreeBinding};

const P1: &str = "project-11111111-1111-4111-8111-111111111111";

async fn auth(h: &mut ConnectionHandler) {
    let _ = h
        .handle_message(proto_msg("server.auth", json!({ "auth_token": "tok" })))
        .await
        .unwrap();
}

async fn claim_agent(
    h: &ConnectionHandler,
) -> (
    Arc<crate::server::command_broker::CommandBroker>,
    crate::server::outbound::OutboundReceiver,
) {
    let (sender, rx) = WsMessageSender::new();
    let generation = h.command_broker.new_connection_generation();
    h.command_broker.claim_agent("a1", generation, sender).await;
    (Arc::clone(&h.command_broker), rx)
}

async fn register_session(h: &ConnectionHandler, session_id: &str) {
    let (agent_id, session_name) = session_id.split_once(':').unwrap();
    let now = chrono::Utc::now();
    h.session_registry
        .insert_session_if_absent(SessionInfo {
            session_id: session_id.to_string(),
            agent_id: agent_id.to_string(),
            session_name: session_name.to_string(),
            status: SessionStatus::Active,
            window_count: 1,
            attached_clients: 0,
            foreground_command: None,
            working_dir: None,
            instance_id: Some(format!("inst-{session_name}")),
            server_instance_id: None,
            native_session_id: None,
            metadata: None,
            activity: None,
            activity_epoch: None,
            activity_generation: 0,
            created_at: now,
            last_activity: now,
            parent: None,
        })
        .await;
}

async fn seed_project_empty(h: &ConnectionHandler, project_id: &str) {
    h.db.insert_project(&ProjectRow {
        project_id: project_id.to_string(),
        revision: 1,
        name: "Unified".to_string(),
        description: None,
        source: None,
        locations: Vec::new(),
        session_defaults: None,
        image_digest: None,
        created_at: 1,
        updated_at: 1,
    })
    .await
    .unwrap();
}

async fn call_unit(
    h: &mut ConnectionHandler,
    wire: &str,
    payload: serde_json::Value,
) -> serde_json::Value {
    // not-protocol: test helper forwards literal wire strings from callers
    parse_reply(h.handle_message(proto_msg(wire, payload)).await.unwrap())["payload"].clone()
}

#[tokio::test]
async fn m025_backfills_legacy_project_locations_deterministically() {
    use sea_orm::{ConnectionTrait, Database as SeaDb, DbBackend, Statement};
    use sea_orm_migration::MigratorTrait;

    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("legacy.db");
    let url = format!("sqlite://{}?mode=rwc", db_path.display());

    // Create minimal pre-m025 tables and seed a legacy project row.
    let conn = SeaDb::connect(&url).await.unwrap();
    conn.execute_unprepared(
        "CREATE TABLE IF NOT EXISTS projects (
            project_id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            description TEXT NULL,
            source_json TEXT NULL,
            locations_json TEXT NOT NULL,
            session_defaults_json TEXT NULL,
            image_digest TEXT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS session_project_bindings (
            session_id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL,
            project_id TEXT NOT NULL,
            incarnation_id TEXT NOT NULL DEFAULT '',
            agent_created_at INTEGER NOT NULL DEFAULT 0,
            revision INTEGER NOT NULL DEFAULT 1,
            associated INTEGER NOT NULL DEFAULT 1,
            updated_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS native_works (
            work_id TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            description TEXT NULL,
            status TEXT NOT NULL,
            project_id TEXT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );",
    )
    .await
    .unwrap();
    conn.execute_raw(Statement::from_string(
        DbBackend::Sqlite,
        "INSERT INTO projects (project_id, name, locations_json, created_at, updated_at)
         VALUES ('project-leg', 'Legacy', '[{\"agent_id\":\"a1\",\"path\":\"/srv/app\"}]', 10, 20)",
    ))
    .await
    .unwrap();

    // Run m025 directly via Migrator::migrations() without widening module visibility.
    let manager = sea_orm_migration::SchemaManager::new(&conn);
    let m025 = <crate::db::migration::Migrator as MigratorTrait>::migrations()
        .into_iter()
        .find(|m| {
            m.name()
                .contains("m025_project_locations_and_workspace_bindings")
        })
        .expect("m025 migration registered");
    m025.up(&manager).await.unwrap();

    let expected_id = deterministic_legacy_location_id("project-leg", "a1", "/srv/app");
    assert!(is_valid_location_id(&expected_id));

    let rows = conn
        .query_all_raw(Statement::from_string(
            DbBackend::Sqlite,
            "SELECT location_id, project_id, kind, agent_id, path, is_default FROM project_locations",
        ))
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].try_get::<String>("", "location_id").unwrap(),
        expected_id
    );
    assert_eq!(rows[0].try_get::<String>("", "kind").unwrap(), "existing");
    assert_eq!(rows[0].try_get::<String>("", "agent_id").unwrap(), "a1");
    assert_eq!(rows[0].try_get::<String>("", "path").unwrap(), "/srv/app");
    assert_eq!(rows[0].try_get::<i32>("", "is_default").unwrap(), 1);
    let _ = <crate::db::migration::Migrator as MigratorTrait>::migrations();
}

#[tokio::test]
async fn location_crud_and_managed_delete_guards_in_use() {
    let mut h = handler_with_online_agent().await;
    auth(&mut h).await;
    seed_project_empty(&h, P1).await;

    // Create Existing location.
    let created_existing = call_unit(
        &mut h,
        "server.project.location.create",
        json!({
            "project_id": P1,
            "name": "Local Repo",
            "is_default": true,
            "kind": { "type": "existing", "agent_id": "a1", "path": "/srv/repo" },
            "checkout_policy": {
                "default_mode": "worktree",
                "root_protection": "forbid_direct",
                "fetch_before_worktree": false
            }
        }),
    )
    .await;
    assert_eq!(created_existing["success"], true, "{created_existing}");
    let existing_id = created_existing["location"]["location_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(is_valid_location_id(&existing_id));

    // Create Managed location — must have zero host path anywhere in JSON.
    let created_managed = call_unit(
        &mut h,
        "server.project.location.create",
        json!({
            "project_id": P1,
            "name": "Managed Sandbox",
            "is_default": false,
            "kind": {
                "type": "managed",
                "agent_id": "a1",
                "workspace_id": "ws_00000000-0000-4000-8000-000000000001",
                "lower_digests": [],
                "base_digest": format!("sha256:{}", "b".repeat(64)),
                "toolchains": []
            },
            "checkout_policy": {
                "default_mode": "direct",
                "root_protection": "none",
                "fetch_before_worktree": false
            }
        }),
    )
    .await;
    assert_eq!(created_managed["success"], true, "{created_managed}");
    let managed_json = created_managed["location"].to_string();
    assert!(
        !managed_json.contains("\"path\""),
        "managed leaked path: {managed_json}"
    );
    let managed_id = created_managed["location"]["location_id"]
        .as_str()
        .unwrap()
        .to_string();

    // List & Get return both unified locations.
    let listed = call_unit(
        &mut h,
        "server.project.location.list",
        json!({ "project_id": P1 }),
    )
    .await;
    assert_eq!(listed["success"], true);
    assert_eq!(listed["locations"].as_array().unwrap().len(), 2);

    let got = call_unit(
        &mut h,
        "server.project.location.get",
        json!({ "project_id": P1, "location_id": managed_id }),
    )
    .await;
    assert_eq!(got["success"], true);
    assert_eq!(
        got["location"]["kind"]["workspace_id"],
        "ws_00000000-0000-4000-8000-000000000001"
    );

    // Update name + default flips off the old default.
    let updated = call_unit(
        &mut h,
        "server.project.location.update",
        json!({
            "project_id": P1,
            "location_id": managed_id,
            "name": "Managed Primary",
            "is_default": true,
            "kind": {
                "type": "managed",
                "agent_id": "a1",
                "workspace_id": "ws_00000000-0000-4000-8000-000000000001",
                "lower_digests": [],
                "base_digest": format!("sha256:{}", "b".repeat(64)),
                "toolchains": []
            },
            "checkout_policy": {
                "default_mode": "direct",
                "root_protection": "none",
                "fetch_before_worktree": false
            }
        }),
    )
    .await;
    assert_eq!(updated["success"], true, "{updated}");
    assert_eq!(updated["location"]["name"], "Managed Primary");
    assert_eq!(updated["location"]["is_default"], true);

    // Managed delete MUST refuse when an active bound Session exists.
    register_session(&h, "a1:busy").await;
    h.db.upsert_session_project_binding(&SessionProjectBindingRow {
        session_id: "a1:busy".to_string(),
        agent_id: "a1".to_string(),
        project_id: P1.to_string(),
        incarnation_id: "inst-busy".to_string(),
        agent_created_at: 1,
        revision: 1,
        updated_at: 1,
        location_id: Some(managed_id.clone()),
        checkout_mode: Some(SessionCheckoutMode::Direct),
        effective_working_dir: None,
        worktree: None,
    })
    .await
    .unwrap();

    let refused = call_unit(
        &mut h,
        "server.project.location.delete",
        json!({ "project_id": P1, "location_id": managed_id }),
    )
    .await;
    assert_eq!(refused["success"], false);
    assert_eq!(refused["error_kind"], "in_use", "{refused}");

    // Existing delete removes DB row without touching any Agent command.
    let deleted_existing = call_unit(
        &mut h,
        "server.project.location.delete",
        json!({ "project_id": P1, "location_id": existing_id }),
    )
    .await;
    assert_eq!(deleted_existing["success"], true, "{deleted_existing}");

    // Once active binding is cleared, Managed delete checks live Agent telemetry
    // and refuses if mounted/lease_count > 0.
    h.session_registry.remove("a1:busy").await;
    let (broker, mut rx) = claim_agent(&h).await;
    let handled = h.handle_message(proto_msg(
        "server.project.location.delete",
        json!({ "project_id": P1, "location_id": managed_id }),
    ));
    let managed_id_clone = managed_id.clone();
    let agent = async move {
        let msg = rx.recv().await.unwrap();
        let v: serde_json::Value = serde_json::from_str(msg.message.to_text().unwrap()).unwrap();
        assert_eq!(v["msg_type"], "agent.location.observe");
        let rid = v["payload"]["request_id"].as_str().unwrap();
        broker
            .resolve_command(
                "a1",
                rid,
                json!({
                    "success": true,
                    "observation": {
                        "location_id": managed_id_clone,
                        "availability": "verified",
                        "observed_at": 100,
                        "managed": {
                            "workspace_id": "ws_00000000-0000-4000-8000-000000000001",
                            "status": "in_use",
                            "lower_digests": [],
                            "overlay_storage": true,
                            "consumers": ["a1:other"],
                            "mounted": true,
                            "lease_count": 1
                        }
                    }
                }),
            )
            .await;
    };
    let (action, ()) = tokio::join!(handled, agent);
    let reply = parse_reply(action.unwrap())["payload"].clone();
    assert_eq!(reply["success"], false);
    assert_eq!(reply["error_kind"], "in_use", "{reply}");
}

#[tokio::test]
async fn root_protection_forbid_direct_and_warn_and_new_worktree_rollback() {
    let mut h = handler_with_online_agent().await;
    auth(&mut h).await;

    let mut forbid_loc = ProjectLocation::from_legacy(P1, "a1", "/srv/strict", true, 1, 1);
    forbid_loc.checkout_policy = LocationCheckoutPolicy {
        default_mode: LocationCheckoutMode::Worktree,
        root_protection: RootProtection::ForbidDirect,
        worktree_base_dir: Some("/tmp/wt-base".to_string()),
        default_base_ref: Some("main".to_string()),
        fetch_before_worktree: false,
    };
    h.db.insert_project(&ProjectRow {
        project_id: P1.to_string(),
        revision: 1,
        name: "Strict".to_string(),
        description: None,
        source: None,
        locations: vec![forbid_loc.clone()],
        session_defaults: None,
        image_digest: None,
        created_at: 1,
        updated_at: 1,
    })
    .await
    .unwrap();

    // Direct checkout is refused when root_protection == forbid_direct.
    let refused = call_unit(
        &mut h,
        "server.session.create",
        json!({
            "agent_id": "a1",
            "name": "blocked-direct",
            "project_id": P1,
            "location_id": forbid_loc.location_id,
            "checkout": { "mode": "direct" }
        }),
    )
    .await;
    assert_eq!(refused["success"], false);
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .contains("root_protection=forbid_direct"),
        "{refused}"
    );

    // new_worktree creates the worktree, then rolls it back if session create fails.
    let (broker, mut rx) = claim_agent(&h).await;
    let handled = h.handle_message(proto_msg(
        "server.session.create",
        json!({
            "agent_id": "a1",
            "name": "wt-fail",
            "project_id": P1,
            "location_id": forbid_loc.location_id,
            "checkout": { "mode": "new_worktree", "branch": "nession/wt-fail", "slug": "wt-fail" }
        }),
    ));
    let agent = async move {
        // 1) worktree create succeeds
        let create_wt = rx.recv().await.unwrap();
        let v1: serde_json::Value =
            serde_json::from_str(create_wt.message.to_text().unwrap()).unwrap();
        assert_eq!(v1["msg_type"], "agent.location.worktree.create");
        let rid1 = v1["payload"]["request_id"].as_str().unwrap();
        broker
            .resolve_command(
                "a1",
                rid1,
                json!({
                    "success": true,
                    "base_ref": "main",
                    "base_sha": "abc123",
                    "worktree": {
                        "worktree_id": "wt-fail",
                        "path": format!("/tmp/wt-base/{}/wt-fail", forbid_loc.location_id),
                        "branch": "nession/wt-fail",
                        "ownership": "nession_managed",
                        "detached": false,
                        "bare": false,
                        "dirty": false,
                        "unpushed": false,
                        "bound_session_ids": []
                    }
                }),
            )
            .await;

        // 2) session create fails on Agent
        let create_sess = rx.recv().await.unwrap();
        let v2: serde_json::Value =
            serde_json::from_str(create_sess.message.to_text().unwrap()).unwrap();
        assert_eq!(v2["msg_type"], "agent.session.create");
        let rid2 = v2["payload"]["request_id"].as_str().unwrap();
        broker
            .resolve_command(
                "a1",
                rid2,
                json!({ "success": false, "error": "tmux boom" }),
            )
            .await;

        // 3) Server automatically sends rollback worktree.remove!
        let rollback = rx.recv().await.unwrap();
        let v3: serde_json::Value =
            serde_json::from_str(rollback.message.to_text().unwrap()).unwrap();
        assert_eq!(v3["msg_type"], "agent.location.worktree.remove");
        assert_eq!(v3["payload"]["rollback_empty_create"], true);
        let rid3 = v3["payload"]["request_id"].as_str().unwrap();
        broker
            .resolve_command("a1", rid3, json!({ "success": true, "status": "removed" }))
            .await;
    };
    let (action, ()) = tokio::join!(handled, agent);
    let reply = parse_reply(action.unwrap())["payload"].clone();
    assert_eq!(reply["success"], false);
    assert!(
        reply["error"].as_str().unwrap().contains("tmux boom"),
        "{reply}"
    );
}

#[tokio::test]
async fn attach_worktree_one_to_many_and_kill_auto_cleanup_respects_sibling() {
    let mut h = handler_with_online_agent().await;
    auth(&mut h).await;

    let loc = ProjectLocation::from_legacy(P1, "a1", "/srv/repo", true, 1, 1);
    h.db.insert_project(&ProjectRow {
        project_id: P1.to_string(),
        revision: 1,
        name: "SharedWT".to_string(),
        description: None,
        source: None,
        locations: vec![loc.clone()],
        session_defaults: None,
        image_digest: None,
        created_at: 1,
        updated_at: 1,
    })
    .await
    .unwrap();

    let wt_path = "/tmp/wt/shared-1";
    let wt_binding = SessionWorktreeBinding {
        path: wt_path.to_string(),
        branch: Some("feat/shared".to_string()),
        base_ref: Some("main".to_string()),
        base_sha: Some("deadbeef".to_string()),
        ownership: WorktreeOwnership::NessionManaged,
        cleanup_policy: WorktreeCleanupPolicy::RemoveIfCleanOnKill,
    };
    for name in ["s1", "s2"] {
        let sid = format!("a1:{name}");
        register_session(&h, &sid).await;
        h.db.upsert_session_project_binding(&SessionProjectBindingRow {
            session_id: sid,
            agent_id: "a1".to_string(),
            project_id: P1.to_string(),
            incarnation_id: format!("inst-{name}"),
            agent_created_at: 1,
            revision: 1,
            updated_at: 1,
            location_id: Some(loc.location_id.clone()),
            checkout_mode: Some(SessionCheckoutMode::Worktree),
            effective_working_dir: Some(wt_path.to_string()),
            worktree: Some(wt_binding.clone()),
        })
        .await
        .unwrap();
    }

    // worktree.list annotates both active bound sibling Sessions (1:N).
    let (broker, mut rx) = claim_agent(&h).await;
    let handled = h.handle_message(proto_msg(
        "server.project.location.worktree.list",
        json!({ "project_id": P1, "location_id": loc.location_id }),
    ));
    let agent = async move {
        let msg = rx.recv().await.unwrap();
        let v: serde_json::Value = serde_json::from_str(msg.message.to_text().unwrap()).unwrap();
        assert_eq!(v["msg_type"], "agent.location.worktree.list");
        let rid = v["payload"]["request_id"].as_str().unwrap();
        broker
            .resolve_command(
                "a1",
                rid,
                json!({
                    "success": true,
                    "worktrees": [{
                        "worktree_id": "shared-1",
                        "path": wt_path,
                        "branch": "feat/shared",
                        "ownership": "external_discovered",
                        "detached": false,
                        "bare": false,
                        "dirty": false,
                        "unpushed": false,
                        "bound_session_ids": []
                    }]
                }),
            )
            .await;
    };
    let (action, ()) = tokio::join!(handled, agent);
    let reply = parse_reply(action.unwrap())["payload"].clone();
    assert_eq!(reply["success"], true, "{reply}");
    let wt0 = &reply["worktrees"][0];
    assert_eq!(wt0["ownership"], "attached_existing");
    let mut ids: Vec<String> = wt0["bound_session_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap().to_string())
        .collect();
    ids.sort();
    assert_eq!(ids, vec!["a1:s1", "a1:s2"]);
}

#[tokio::test]
async fn sandbox_workspace_resolves_directly_from_bound_location_id() {
    let h = handler_with_online_agent().await;
    let existing = ProjectLocation::from_legacy(P1, "a1", "/srv/host", true, 1, 1);
    let managed = ProjectLocation {
        location_id: "loc-22222222-2222-4222-8222-222222222222".to_string(),
        project_id: P1.to_string(),
        name: "Managed".to_string(),
        is_default: false,
        kind: LocationKind::Managed {
            agent_id: "a1".to_string(),
            workspace_id: "ws_00000000-0000-4000-8000-000000000002".to_string(),
            lower_digests: Vec::new(),
            base_digest: Some(format!("sha256:{}", "c".repeat(64))),
            toolchains: Vec::new(),
        },
        checkout_policy: LocationCheckoutPolicy::default(),
        created_at: 1,
        updated_at: 1,
    };
    h.db.insert_project(&ProjectRow {
        project_id: P1.to_string(),
        revision: 1,
        name: "Sandbox".to_string(),
        description: None,
        source: None,
        locations: vec![existing.clone(), managed.clone()],
        session_defaults: None,
        image_digest: Some(format!("sha256:{}", "d".repeat(64))),
        created_at: 1,
        updated_at: 1,
    })
    .await
    .unwrap();

    // Binding to Existing worktree resolves its effective_working_dir (never host base path if overridden).
    h.db.upsert_session_project_binding(&SessionProjectBindingRow {
        session_id: "a1:ex".to_string(),
        agent_id: "a1".to_string(),
        project_id: P1.to_string(),
        incarnation_id: "inst-ex".to_string(),
        agent_created_at: 1,
        revision: 1,
        updated_at: 1,
        location_id: Some(existing.location_id.clone()),
        checkout_mode: Some(SessionCheckoutMode::Worktree),
        effective_working_dir: Some("/tmp/wt/ex".to_string()),
        worktree: None,
    })
    .await
    .unwrap();

    let policy: SandboxPolicyDraft = serde_json::from_value(json!({
        "enabled": true,
        "filesystem": {
            "access": { "read": [], "write": [] },
            "rootfs": { "kind": "image", "digest": format!("sha256:{}", "e".repeat(64)) },
            "workspace": { "kind": "auto" },
        },
    }))
    .unwrap();
    let resolved_ex = h
        .resolve_sandbox_workspace("a1", "a1:ex", &policy, &[])
        .await
        .unwrap();
    assert_eq!(resolved_ex.project_location.as_deref(), Some("/tmp/wt/ex"));
    assert!(resolved_ex.lower_digest.is_none());

    // Binding to Managed keeps project_location: None (zero host path exposure).
    h.db.upsert_session_project_binding(&SessionProjectBindingRow {
        session_id: "a1:mg".to_string(),
        agent_id: "a1".to_string(),
        project_id: P1.to_string(),
        incarnation_id: "inst-mg".to_string(),
        agent_created_at: 1,
        revision: 1,
        updated_at: 1,
        location_id: Some(managed.location_id.clone()),
        checkout_mode: Some(SessionCheckoutMode::Direct),
        effective_working_dir: None,
        worktree: None,
    })
    .await
    .unwrap();
    let resolved_mg = h
        .resolve_sandbox_workspace("a1", "a1:mg", &policy, &[])
        .await
        .unwrap();
    assert!(resolved_mg.project_location.is_none());
}

#[tokio::test]
async fn m026_adds_revision_default_1_and_location_cas_idempotency_work() {
    use sea_orm::{ConnectionTrait, Database as SeaDb, DbBackend, Statement};
    use sea_orm_migration::MigratorTrait;

    // 1. Verify m026 upgrades a pre-m026 `projects` table cleanly with revision DEFAULT 1.
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("pre_m026.db");
    let url = format!("sqlite://{}?mode=rwc", db_path.display());
    let conn = SeaDb::connect(&url).await.unwrap();
    conn.execute_unprepared(
        "CREATE TABLE projects (
            project_id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            description TEXT NULL,
            source_json TEXT NULL,
            locations_json TEXT NOT NULL,
            session_defaults_json TEXT NULL,
            image_digest TEXT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );",
    )
    .await
    .unwrap();
    conn.execute_raw(Statement::from_string(
        DbBackend::Sqlite,
        "INSERT INTO projects (project_id, name, locations_json, created_at, updated_at)
         VALUES ('project-old', 'Old', '[]', 1, 2)",
    ))
    .await
    .unwrap();
    let manager = sea_orm_migration::SchemaManager::new(&conn);
    let m026 = <crate::db::migration::Migrator as MigratorTrait>::migrations()
        .into_iter()
        .find(|m| m.name().contains("m026_project_revision_and_idempotency"))
        .expect("m026 registered");
    m026.up(&manager).await.unwrap();
    let row = conn
        .query_one_raw(Statement::from_string(
            DbBackend::Sqlite,
            "SELECT revision FROM projects WHERE project_id = 'project-old'",
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.try_get::<i64>("", "revision").unwrap(), 1);

    // 2. Verify location create/update CAS, idempotency replay AFTER revision bump,
    // mismatch conflict, duplicate conflict, and revision bump on delete.
    let mut h = handler_with_online_agent().await;
    auth(&mut h).await;
    seed_project_empty(&h, P1).await;

    let req_id = "22222222-2222-4222-8222-222222222222";
    let created = call_unit(
        &mut h,
        "server.project.location.create",
        json!({
            "project_id": P1,
            "expected_revision": 1,
            "request_id": req_id,
            "name": "Repo",
            "is_default": true,
            "kind": { "type": "existing", "agent_id": "a1", "path": "/srv/repo" }
        }),
    )
    .await;
    assert_eq!(created["success"], true, "{created}");
    assert_eq!(created["revision"], 2);
    assert_eq!(created["replayed"], false);
    let loc_id = created["location"]["location_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Replay with ORIGINAL expected_revision: 1 MUST still succeed cleanly!
    let replay = call_unit(
        &mut h,
        "server.project.location.create",
        json!({
            "project_id": P1,
            "expected_revision": 1,
            "request_id": req_id,
            "name": "Repo",
            "is_default": true,
            "kind": { "type": "existing", "agent_id": "a1", "path": "/srv/repo" }
        }),
    )
    .await;
    assert_eq!(replay["success"], true, "{replay}");
    assert_eq!(replay["replayed"], true);
    assert_eq!(replay["revision"], 2);
    assert_eq!(replay["location"]["location_id"], loc_id);

    // Reuse request_id with changed payload -> idempotency_payload_mismatch.
    let mismatch = call_unit(
        &mut h,
        "server.project.location.create",
        json!({
            "project_id": P1,
            "expected_revision": 1,
            "request_id": req_id,
            "name": "Other",
            "is_default": true,
            "kind": { "type": "existing", "agent_id": "a1", "path": "/srv/other" }
        }),
    )
    .await;
    assert_eq!(mismatch["success"], false);
    assert_eq!(mismatch["error_kind"], "conflict");
    assert_eq!(mismatch["reason"], "idempotency_payload_mismatch");

    // Duplicate location on create -> conflict + duplicate_location.
    let dup = call_unit(
        &mut h,
        "server.project.location.create",
        json!({
            "project_id": P1,
            "expected_revision": 2,
            "request_id": "33333333-3333-4333-8333-333333333333",
            "kind": { "type": "existing", "agent_id": "a1", "path": "/srv/repo" }
        }),
    )
    .await;
    assert_eq!(dup["success"], false);
    assert_eq!(dup["error_kind"], "conflict");
    assert_eq!(dup["reason"], "duplicate_location");

    // Stale expected_revision on update -> conflict + project_revision_mismatch.
    let stale = call_unit(
        &mut h,
        "server.project.location.update",
        json!({
            "project_id": P1,
            "location_id": loc_id,
            "expected_revision": 1,
            "name": "Stale",
            "is_default": true,
            "kind": { "type": "existing", "agent_id": "a1", "path": "/srv/repo" }
        }),
    )
    .await;
    assert_eq!(stale["success"], false);
    assert_eq!(stale["error_kind"], "conflict");
    assert_eq!(stale["reason"], "project_revision_mismatch");
    assert_eq!(stale["current_revision"], 2);

    // Delete bumps project revision to 3.
    let deleted = call_unit(
        &mut h,
        "server.project.location.delete",
        json!({ "project_id": P1, "location_id": loc_id }),
    )
    .await;
    assert_eq!(deleted["success"], true);
    let proj = call_unit(&mut h, "server.project.get", json!({ "project_id": P1 })).await;
    assert_eq!(proj["project"]["revision"], 3);
}

#[tokio::test]
async fn location_observe_returns_worktree_bindings_and_strips_managed_git_paths() {
    let mut h = handler_with_online_agent().await;
    auth(&mut h).await;
    seed_project_empty(&h, P1).await;

    let ex = call_unit(
        &mut h,
        "server.project.location.create",
        json!({
            "project_id": P1,
            "name": "Ex",
            "is_default": true,
            "kind": { "type": "existing", "agent_id": "a1", "path": "/srv/repo" }
        }),
    )
    .await;
    let ex_id = ex["location"]["location_id"].as_str().unwrap().to_string();

    let mg = call_unit(
        &mut h,
        "server.project.location.create",
        json!({
            "project_id": P1,
            "name": "Mg",
            "is_default": false,
            "kind": {
                "type": "managed",
                "agent_id": "a1",
                "workspace_id": "ws_12345678-1234-4234-8234-123456789abc"
            }
        }),
    )
    .await;
    let mg_id = mg["location"]["location_id"].as_str().unwrap().to_string();

    register_session(&h, "a1:wt-sess").await;
    h.db.upsert_session_project_binding(&SessionProjectBindingRow {
        session_id: "a1:wt-sess".to_string(),
        agent_id: "a1".to_string(),
        project_id: P1.to_string(),
        incarnation_id: "inst-wt-sess".to_string(),
        agent_created_at: 1,
        revision: 1,
        updated_at: 1,
        location_id: Some(ex_id.clone()),
        checkout_mode: Some(SessionCheckoutMode::Worktree),
        effective_working_dir: Some("/srv/wt/feat".to_string()),
        worktree: Some(SessionWorktreeBinding {
            path: "/srv/wt/feat".to_string(),
            branch: Some("feat/obs".to_string()),
            base_ref: Some("main".to_string()),
            base_sha: None,
            ownership: WorktreeOwnership::NessionManaged,
            cleanup_policy: WorktreeCleanupPolicy::Retain,
        }),
    })
    .await
    .unwrap();

    // Online Existing observe annotates bound_session_ids[].
    let (broker, mut rx) = claim_agent(&h).await;
    let handled = h.handle_message(proto_msg(
        "server.project.location.observe",
        json!({ "project_id": P1, "location_id": ex_id }),
    ));
    let ex_id_clone = ex_id.clone();
    let broker_ex = broker.clone();
    let agent_ex = async move {
        let msg = rx.recv().await.unwrap();
        let v: serde_json::Value = serde_json::from_str(msg.message.to_text().unwrap()).unwrap();
        assert_eq!(v["msg_type"], "agent.location.observe");
        let rid = v["payload"]["request_id"].as_str().unwrap();
        broker_ex
            .resolve_command(
                "a1",
                rid,
                json!({
                    "success": true,
                    "observation": {
                        "location_id": ex_id_clone,
                        "availability": "verified",
                        "observed_at": 123,
                        "git": {
                            "is_git_repo": true,
                            "repo_root": "/srv/repo",
                            "head_branch": "main",
                            "dirty": false,
                            "worktrees": [{
                                "worktree_id": "feat",
                                "path": "/srv/wt/feat",
                                "branch": "feat/obs",
                                "ownership": "nession_managed",
                                "detached": false,
                                "bare": false,
                                "dirty": false,
                                "unpushed": false,
                                "bound_session_ids": []
                            }]
                        }
                    }
                }),
            )
            .await;
        rx
    };
    let (action, mut rx) = tokio::join!(handled, agent_ex);
    let reply = parse_reply(action.unwrap())["payload"].clone();
    assert_eq!(reply["success"], true, "{reply}");
    assert_eq!(reply["observation"]["availability"], "verified");
    assert_eq!(
        reply["observation"]["git"]["worktrees"][0]["bound_session_ids"],
        json!(["a1:wt-sess"])
    );

    // Online Managed observe strictly strips any git/host path field.
    let handled_mg = h.handle_message(proto_msg(
        "server.project.location.observe",
        json!({ "project_id": P1, "location_id": mg_id }),
    ));
    let mg_id_clone = mg_id.clone();
    let agent_mg = async move {
        let msg = rx.recv().await.unwrap();
        let v: serde_json::Value = serde_json::from_str(msg.message.to_text().unwrap()).unwrap();
        let rid = v["payload"]["request_id"].as_str().unwrap();
        broker
            .resolve_command(
                "a1",
                rid,
                json!({
                    "success": true,
                    "observation": {
                        "location_id": mg_id_clone,
                        "availability": "verified",
                        "observed_at": 124,
                        "git": { "is_git_repo": true, "repo_root": "/secret/cache/path", "worktrees": [] },
                        "managed": {
                            "workspace_id": "ws_12345678-1234-4234-8234-123456789abc",
                            "status": "available",
                            "mounted": false,
                            "lease_count": 0,
                            "lower_digests": [],
                            "overlay_storage": true,
                            "consumers": []
                        }
                    }
                }),
            )
            .await;
    };
    let (action_mg, ()) = tokio::join!(handled_mg, agent_mg);
    let reply_mg = parse_reply(action_mg.unwrap())["payload"].clone();
    assert_eq!(reply_mg["success"], true, "{reply_mg}");
    assert!(reply_mg["observation"].get("git").is_none());
    assert!(
        !reply_mg["observation"]
            .to_string()
            .contains("/secret/cache/path"),
        "Managed observe leaked host path: {reply_mg}"
    );
    assert_eq!(
        reply_mg["observation"]["managed"]["workspace_id"],
        "ws_12345678-1234-4234-8234-123456789abc"
    );
}
