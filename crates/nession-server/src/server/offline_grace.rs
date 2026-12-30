//! Heartbeat-offline grace cleanup (#2997).
//!
//! The heartbeat sweep marks silent Agents Offline and schedules cleanup for
//! each Online→Offline transition. Cleanup belongs to *that* transition: it
//! captures the Agent's offline episode generation and, after the grace period,
//! asks the registry to claim the same episode again before removing anything.
//!
//! The claim is the registry's per-Agent liveness gate. A heartbeat or
//! registration that turns the Agent back Online either wins the gate — and the
//! cleanup then finds the episode over and removes nothing — or waits until the
//! cleanup has finished. There is no window in which a heartbeat can restore the
//! Agent while the removal runs, so an earlier episode's timeout can never
//! delete Sessions that belong to a later, independent offline interval or to a
//! Session that a concurrent recovery just restored.
//!
//! The 30-second policy itself is unchanged (#20/#91); this module only binds it
//! to the episode it was scheduled for.

use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tracing::{error, info};

use crate::db::Database;
use crate::env::EnvService;
use crate::registry::agent::AgentDeleteClaim;
use crate::registry::{AgentRegistry, AgentStatus, OfflineCleanupGuard, SessionRegistry};
use crate::server::command_broker::CommandBroker;
use crate::server::WebClientRegistry;

/// The accepted grace interval (#20/#91): an Agent that has been continuously
/// Offline for this long has its Sessions removed.
pub const OFFLINE_GRACE: std::time::Duration = std::time::Duration::from_secs(30);

/// Wait out the grace interval and clean up the offline episode that scheduled
/// this task.
///
/// Called by the heartbeat sweep, once per Online→Offline transition.
pub async fn schedule_expired_offline_cleanup(
    agent_registry: Arc<AgentRegistry>,
    session_registry: Arc<SessionRegistry>,
    env_service: Arc<EnvService>,
    web_client_registry: Arc<WebClientRegistry>,
    agent_id: String,
    offline_generation: u64,
    stop: CancellationToken,
) {
    tokio::select! {
        biased;
        _ = stop.cancelled() => return,
        _ = tokio::time::sleep(OFFLINE_GRACE) => {}
    }
    clean_up_expired_offline_agent(
        &agent_registry,
        &session_registry,
        &env_service,
        &web_client_registry,
        &agent_id,
        offline_generation,
    )
    .await;
}

/// Remove the Sessions (and their Environment Binding state) of the Agent whose
/// offline episode `offline_generation` has expired.
///
/// Returns `false` — and removes nothing — when the Agent is no longer in that
/// episode: it recovered, re-registered, or a later offline interval began. The
/// registry's claim is held across the removal, so that decision cannot be
/// invalidated between the eligibility check and the destructive boundary.
pub async fn clean_up_expired_offline_agent(
    agent_registry: &Arc<AgentRegistry>,
    session_registry: &Arc<SessionRegistry>,
    env_service: &Arc<EnvService>,
    web_client_registry: &Arc<WebClientRegistry>,
    agent_id: &str,
    offline_generation: u64,
) -> bool {
    let Some(claim) = agent_registry
        .begin_offline_cleanup(agent_id, offline_generation)
        .await
    else {
        return false;
    };

    info!(
        "Cleaning sessions for offline agent {} (grace period expired)",
        agent_id
    );
    remove_expired_offline_agent_sessions(
        &claim,
        session_registry,
        env_service,
        web_client_registry,
        agent_id,
    )
    .await;
    if agent_registry
        .reset_offline_session_counts(&claim, agent_id)
        .await
    {
        web_client_registry
            .broadcast_agents_changed(Arc::clone(agent_registry))
            .await;
    }
    true
}

