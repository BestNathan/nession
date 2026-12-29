//! Integration tests for Worker V1 SQLite schema, pure-reference invariants,
//! CAS concurrency, and canonical `PromptComposer` (#5770).

use nession_protocol::contracts::worker::v1::{
    SessionWorkerProvenance, WorkerCleanupPolicy, WorkerCreatePayload, WorkerEnvSelection,
    WorkerLaunchMode, WorkerPermissionScope, WorkerProviderId, WorkerTarget, WorkerWorkRef,
    WorkerWorkRefKind,
};
use nession_server::db::Database;
use nession_server::worker::{PromptComposer, ResolvedWorkContext, WorkerService};
use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};
use std::sync::Arc;

#[tokio::test]
async fn m023_workers_schema_has_no_external_body_columns_or_fk_cascades() {
    let db = Database::new(":memory:").await.expect("open in-memory db");

    let binding_cols = db
        .connection()
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "PRAGMA table_info(work_session_bindings)",
            vec![],
        ))
        .await
        .unwrap();
    let names: Vec<String> = binding_cols
        .iter()
        .map(|row| row.try_get("", "name").unwrap())
        .collect();
    for forbidden in ["title", "body", "state", "url", "labels"] {
        assert!(
            !names.iter().any(|n| n == forbidden),
            "work_session_bindings must not store external field `{forbidden}`"
        );
    }

    let fk_rows = db
        .connection()
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "PRAGMA foreign_key_list(worker_session_provenance)",
            vec![],
        ))
        .await
        .unwrap();
    assert!(
        fk_rows.is_empty(),
        "worker_session_provenance must not cascade-delete on worker removal"
    );
}

#[tokio::test]
async fn worker_service_persists_cas_and_preserves_provenance_on_delete() {
    let db = Arc::new(Database::new(":memory:").await.expect("open in-memory db"));
    let svc = WorkerService::new(Arc::clone(&db));

    let created = svc
        .create(&WorkerCreatePayload {
            worker_id: Some("worker-int-1".to_string()),
            name: "Direct AGY".to_string(),
            description: "Integration test worker".to_string(),
            target: WorkerTarget::Direct {
                agent_id: "agent-1".to_string(),
                working_dir: "/srv/app".to_string(),
            },
            env_selection: WorkerEnvSelection::Replace {
                env_files: vec!["agy.env".to_string()],
            },
            sandbox_profile: None,
            permission_scope: WorkerPermissionScope::WorkspaceWrite,
            provider_id: WorkerProviderId::Agy,
            launch_mode: WorkerLaunchMode::ManagedAcp,
            base_prompt: "Start work.\n{{work}}".to_string(),
            cleanup_policy: WorkerCleanupPolicy::RetainAlways,
            default_timeout_seconds: 300,
        })
        .await
        .unwrap();
    assert_eq!(created.revision, 1);

    let prov = SessionWorkerProvenance {
        origin: "worker".to_string(),
        worker_id: created.worker_id.clone(),
        worker_revision: 1,
        work_ref: Some(WorkerWorkRef {
            kind: WorkerWorkRefKind::Native,
            ref_key: "work-101".to_string(),
        }),
    };
    db.record_worker_session_provenance("agent-1:s1", "inst-1", &prov, 1)
        .await
        .unwrap();

    svc.delete("worker-int-1", 1).await.unwrap();
    assert!(svc.get("worker-int-1").await.unwrap().is_none());

    let loaded = db
        .get_worker_session_provenance_batch(&[("agent-1:s1".to_string(), "inst-1".to_string())])
        .await
        .unwrap();
    assert_eq!(loaded.len(), 1);
}

#[test]
fn prompt_composer_matches_append_and_substitution_rules() {
    let work = ResolvedWorkContext {
        work_ref: WorkerWorkRef {
            kind: WorkerWorkRefKind::Native,
            ref_key: "work-101".to_string(),
        },
        title: "Refactor timer".to_string(),
        status: Some("in_progress".to_string()),
        url: None,
        labels: vec![],
        summary: Some("Use Worker templates".to_string()),
        body: None,
    };

    let appended = PromptComposer::compose("Base.", Some(&work), Some("Extra."));
    assert!(appended.starts_with("Base.\n\n## Work Context\n- Source: native\n- Ref: work-101"));
    assert!(appended.ends_with("\n\n## Additional Instructions\nExtra."));

    let substituted = PromptComposer::compose("Before\n{{work}}\nAfter", Some(&work), None);
    assert!(substituted.contains("Before\n## Work Context\n- Source: native"));
    assert!(substituted.ends_with("\nAfter"));
}