/// Reclaim `Offline` Agents whose `last_heartbeat` age exceeds `ttl` (#5523).
///
/// Selection and deletion are strictly separated: each candidate re-acquires
/// both `CommandBroker::begin_deletion` and
/// `AgentRegistry::begin_expired_offline_agent_deletion` before touching SQLite
/// or in-memory state, so an Agent that reconnected concurrently is skipped.
pub async fn reclaim_expired_offline_agents(
    agent_registry: &Arc<AgentRegistry>,
    session_registry: &Arc<SessionRegistry>,
    command_broker: &Arc<CommandBroker>,
    env_service: &Arc<EnvService>,
    web_client_registry: &Arc<WebClientRegistry>,
    db: &Arc<Database>,
    ttl: std::time::Duration,
) -> usize {
    let candidates = agent_registry.expired_offline_agent_ids(ttl).await;
    if candidates.is_empty() {
        return 0;
    }

    let mut reclaimed = 0usize;
    let mut sessions_removed = false;

    for agent_id in candidates {
        let _registration_order = command_broker.begin_deletion(&agent_id).await;
        let _deletion = match agent_registry
            .begin_expired_offline_agent_deletion(&agent_id, ttl)
            .await
        {
            AgentDeleteClaim::Claimed(guard) => guard,
            AgentDeleteClaim::NotFound | AgentDeleteClaim::NotOffline(_) => continue,
        };

        // Decision #3 (#5660): TTL reclamation must respect the exact same
        // reference/blocker checks as explicit removal and must persist a
        // durable tombstone rather than cascading Sessions/Projects/Timers.
        let live_sessions = session_registry.list_by_agent(&agent_id).await;
        let (pending_commands, _) = command_broker.pending_snapshot(&agent_id).await;
        let live_ctx = crate::db::agent_lifecycle::AgentRemovalLiveContext {
            status: Some(AgentStatus::Offline),
            live_session_ids: live_sessions.into_iter().map(|s| s.session_id).collect(),
            pending_command_count: pending_commands,
            redact_restricted: false,
        };
        let Some(lifecycle) = db.get_agent_lifecycle_state(&agent_id).await.ok().flatten() else {
            continue;
        };
        let blockers = match db
            .collect_agent_removal_blockers(&agent_id, &live_ctx)
            .await
        {
            Ok(b) => b,
            Err(e) => {
                error!(
                    agent_id = %agent_id,
                    "Offline Agent TTL sweep failed to check blockers (failing closed): {:#}",
                    e
                );
                continue;
            }
        };
        if !blockers.is_empty() {
            info!(
                agent_id = %agent_id,
                blocker_count = blockers.len(),
                "Offline Agent TTL sweep skipped referenced agent"
            );
            continue;
        }
        let idempotency_key = format!("ttl-{}-rev{}", agent_id, lifecycle.registry_revision);
        match db
            .commit_agent_removal_atomic(
                &agent_id,
                lifecycle.registry_revision,
                lifecycle.connectivity_generation,
                &idempotency_key,
                "system:offline_agent_ttl",
                &live_ctx,
            )
            .await
        {
            Ok(crate::db::agent_lifecycle::AgentRemoveCommitOutcome::Committed(_)) => {}
            Ok(crate::db::agent_lifecycle::AgentRemoveCommitOutcome::Refused { code, .. }) => {
                info!(
                    agent_id = %agent_id,
                    ?code,
                    "Offline Agent TTL sweep skipped agent after atomic recheck"
                );
                continue;
            }
            Err(e) => {
                error!(
                    agent_id = %agent_id,
                    "Offline Agent TTL sweep failed to commit removal: {:#}",
                    e
                );
                continue;
            }
        }

        let removed = session_registry.remove_by_agent(&agent_id).await;
        for session_id in &removed {
            env_service.clear_session_state(session_id).await;
        }
        if !removed.is_empty() {
            sessions_removed = true;
        }
        agent_registry.unregister(&agent_id).await;
        command_broker.evict_agent(&agent_id).await;
        reclaimed += 1;
        info!(
            agent_id = %agent_id,
            ttl_secs = ttl.as_secs(),
            "Reclaimed expired unreferenced offline agent"
        );
    }

    if reclaimed > 0 {
        web_client_registry
            .broadcast_agents_changed(Arc::clone(agent_registry))
            .await;
    }
    if sessions_removed {
        let project_memberships = session_registry.project_memberships().await;
        web_client_registry
            .broadcast_sessions_changed(Arc::clone(session_registry), &project_memberships)
            .await;
    }

    reclaimed
}

/// The destructive half of grace cleanup.
///
/// Takes the [`OfflineCleanupGuard`] as its authority: the guard is only
/// produced by [`AgentRegistry::begin_offline_cleanup`] for the current expired
/// episode, and it keeps that episode current for the whole removal, so this
/// cannot run against a successor episode.
pub async fn remove_expired_offline_agent_sessions(
    _claim: &OfflineCleanupGuard,
    session_registry: &Arc<SessionRegistry>,
    env_service: &Arc<EnvService>,
    web_client_registry: &Arc<WebClientRegistry>,
    agent_id: &str,
) {
    // Collect session IDs first so we can clear their env state after removal.
    let removed = session_registry.remove_legacy_by_agent(agent_id).await;
    for session_id in &removed {
        env_service.clear_session_state(session_id).await;
    }
    if !removed.is_empty() {
        // Push the shrunken list so browsers stop showing sessions that are now
        // gone.
        let project_memberships = session_registry.project_memberships().await;
        web_client_registry
            .broadcast_sessions_changed(Arc::clone(session_registry), &project_memberships)
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::agent::{AgentInfo, AgentStatus};
    use chrono::{Duration as ChronoDuration, Utc};
    use nession_protocol::contracts::agent::v1::AgentMetadata;

    fn make_agent(
        agent_id: &str,
        last_heartbeat: chrono::DateTime<Utc>,
        sessions: u32,
    ) -> AgentInfo {
        AgentInfo {
            agent_id: agent_id.to_string(),
            hostname: "test-host".to_string(),
            ip_address: "127.0.0.1".to_string(),
            port: 19090,
            display_name: Some("Test Agent".to_string()),
            connect_url: None,
            addresses: Vec::new(),
            registered_at: last_heartbeat,
            last_heartbeat,
            status: AgentStatus::Online,
            metadata: AgentMetadata {
                tmux_version: "tmux 3.6b".to_string(),
                os_version: "linux".to_string(),
                nession_version: "1.4.6".to_string(),
                image_tag: "dev".to_string(),
                architecture: "amd64".to_string(),
                os: "linux".to_string(),
                variant: None,
            },
            session_count: sessions,
            active_sessions: sessions,
            protocol_manifest: None,
            agent_token: None,
            probe_generation: 0,
            offline_generation: 0,
            registry_revision: 0,
            connectivity_generation: 0,
        }
    }

    #[tokio::test]
    async fn offline_grace_cleanup_resets_session_counts() {
        let db = Arc::new(Database::new(":memory:").await.unwrap());
        let agent_registry = Arc::new(AgentRegistry::new(10, Arc::clone(&db)));
        let session_registry = Arc::new(SessionRegistry::new(Arc::clone(&db)));
        let env_service = Arc::new(EnvService::new(Arc::clone(&db)));
        let web_client_registry = Arc::new(WebClientRegistry::new());

        let stale_hb = Utc::now() - ChronoDuration::seconds(60);
        agent_registry
            .register(make_agent("agent-stale-count", stale_hb, 2))
            .await;
        let transitions = agent_registry.check_offline_agents().await;
        assert_eq!(transitions.len(), 1);

        let cleaned = clean_up_expired_offline_agent(
            &agent_registry,
            &session_registry,
            &env_service,
            &web_client_registry,
            "agent-stale-count",
            transitions[0].offline_generation,
        )
        .await;
        assert!(cleaned);

        let info = agent_registry.get("agent-stale-count").await.unwrap();
        assert_eq!(info.status, AgentStatus::Offline);
        assert_eq!(info.session_count, 0);
        assert_eq!(info.active_sessions, 0);
    }

    #[tokio::test]
    async fn ttl_sweep_reclaims_only_expired_offline_agents() {
        let db = Arc::new(Database::new(":memory:").await.unwrap());
        let agent_registry = Arc::new(AgentRegistry::new(10, Arc::clone(&db)));
        let session_registry = Arc::new(SessionRegistry::new(Arc::clone(&db)));
        let command_broker = Arc::new(CommandBroker::new());
        let env_service = Arc::new(EnvService::new(Arc::clone(&db)));
        let web_client_registry = Arc::new(WebClientRegistry::new());

        let now = Utc::now();
        // 1. Expired offline agent (2 hours old)
        agent_registry
            .register(make_agent(
                "agent-expired",
                now - ChronoDuration::seconds(7200),
                1,
            ))
            .await;
        // 2. Recently offline agent (60s old, within 3600s TTL)
        agent_registry
            .register(make_agent(
                "agent-recent-offline",
                now - ChronoDuration::seconds(60),
                0,
            ))
            .await;
        // 3. Online agent (fresh heartbeat)
        agent_registry
            .register(make_agent("agent-online", now, 1))
            .await;

        let transitions = agent_registry.check_offline_agents().await;
        assert_eq!(transitions.len(), 2);

        let reclaimed = reclaim_expired_offline_agents(
            &agent_registry,
            &session_registry,
            &command_broker,
            &env_service,
            &web_client_registry,
            &db,
            std::time::Duration::from_secs(3600),
        )
        .await;
        assert_eq!(reclaimed, 1);

        assert!(agent_registry.get("agent-expired").await.is_none());
        assert!(agent_registry.get("agent-recent-offline").await.is_some());
        assert!(agent_registry.get("agent-online").await.is_some());

        let persisted = db.list_agents().await.unwrap();
        let persisted_ids: Vec<_> = persisted.into_iter().map(|a| a.agent_id).collect();
        assert!(!persisted_ids.contains(&"agent-expired".to_string()));
        assert!(persisted_ids.contains(&"agent-recent-offline".to_string()));
        assert!(persisted_ids.contains(&"agent-online".to_string()));

        // Durable tombstone must exist for the reclaimed agent (#5660).
        let state = db
            .get_agent_lifecycle_state("agent-expired")
            .await
            .unwrap()
            .unwrap();
        assert!(state.tombstoned);
    }

    #[tokio::test]
    async fn ttl_sweep_skips_referenced_offline_agents() {
        use sea_orm::{ConnectionTrait, Statement};
        let db = Arc::new(Database::new(":memory:").await.unwrap());
        let agent_registry = Arc::new(AgentRegistry::new(10, Arc::clone(&db)));
        let session_registry = Arc::new(SessionRegistry::new(Arc::clone(&db)));
        let command_broker = Arc::new(CommandBroker::new());
        let env_service = Arc::new(EnvService::new(Arc::clone(&db)));
        let web_client_registry = Arc::new(WebClientRegistry::new());
        let old = Utc::now() - ChronoDuration::seconds(7200);

        for id in [
            "agent-proj",
            "agent-timer",
            "agent-att",
            "agent-unreferenced",
        ] {
            agent_registry.register(make_agent(id, old, 0)).await;
        }
        let _ = agent_registry.check_offline_agents().await;

        db.connection()
            .execute_raw(Statement::from_sql_and_values(
                db.connection().get_database_backend(),
                "INSERT INTO projects (project_id, name, locations_json, created_at, updated_at) \
                 VALUES ('p1', 'proj', '[{\"agent_id\":\"agent-proj\",\"path\":\"/srv\"}]', 1, 1)",
                vec![],
            ))
            .await
            .unwrap();
        db.connection()
            .execute_raw(Statement::from_sql_and_values(
                db.connection().get_database_backend(),
                "INSERT INTO project_locations \
                 (location_id, project_id, name, is_default, kind, agent_id, path, workspace_id, managed_config_json, checkout_policy_json, created_at, updated_at) \
                 VALUES ('loc-00000000-0000-4000-8000-000000000098', 'p1', 'srv', 1, 'existing', 'agent-proj', '/srv', NULL, NULL, '{}', 1, 1)",
                vec![],
            ))
            .await
            .unwrap();
        db.connection()
            .execute_raw(Statement::from_sql_and_values(
                db.connection().get_database_backend(),
                "INSERT INTO timer_assignments \
                 (timer_id, agent_id, epoch, desired_revision, deployment_status, updated_at_ms) \
                 VALUES ('t1', 'agent-timer', 1, 1, 'pending', 1)",
                vec![],
            ))
            .await
            .unwrap();
        db.connection()
            .execute_raw(Statement::from_sql_and_values(
                db.connection().get_database_backend(),
                "INSERT INTO session_attention_requests \
                 (instance_id, attention_ref, agent_id, session_id, source_json, reason, severity, title, summary, revision, created_at_ms, updated_at_ms, status) \
                 VALUES ('inst1', 'att1', 'agent-att', 'agent-att:s1', '{}', 'input_required', 'urgent', 'Approve', 'Needs approval', 1, 1, 1, 'pending')",
                vec![],
            ))
            .await
            .unwrap();

        let reclaimed = reclaim_expired_offline_agents(
            &agent_registry,
            &session_registry,
            &command_broker,
            &env_service,
            &web_client_registry,
            &db,
            std::time::Duration::from_secs(3600),
        )
        .await;
        assert_eq!(reclaimed, 1, "only the unreferenced agent may be reclaimed");
        assert!(agent_registry.get("agent-proj").await.is_some());
        assert!(agent_registry.get("agent-timer").await.is_some());
        assert!(agent_registry.get("agent-att").await.is_some());
        assert!(agent_registry.get("agent-unreferenced").await.is_none());
    }
}
