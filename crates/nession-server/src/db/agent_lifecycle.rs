//! Durable Agent lifecycle state, tombstones, blocker inspection, atomic CAS
//! removal, idempotency, and secret-free audit log (#5660).
//!
//! SQLite owns the durable truth for:
//! - `agent_lifecycle_state`: monotonic `registry_revision`, `connectivity_generation`,
//!   `min_connectivity_generation`, tombstone flag, and explicit `reenroll_authorized`.
//! - `agent_remove_idempotency`: exact replay record per `idempotency_key`.
//! - `agent_lifecycle_audit`: append-only secret-free audit trail.
//!
//! Cross-store note: in-memory state (`SessionRegistry`, `CommandBroker::pending_commands`,
//! `AgentStatus`) is sampled by the caller while holding both per-Agent gates
//! (`CommandBroker::begin_deletion` and `AgentRegistry::begin_agent_deletion`).
//! Any error reading a reference table fails closed rather than treating it as empty.

use anyhow::{Context, Result};
use chrono::Utc;
use nession_protocol::contracts::agent::v1::{
    AgentLifecycleErrorCode, AgentRemovalBlocker, AgentRemovalBlockerKind, AgentRemoveResponse,
    AgentTombstoneInfo,
};
use sea_orm::{
    ConnectionTrait, DatabaseTransaction, Statement, TransactionTrait, Value as SeaValue,
};

use super::Database;
use crate::registry::AgentStatus;

/// One row from `agent_lifecycle_state`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentLifecycleStateRow {
    pub agent_id: String,
    pub registry_revision: u64,
    pub connectivity_generation: u64,
    pub min_connectivity_generation: u64,
    pub tombstoned: bool,
    pub tombstoned_at: Option<i64>,
    pub tombstoned_revision: Option<u64>,
    pub tombstoned_by: Option<String>,
    pub last_display_name: Option<String>,
    pub last_hostname: Option<String>,
    pub reenroll_authorized: bool,
    pub updated_at: i64,
}

impl AgentLifecycleStateRow {
    pub fn to_tombstone_info(&self) -> Option<AgentTombstoneInfo> {
        if !self.tombstoned {
            return None;
        }
        let ts_ms = self.tombstoned_at.unwrap_or(self.updated_at);
        let tombstoned_at = chrono::DateTime::from_timestamp_millis(ts_ms)
            .unwrap_or_else(Utc::now)
            .to_rfc3339();
        Some(AgentTombstoneInfo {
            agent_id: self.agent_id.clone(),
            display_name: self.last_display_name.clone(),
            hostname: self.last_hostname.clone(),
            tombstoned_revision: self.tombstoned_revision.unwrap_or(self.registry_revision),
            min_connectivity_generation: self.min_connectivity_generation,
            tombstoned_at,
            reenroll_authorized: self.reenroll_authorized,
        })
    }
}

/// One row from `agent_lifecycle_audit` (guaranteed secret-free).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentLifecycleAuditRow {
    pub occurred_at: i64,
    pub actor: String,
    pub action: String,
    pub agent_id: String,
    pub outcome: String,
    pub detail: String,
}

/// Outcome of recording an Agent registration against `agent_lifecycle_state`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentRegistrationLifecycleOutcome {
    Accepted(AgentLifecycleStateRow),
    RejectedTombstoned {
        tombstoned_revision: u64,
        min_connectivity_generation: u64,
    },
}

/// Outcome of `commit_agent_removal_atomic`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentRemoveCommitOutcome {
    Committed(AgentRemoveResponse),
    Refused {
        code: AgentLifecycleErrorCode,
        error: String,
        current_revision: Option<u64>,
        current_connectivity_generation: Option<u64>,
        blockers: Option<Vec<AgentRemovalBlocker>>,
    },
}

/// In-memory observations captured under the Agent's deletion & liveness gates.
#[derive(Debug, Clone)]
pub struct AgentRemovalLiveContext {
    pub status: Option<AgentStatus>,
    pub live_session_ids: Vec<String>,
    pub pending_command_count: usize,
    pub redact_restricted: bool,
}

const DEFAULT_SCOPE_SUMMARY: &str =
    "Server registry removal only. Remote processes, files, credentials, and historical conversation/event records are preserved.";

pub fn default_scope_summary() -> &'static str {
    DEFAULT_SCOPE_SUMMARY
}

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

fn parse_lifecycle_row(row: &sea_orm::QueryResult) -> Result<AgentLifecycleStateRow> {
    let tombstoned_int: i64 = row.try_get("", "tombstoned")?;
    let reenroll_int: i64 = row.try_get("", "reenroll_authorized")?;
    let registry_revision: i64 = row.try_get("", "registry_revision")?;
    let connectivity_generation: i64 = row.try_get("", "connectivity_generation")?;
    let min_connectivity_generation: i64 = row.try_get("", "min_connectivity_generation")?;
    let tombstoned_revision: Option<i64> = row.try_get("", "tombstoned_revision")?;
    Ok(AgentLifecycleStateRow {
        agent_id: row.try_get("", "agent_id")?,
        registry_revision: registry_revision.max(0).cast_unsigned(),
        connectivity_generation: connectivity_generation.max(0).cast_unsigned(),
        min_connectivity_generation: min_connectivity_generation.max(0).cast_unsigned(),
        tombstoned: tombstoned_int != 0,
        tombstoned_at: row.try_get("", "tombstoned_at")?,
        tombstoned_revision: tombstoned_revision.map(|v| v.max(0).cast_unsigned()),
        tombstoned_by: row.try_get("", "tombstoned_by")?,
        last_display_name: row.try_get("", "last_display_name")?,
        last_hostname: row.try_get("", "last_hostname")?,
        reenroll_authorized: reenroll_int != 0,
        updated_at: row.try_get("", "updated_at")?,
    })
}

async fn fetch_lifecycle_row<C: ConnectionTrait>(
    conn: &C,
    agent_id: &str,
) -> Result<Option<AgentLifecycleStateRow>> {
    let stmt = Statement::from_sql_and_values(
        conn.get_database_backend(),
        "SELECT agent_id, registry_revision, connectivity_generation, min_connectivity_generation, \
                tombstoned, tombstoned_at, tombstoned_revision, tombstoned_by, \
                last_display_name, last_hostname, reenroll_authorized, updated_at \
         FROM agent_lifecycle_state WHERE agent_id = ?1",
        vec![SeaValue::from(agent_id.to_string())],
    );
    let row = conn
        .query_one_raw(stmt)
        .await
        .context("failed to query agent_lifecycle_state")?;
    row.as_ref().map(parse_lifecycle_row).transpose()
}

async fn insert_audit<C: ConnectionTrait>(
    conn: &C,
    actor: &str,
    action: &str,
    agent_id: &str,
    outcome: &str,
    detail: &str,
) -> Result<()> {
    let stmt = Statement::from_sql_and_values(
        conn.get_database_backend(),
        "INSERT INTO agent_lifecycle_audit (occurred_at, actor, action, agent_id, outcome, detail) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        vec![
            SeaValue::from(now_ms()),
            SeaValue::from(actor.to_string()),
            SeaValue::from(action.to_string()),
            SeaValue::from(agent_id.to_string()),
            SeaValue::from(outcome.to_string()),
            SeaValue::from(detail.to_string()),
        ],
    );
    conn.execute_raw(stmt)
        .await
        .context("failed to write agent_lifecycle_audit")?;
    Ok(())
}

async fn ensure_lifecycle_row_exists<C: ConnectionTrait>(
    conn: &C,
    agent_id: &str,
    display_name: Option<&str>,
    hostname: Option<&str>,
) -> Result<AgentLifecycleStateRow> {
    if let Some(existing) = fetch_lifecycle_row(conn, agent_id).await? {
        return Ok(existing);
    }
    let ts = now_ms();
    let stmt = Statement::from_sql_and_values(
        conn.get_database_backend(),
        "INSERT OR IGNORE INTO agent_lifecycle_state \
         (agent_id, registry_revision, connectivity_generation, min_connectivity_generation, \
          tombstoned, reenroll_authorized, last_display_name, last_hostname, updated_at) \
         VALUES (?1, 1, 0, 0, 0, 0, ?2, ?3, ?4)",
        vec![
            SeaValue::from(agent_id.to_string()),
            SeaValue::from(display_name.map(str::to_string)),
            SeaValue::from(hostname.map(str::to_string)),
            SeaValue::from(ts),
        ],
    );
    conn.execute_raw(stmt)
        .await
        .context("failed to initialize agent_lifecycle_state")?;
    fetch_lifecycle_row(conn, agent_id)
        .await?
        .context("agent_lifecycle_state row missing after insert")
}

async fn collect_blockers_on<C: ConnectionTrait>(
    conn: &C,
    agent_id: &str,
    live: &AgentRemovalLiveContext,
) -> Result<Vec<AgentRemovalBlocker>> {
    let mut blockers = Vec::new();
    let backend = conn.get_database_backend();

    // 1. Connectivity must be confirmed Offline.
    if let Some(status) = live.status.as_ref() {
        if *status != AgentStatus::Offline {
            let label = match status {
                AgentStatus::Online => "Online",
                AgentStatus::Degraded => "Degraded (unknown/stale)",
                AgentStatus::Offline => "Offline",
            };
            blockers.push(AgentRemovalBlocker {
                kind: AgentRemovalBlockerKind::Connectivity,
                code: "agent_not_offline".to_string(),
                ref_id: Some(agent_id.to_string()),
                display_name: format!("Agent is currently {label}"),
                remediation: "Stop or disconnect the Agent and wait until its status is confirmed Offline before removing it from the registry.".to_string(),
                redacted: false,
            });
        }
    }

    // 2. Active or unconfirmed Sessions (in-memory SessionRegistry + SQLite sessions + projections).
    let mut seen_sessions = std::collections::BTreeSet::new();
    for sid in &live.live_session_ids {
        seen_sessions.insert(sid.clone());
        blockers.push(AgentRemovalBlocker {
            kind: AgentRemovalBlockerKind::Session,
            code: "session_live_or_unconfirmed".to_string(),
            ref_id: Some(sid.clone()),
            display_name: if live.redact_restricted {
                "Restricted Session (details redacted)".to_string()
            } else {
                format!("Session {sid} (active/unconfirmed)")
            },
            remediation:
                "Confirm Session termination or reconnect the Agent to close it before removal."
                    .to_string(),
            redacted: live.redact_restricted,
        });
    }

    let db_sessions = conn
        .query_all_raw(Statement::from_sql_and_values(
            backend,
            "SELECT session_id, session_name, status FROM sessions WHERE agent_id = ?1",
            vec![SeaValue::from(agent_id.to_string())],
        ))
        .await
        .context("failed to query sessions for removal blockers")?;
    for row in db_sessions {
        let session_id: String = row.try_get("", "session_id")?;
        if !seen_sessions.insert(session_id.clone()) {
            continue;
        }
        let session_name: String = row.try_get("", "session_name")?;
        let status: String = row.try_get("", "status")?;
        blockers.push(AgentRemovalBlocker {
            kind: AgentRemovalBlockerKind::Session,
            code: "session_persisted_unconfirmed".to_string(),
            ref_id: Some(session_id),
            display_name: if live.redact_restricted {
                "Restricted Session (details redacted)".to_string()
            } else {
                format!("Session {session_name} ({status})")
            },
            remediation: "Session lifecycle is unconfirmed while Agent is offline. Reconnect or confirm termination before removing.".to_string(),
            redacted: live.redact_restricted,
        });
    }

    let proj_rows = conn
        .query_all_raw(Statement::from_sql_and_values(
            backend,
            "SELECT session_id, instance_id, lifecycle FROM session_execution_projections \
             WHERE agent_id = ?1 AND lifecycle != 'exited'",
            vec![SeaValue::from(agent_id.to_string())],
        ))
        .await
        .context("failed to query session_execution_projections for removal blockers")?;
    for row in proj_rows {
        let session_id: String = row.try_get("", "session_id")?;
        let instance_id: String = row.try_get("", "instance_id")?;
        let lifecycle: String = row.try_get("", "lifecycle")?;
        if seen_sessions.contains(&session_id) {
            continue;
        }
        seen_sessions.insert(session_id.clone());
        blockers.push(AgentRemovalBlocker {
            kind: AgentRemovalBlockerKind::Session,
            code: "session_projection_unconfirmed".to_string(),
            ref_id: Some(instance_id),
            display_name: if live.redact_restricted {
                "Restricted Session projection (details redacted)".to_string()
            } else {
                format!("Session {session_id} (lifecycle: {lifecycle})")
            },
            remediation: "Reconcile the Session lifecycle before removing this Agent.".to_string(),
            redacted: live.redact_restricted,
        });
    }

    // 3. Unresolved Needs attention requests (Decision #4).
    let attention_rows = conn
        .query_all_raw(Statement::from_sql_and_values(
            backend,
            "SELECT attention_ref, session_id, title, status FROM session_attention_requests \
             WHERE agent_id = ?1 AND status IN ('pending', 'acknowledged')",
            vec![SeaValue::from(agent_id.to_string())],
        ))
        .await
        .context("failed to query session_attention_requests for removal blockers")?;
    for row in attention_rows {
        let att_ref: String = row.try_get("", "attention_ref")?;
        let session_id: String = row.try_get("", "session_id")?;
        let title: String = row.try_get("", "title")?;
        let status: String = row.try_get("", "status")?;
        blockers.push(AgentRemovalBlocker {
            kind: AgentRemovalBlockerKind::Attention,
            code: "unresolved_attention".to_string(),
            ref_id: Some(att_ref),
            display_name: if live.redact_restricted {
                "1 unresolved attention request (details redacted)".to_string()
            } else {
                format!("{title} ({session_id} · {status})")
            },
            remediation: "Resolve or cancel the pending attention request before removing this Agent. Removal never erases pending attention.".to_string(),
            redacted: live.redact_restricted,
        });
    }

    // 4. Project Locations referencing this agent_id.
    // 4. Unified Project Locations referencing this Agent.
    let location_rows = conn
        .query_all_raw(Statement::from_sql_and_values(
            backend,
            "SELECT pl.project_id, p.name AS project_name, pl.name AS location_name, pl.kind, pl.path \
             FROM project_locations pl \
             JOIN projects p ON p.project_id = pl.project_id \
             WHERE pl.agent_id = ?1 \
             ORDER BY pl.project_id, pl.location_id",
            vec![SeaValue::from(agent_id.to_string())],
        ))
        .await
        .context("failed to query project_locations for removal blockers")?;
    for row in location_rows {
        let project_id: String = row.try_get("", "project_id")?;
        let project_name: String = row.try_get("", "project_name")?;
        let location_name: String = row.try_get("", "location_name")?;
        let path: Option<String> = row.try_get("", "path")?;
        let label = path.as_deref().unwrap_or(location_name.as_str());
        blockers.push(AgentRemovalBlocker {
            kind: AgentRemovalBlockerKind::ProjectLocation,
            code: "project_location_reference".to_string(),
            ref_id: if live.redact_restricted {
                None
            } else {
                Some(project_id.clone())
            },
            display_name: if live.redact_restricted {
                "1 restricted Project Location (details redacted)".to_string()
            } else {
                format!("{project_name} · {label}")
            },
            remediation: "Remove or reassign this Location in Project settings. Agent removal never cascades to Projects.".to_string(),
            redacted: live.redact_restricted,
        });
    }

    // 5. Non-deleted Timer definitions / assignments referencing this Agent.
    let timer_rows = conn
        .query_all_raw(Statement::from_sql_and_values(
            backend,
            "SELECT a.timer_id, d.name, a.deployment_status \
             FROM timer_assignments a \
             LEFT JOIN timer_definitions d ON d.timer_id = a.timer_id \
             WHERE a.agent_id = ?1 AND (d.timer_id IS NULL OR d.deleted_at_ms IS NULL)",
            vec![SeaValue::from(agent_id.to_string())],
        ))
        .await
        .context("failed to query timer_assignments for removal blockers")?;
    for row in timer_rows {
        let timer_id: String = row.try_get("", "timer_id")?;
        let name: Option<String> = row.try_get("", "name")?;
        let deployment_status: String = row.try_get("", "deployment_status")?;
        let label = name.unwrap_or_else(|| timer_id.clone());
        blockers.push(AgentRemovalBlocker {
            kind: AgentRemovalBlockerKind::Timer,
            code: "timer_assignment_reference".to_string(),
            ref_id: Some(timer_id),
            display_name: if live.redact_restricted {
                "1 Timer assignment (details redacted)".to_string()
            } else {
                format!("Timer {label} ({deployment_status})")
            },
            remediation: "Reassign or delete this Timer. Nession performs no automatic task migration on Agent removal.".to_string(),
            redacted: live.redact_restricted,
        });
    }

    // 6. Pending dispatches (unsettled session_create_attempts + in-flight broker commands).
    let attempt_rows = conn
        .query_all_raw(Statement::from_sql_and_values(
            backend,
            "SELECT attempt_id FROM session_create_attempts WHERE agent_id = ?1 AND outcome IS NULL",
            vec![SeaValue::from(agent_id.to_string())],
        ))
        .await
        .context("failed to query session_create_attempts for removal blockers")?;
    for row in attempt_rows {
        let attempt_id: String = row.try_get("", "attempt_id")?;
        blockers.push(AgentRemovalBlocker {
            kind: AgentRemovalBlockerKind::PendingDispatch,
            code: "pending_session_create_attempt".to_string(),
            ref_id: Some(attempt_id.clone()),
            display_name: if live.redact_restricted {
                "1 pending dispatch (details redacted)".to_string()
            } else {
                format!("Pending session create attempt {attempt_id}")
            },
            remediation:
                "Wait for the in-flight create dispatch to settle before removing this Agent."
                    .to_string(),
            redacted: live.redact_restricted,
        });
    }

    if live.pending_command_count > 0 {
        blockers.push(AgentRemovalBlocker {
            kind: AgentRemovalBlockerKind::PendingDispatch,
            code: "pending_broker_commands".to_string(),
            ref_id: None,
            display_name: format!(
                "{} in-flight control command(s)",
                live.pending_command_count
            ),
            remediation: "Wait for pending control commands to settle before removing this Agent."
                .to_string(),
            redacted: false,
        });
    }

    Ok(blockers)
}

impl Database {
    pub async fn get_agent_lifecycle_state(
        &self,
        agent_id: &str,
    ) -> Result<Option<AgentLifecycleStateRow>> {
        fetch_lifecycle_row(&self.conn, agent_id).await
    }

    pub async fn ensure_agent_lifecycle_state(
        &self,
        agent_id: &str,
        display_name: Option<&str>,
        hostname: Option<&str>,
    ) -> Result<AgentLifecycleStateRow> {
        ensure_lifecycle_row_exists(&self.conn, agent_id, display_name, hostname).await
    }

    /// Record a registration attempt against durable tombstone & generation state.
    pub async fn record_agent_registration_lifecycle(
        &self,
        agent_id: &str,
        display_name: Option<&str>,
        hostname: &str,
        actor: &str,
    ) -> Result<AgentRegistrationLifecycleOutcome> {
        let txn = self.conn.begin().await?;
        let existing = fetch_lifecycle_row(&txn, agent_id).await?;
        let ts = now_ms();

        let next = match existing {
            Some(row) if row.tombstoned && !row.reenroll_authorized => {
                let tomb_rev = row.tombstoned_revision.unwrap_or(row.registry_revision);
                insert_audit(
                    &txn,
                    actor,
                    "register",
                    agent_id,
                    "rejected_tombstone",
                    &format!(
                        "tombstoned_rev={tomb_rev} min_connectivity_generation={}",
                        row.min_connectivity_generation
                    ),
                )
                .await?;
                txn.commit().await?;
                return Ok(AgentRegistrationLifecycleOutcome::RejectedTombstoned {
                    tombstoned_revision: tomb_rev,
                    min_connectivity_generation: row.min_connectivity_generation,
                });
            }
            Some(row) => {
                let next_rev = row.registry_revision.saturating_add(1);
                let next_gen = row
                    .connectivity_generation
                    .max(row.min_connectivity_generation)
                    .saturating_add(1);
                let was_reenroll = row.tombstoned && row.reenroll_authorized;
                let stmt = Statement::from_sql_and_values(
                    txn.get_database_backend(),
                    "UPDATE agent_lifecycle_state \
                     SET registry_revision = ?1, connectivity_generation = ?2, \
                         tombstoned = 0, tombstoned_at = NULL, tombstoned_revision = NULL, \
                         tombstoned_by = NULL, reenroll_authorized = 0, \
                         last_display_name = COALESCE(?3, last_display_name), \
                         last_hostname = ?4, updated_at = ?5 \
                     WHERE agent_id = ?6",
                    vec![
                        SeaValue::from(next_rev as i64),
                        SeaValue::from(next_gen as i64),
                        SeaValue::from(display_name.map(str::to_string)),
                        SeaValue::from(Some(hostname.to_string())),
                        SeaValue::from(ts),
                        SeaValue::from(agent_id.to_string()),
                    ],
                );
                txn.execute_raw(stmt)
                    .await
                    .context("failed to update agent_lifecycle_state on registration")?;
                insert_audit(
                    &txn,
                    actor,
                    "register",
                    agent_id,
                    if was_reenroll {
                        "reenrolled"
                    } else {
                        "registered"
                    },
                    &format!("rev={next_rev} conn_gen={next_gen}"),
                )
                .await?;
                fetch_lifecycle_row(&txn, agent_id)
                    .await?
                    .context("agent_lifecycle_state vanished after update")?
            }
            None => {
                let stmt = Statement::from_sql_and_values(
                    txn.get_database_backend(),
                    "INSERT INTO agent_lifecycle_state \
                     (agent_id, registry_revision, connectivity_generation, min_connectivity_generation, \
                      tombstoned, reenroll_authorized, last_display_name, last_hostname, updated_at) \
                     VALUES (?1, 1, 1, 0, 0, 0, ?2, ?3, ?4)",
                    vec![
                        SeaValue::from(agent_id.to_string()),
                        SeaValue::from(display_name.map(str::to_string)),
                        SeaValue::from(Some(hostname.to_string())),
                        SeaValue::from(ts),
                    ],
                );
                txn.execute_raw(stmt)
                    .await
                    .context("failed to insert agent_lifecycle_state on first registration")?;
                insert_audit(
                    &txn,
                    actor,
                    "register",
                    agent_id,
                    "registered",
                    "rev=1 conn_gen=1",
                )
                .await?;
                fetch_lifecycle_row(&txn, agent_id)
                    .await?
                    .context("agent_lifecycle_state vanished after insert")?
            }
        };

        txn.commit().await?;
        Ok(AgentRegistrationLifecycleOutcome::Accepted(next))
    }

    pub async fn bump_agent_registry_revision(&self, agent_id: &str) -> Result<u64> {
        let txn = self.conn.begin().await?;
        let current = ensure_lifecycle_row_exists(&txn, agent_id, None, None).await?;
        let next_rev = current.registry_revision.saturating_add(1);
        let stmt = Statement::from_sql_and_values(
            txn.get_database_backend(),
            "UPDATE agent_lifecycle_state SET registry_revision = ?1, updated_at = ?2 WHERE agent_id = ?3",
            vec![
                SeaValue::from(next_rev as i64),
                SeaValue::from(now_ms()),
                SeaValue::from(agent_id.to_string()),
            ],
        );
        txn.execute_raw(stmt)
            .await
            .context("failed to bump agent registry_revision")?;
        txn.commit().await?;
        Ok(next_rev)
    }

    pub async fn collect_agent_removal_blockers(
        &self,
        agent_id: &str,
        live: &AgentRemovalLiveContext,
    ) -> Result<Vec<AgentRemovalBlocker>> {
        collect_blockers_on(&self.conn, agent_id, live).await
    }

    /// Atomically validate idempotency, CAS revision/generation, blockers, persist
    /// durable tombstone, delete ONLY the `agents` row (never history/events/projects/timers),
    /// and append a secret-free audit record.
    pub async fn commit_agent_removal_atomic(
        &self,
        agent_id: &str,
        expected_revision: u64,
        expected_connectivity_generation: u64,
        idempotency_key: &str,
        actor: &str,
        live: &AgentRemovalLiveContext,
    ) -> Result<AgentRemoveCommitOutcome> {
        let txn: DatabaseTransaction = self.conn.begin().await?;
        let backend = txn.get_database_backend();

        // 1. Idempotency replay check (must precede tombstone/CAS checks).
        let idem_row = txn
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                "SELECT agent_id, outcome_json FROM agent_remove_idempotency WHERE idempotency_key = ?1",
                vec![SeaValue::from(idempotency_key.to_string())],
            ))
            .await
            .context("failed to check agent_remove_idempotency")?;
        if let Some(row) = idem_row {
            let stored_agent: String = row.try_get("", "agent_id")?;
            if stored_agent != agent_id {
                return Ok(AgentRemoveCommitOutcome::Refused {
                    code: AgentLifecycleErrorCode::InvalidRequest,
                    error: "idempotency_key was already used for a different Agent".to_string(),
                    current_revision: None,
                    current_connectivity_generation: None,
                    blockers: None,
                });
            }
            let outcome_json: String = row.try_get("", "outcome_json")?;
            let mut outcome: AgentRemoveResponse = serde_json::from_str(&outcome_json)
                .context("corrupted agent_remove_idempotency outcome_json")?;
            outcome.replayed = true;
            insert_audit(
                &txn,
                actor,
                "remove",
                agent_id,
                "idempotent_replay",
                &format!(
                    "key={idempotency_key} committed_rev={}",
                    outcome.committed_revision
                ),
            )
            .await?;
            txn.commit().await?;
            return Ok(AgentRemoveCommitOutcome::Committed(outcome));
        }

        // 2. Load durable lifecycle state.
        let Some(state) = fetch_lifecycle_row(&txn, agent_id).await? else {
            return Ok(AgentRemoveCommitOutcome::Refused {
                code: AgentLifecycleErrorCode::NotFound,
                error: format!("Agent '{agent_id}' not found"),
                current_revision: None,
                current_connectivity_generation: None,
                blockers: None,
            });
        };

        if state.tombstoned {
            return Ok(AgentRemoveCommitOutcome::Refused {
                code: AgentLifecycleErrorCode::AlreadyRemoved,
                error: format!(
                    "Agent '{agent_id}' was already removed at revision {}",
                    state.tombstoned_revision.unwrap_or(state.registry_revision)
                ),
                current_revision: Some(state.registry_revision),
                current_connectivity_generation: Some(state.connectivity_generation),
                blockers: None,
            });
        }

        // 3. Connectivity generation & revision CAS checks.
        if state.connectivity_generation != expected_connectivity_generation {
            insert_audit(
                &txn,
                actor,
                "remove",
                agent_id,
                "rejected_stale_generation",
                &format!(
                    "expected_gen={expected_connectivity_generation} actual_gen={}",
                    state.connectivity_generation
                ),
            )
            .await?;
            txn.commit().await?;
            return Ok(AgentRemoveCommitOutcome::Refused {
                code: AgentLifecycleErrorCode::StaleConnectivityGeneration,
                error: format!(
                    "Stale connectivity generation for '{agent_id}': expected {expected_connectivity_generation}, current {}; refresh preview and retry",
                    state.connectivity_generation
                ),
                current_revision: Some(state.registry_revision),
                current_connectivity_generation: Some(state.connectivity_generation),
                blockers: None,
            });
        }

        if state.registry_revision != expected_revision {
            insert_audit(
                &txn,
                actor,
                "remove",
                agent_id,
                "rejected_stale_revision",
                &format!(
                    "expected_rev={expected_revision} actual_rev={}",
                    state.registry_revision
                ),
            )
            .await?;
            txn.commit().await?;
            return Ok(AgentRemoveCommitOutcome::Refused {
                code: AgentLifecycleErrorCode::StaleRevision,
                error: format!(
                    "Stale registry revision for '{agent_id}': expected {expected_revision}, current {}; refresh preview and retry",
                    state.registry_revision
                ),
                current_revision: Some(state.registry_revision),
                current_connectivity_generation: Some(state.connectivity_generation),
                blockers: None,
            });
        }

        // 4. Recheck all blockers inside the same transaction (fail closed).
        let blockers = collect_blockers_on(&txn, agent_id, live).await?;
        if !blockers.is_empty() {
            let err_code = if blockers
                .iter()
                .all(|b| b.kind == AgentRemovalBlockerKind::Connectivity)
            {
                AgentLifecycleErrorCode::AgentNotOffline
            } else {
                AgentLifecycleErrorCode::BlockersPresent
            };
            insert_audit(
                &txn,
                actor,
                "remove",
                agent_id,
                "rejected_blockers",
                &format!("count={}", blockers.len()),
            )
            .await?;
            txn.commit().await?;
            return Ok(AgentRemoveCommitOutcome::Refused {
                code: err_code,
                error: format!(
                    "Removal blocked for '{agent_id}': {} active reference(s) remain",
                    blockers.len()
                ),
                current_revision: Some(state.registry_revision),
                current_connectivity_generation: Some(state.connectivity_generation),
                blockers: Some(blockers),
            });
        }

        // 5. Fetch display_name/hostname from agents before deleting ONLY the agents row.
        let agent_row = txn
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                "SELECT display_name, hostname FROM agents WHERE agent_id = ?1",
                vec![SeaValue::from(agent_id.to_string())],
            ))
            .await
            .context("failed to read agents row before removal")?;
        let (last_display_name, last_hostname) = match agent_row {
            Some(row) => (
                row.try_get::<Option<String>>("", "display_name")?,
                row.try_get::<Option<String>>("", "hostname")?,
            ),
            None => (state.last_display_name.clone(), state.last_hostname.clone()),
        };

        txn.execute_raw(Statement::from_sql_and_values(
            backend,
            "DELETE FROM agents WHERE agent_id = ?1",
            vec![SeaValue::from(agent_id.to_string())],
        ))
        .await
        .context("failed to delete agents row")?;

        // 6. Persist durable tombstone + generation fence.
        let committed_revision = state.registry_revision.saturating_add(1);
        let min_gen = state.connectivity_generation.saturating_add(1);
        let ts = now_ms();
        txn.execute_raw(Statement::from_sql_and_values(
            backend,
            "UPDATE agent_lifecycle_state \
             SET registry_revision = ?1, tombstoned = 1, tombstoned_at = ?2, \
                 tombstoned_revision = ?1, tombstoned_by = ?3, \
                 min_connectivity_generation = ?4, reenroll_authorized = 0, \
                 last_display_name = COALESCE(?5, last_display_name), \
                 last_hostname = COALESCE(?6, last_hostname), \
                 updated_at = ?2 \
             WHERE agent_id = ?7",
            vec![
                SeaValue::from(committed_revision as i64),
                SeaValue::from(ts),
                SeaValue::from(actor.to_string()),
                SeaValue::from(min_gen as i64),
                SeaValue::from(last_display_name),
                SeaValue::from(last_hostname),
                SeaValue::from(agent_id.to_string()),
            ],
        ))
        .await
        .context("failed to persist agent tombstone")?;

        let response = AgentRemoveResponse {
            success: true,
            agent_id: agent_id.to_string(),
            committed_revision,
            fenced_through_generation: state.connectivity_generation,
            idempotency_key: idempotency_key.to_string(),
            replayed: false,
            historical_records_preserved: true,
        };
        let outcome_json =
            serde_json::to_string(&response).context("failed to serialize removal outcome")?;

        // 7. Store idempotency receipt + secret-free audit record.
        txn.execute_raw(Statement::from_sql_and_values(
            backend,
            "INSERT INTO agent_remove_idempotency \
             (idempotency_key, agent_id, committed_revision, fenced_through_generation, outcome_json, recorded_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            vec![
                SeaValue::from(idempotency_key.to_string()),
                SeaValue::from(agent_id.to_string()),
                SeaValue::from(committed_revision as i64),
                SeaValue::from(state.connectivity_generation as i64),
                SeaValue::from(outcome_json),
                SeaValue::from(ts),
            ],
        ))
        .await
        .context("failed to persist agent_remove_idempotency")?;

        insert_audit(
            &txn,
            actor,
            "remove",
            agent_id,
            "committed",
            &format!(
                "rev={committed_revision} fenced_gen={} key={idempotency_key}",
                state.connectivity_generation
            ),
        )
        .await?;

        txn.commit().await?;
        Ok(AgentRemoveCommitOutcome::Committed(response))
    }

    /// Explicitly authorize a tombstoned Agent to re-enroll on its next authenticated register (#5660).
    pub async fn authorize_agent_reenroll(
        &self,
        agent_id: &str,
        actor: &str,
    ) -> Result<Option<AgentLifecycleStateRow>> {
        let txn = self.conn.begin().await?;
        let Some(state) = fetch_lifecycle_row(&txn, agent_id).await? else {
            return Ok(None);
        };
        let next_rev = state.registry_revision.saturating_add(1);
        let ts = now_ms();
        txn.execute_raw(Statement::from_sql_and_values(
            txn.get_database_backend(),
            "UPDATE agent_lifecycle_state \
             SET registry_revision = ?1, reenroll_authorized = 1, updated_at = ?2 \
             WHERE agent_id = ?3",
            vec![
                SeaValue::from(next_rev as i64),
                SeaValue::from(ts),
                SeaValue::from(agent_id.to_string()),
            ],
        ))
        .await
        .context("failed to authorize agent re-enrollment")?;
        insert_audit(
            &txn,
            actor,
            "reenroll",
            agent_id,
            "authorized",
            &format!(
                "rev={next_rev} min_connectivity_generation={}",
                state.min_connectivity_generation
            ),
        )
        .await?;
        let updated = fetch_lifecycle_row(&txn, agent_id).await?;
        txn.commit().await?;
        Ok(updated)
    }

    pub async fn record_agent_lifecycle_audit(
        &self,
        actor: &str,
        action: &str,
        agent_id: &str,
        outcome: &str,
        detail: &str,
    ) -> Result<()> {
        insert_audit(&self.conn, actor, action, agent_id, outcome, detail).await
    }

    pub async fn list_agent_lifecycle_audit(
        &self,
        agent_id: &str,
    ) -> Result<Vec<AgentLifecycleAuditRow>> {
        let rows = self
            .conn
            .query_all_raw(Statement::from_sql_and_values(
                self.conn.get_database_backend(),
                "SELECT occurred_at, actor, action, agent_id, outcome, detail \
                 FROM agent_lifecycle_audit WHERE agent_id = ?1 ORDER BY id ASC",
                vec![SeaValue::from(agent_id.to_string())],
            ))
            .await
            .context("failed to list agent_lifecycle_audit")?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(AgentLifecycleAuditRow {
                occurred_at: row.try_get("", "occurred_at")?,
                actor: row.try_get("", "actor")?,
                action: row.try_get("", "action")?,
                agent_id: row.try_get("", "agent_id")?,
                outcome: row.try_get("", "outcome")?,
                detail: row.try_get("", "detail")?,
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn setup_db() -> Database {
        Database::new(":memory:").await.unwrap()
    }

    async fn exec(db: &Database, sql: &str) {
        db.connection()
            .execute_raw(Statement::from_sql_and_values(
                db.connection().get_database_backend(),
                sql,
                vec![],
            ))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn blockers_redacted_cover_all_sources_and_statuses() {
        let db = setup_db().await;
        let agent_id = "agent-all";

        exec(
            &db,
            "INSERT INTO sessions (session_id, agent_id, session_name, created_at, last_activity, status, window_count, attached_clients) \
             VALUES ('s-db', 'agent-all', 'db-sess', 1, 1, 'active', 1, 0)",
        )
        .await;
        exec(
            &db,
            "INSERT INTO session_execution_projections \
             (instance_id, agent_id, session_id, lifecycle, execution, provenance, updated_at_ms, last_meaningful_at_ms) \
             VALUES ('inst-proj', 'agent-all', 's-proj', 'active', 'running', 'native', 1, 1)",
        )
        .await;
        exec(
            &db,
            "INSERT INTO session_attention_requests \
             (instance_id, attention_ref, agent_id, session_id, source_json, reason, severity, title, summary, revision, created_at_ms, updated_at_ms, status) \
             VALUES ('inst-att', 'att-ack', 'agent-all', 's-db', '{}', 'approval', 'urgent', 'Approve', 'Check', 1, 1, 1, 'acknowledged')",
        )
        .await;
        exec(
            &db,
            "INSERT INTO projects (project_id, name, locations_json, created_at, updated_at) \
             VALUES ('p1', 'proj-1', '[{\"agent_id\":\"agent-all\",\"path\":\"/repo\"}]', 1, 1)",
        )
        .await;
        exec(
            &db,
            "INSERT INTO project_locations \
             (location_id, project_id, name, is_default, kind, agent_id, path, workspace_id, managed_config_json, checkout_policy_json, created_at, updated_at) \
             VALUES ('loc-00000000-0000-4000-8000-000000000099', 'p1', 'repo', 1, 'existing', 'agent-all', '/repo', NULL, NULL, '{}', 1, 1)",
        )
        .await;
        exec(
            &db,
            "INSERT INTO timer_assignments \
             (timer_id, agent_id, epoch, desired_revision, deployment_status, updated_at_ms) \
             VALUES ('t-1', 'agent-all', 1, 1, 'pending', 1)",
        )
        .await;
        exec(
            &db,
            "INSERT INTO session_create_attempts \
             (attempt_id, intent_hash, agent_id, command_id, effective_hash, binding_baseline, bindings_committed, outcome) \
             VALUES ('att-create', 'h1', 'agent-all', 'cmd-1', 'eh1', '{}', 0, NULL)",
        )
        .await;

        let redacted_online = AgentRemovalLiveContext {
            status: Some(AgentStatus::Online),
            live_session_ids: vec!["s-live".to_string()],
            pending_command_count: 2,
            redact_restricted: true,
        };
        let blockers = db
            .collect_agent_removal_blockers(agent_id, &redacted_online)
            .await
            .unwrap();
        assert_eq!(
            blockers.len(),
            9,
            "expected all 9 blocker entries: {blockers:?}"
        );
        assert!(blockers
            .iter()
            .any(|b| b.kind == AgentRemovalBlockerKind::Connectivity
                && b.display_name.contains("Online")));
        assert!(blockers
            .iter()
            .any(|b| b.kind == AgentRemovalBlockerKind::Session
                && b.redacted
                && b.display_name.contains("Restricted Session")));
        assert!(blockers
            .iter()
            .any(|b| b.kind == AgentRemovalBlockerKind::Session
                && b.redacted
                && b.display_name.contains("projection")));
        assert!(blockers
            .iter()
            .any(|b| b.kind == AgentRemovalBlockerKind::Attention && b.redacted));
        assert!(blockers
            .iter()
            .any(|b| b.kind == AgentRemovalBlockerKind::ProjectLocation
                && b.redacted
                && b.ref_id.is_none()));
        assert!(blockers
            .iter()
            .any(|b| b.kind == AgentRemovalBlockerKind::Timer && b.redacted));
        assert!(blockers
            .iter()
            .any(|b| b.kind == AgentRemovalBlockerKind::PendingDispatch && b.redacted));
        assert!(blockers
            .iter()
            .any(|b| b.kind == AgentRemovalBlockerKind::PendingDispatch
                && b.code == "pending_broker_commands"));

        let degraded = AgentRemovalLiveContext {
            status: Some(AgentStatus::Degraded),
            live_session_ids: vec![],
            pending_command_count: 0,
            redact_restricted: false,
        };
        let degraded_blockers = db
            .collect_agent_removal_blockers(agent_id, &degraded)
            .await
            .unwrap();
        assert!(degraded_blockers
            .iter()
            .any(|b| b.kind == AgentRemovalBlockerKind::Connectivity
                && b.display_name.contains("Degraded")));
        assert!(degraded_blockers
            .iter()
            .any(|b| b.kind == AgentRemovalBlockerKind::PendingDispatch
                && b.display_name.contains("att-create")));
    }

    #[tokio::test]
    async fn lifecycle_state_revision_audit_and_commit_refusal_paths() {
        let db = setup_db().await;
        let agent_id = "agent-life";

        assert!(db
            .get_agent_lifecycle_state("missing")
            .await
            .unwrap()
            .is_none());
        assert!(db
            .authorize_agent_reenroll("missing", "tester")
            .await
            .unwrap()
            .is_none());
        let missing_outcome = db
            .commit_agent_removal_atomic(
                "missing",
                1,
                0,
                "k-missing",
                "tester",
                &AgentRemovalLiveContext {
                    status: Some(AgentStatus::Offline),
                    live_session_ids: vec![],
                    pending_command_count: 0,
                    redact_restricted: false,
                },
            )
            .await
            .unwrap();
        assert!(matches!(
            missing_outcome,
            AgentRemoveCommitOutcome::Refused {
                code: AgentLifecycleErrorCode::NotFound,
                ..
            }
        ));

        let init = db
            .ensure_agent_lifecycle_state(agent_id, Some("Node A"), Some("node-a"))
            .await
            .unwrap();
        assert_eq!(init.registry_revision, 1);

        let bumped = db.bump_agent_registry_revision(agent_id).await.unwrap();
        assert_eq!(bumped, 2);

        db.record_agent_lifecycle_audit("tester", "rename", agent_id, "ok", "renamed")
            .await
            .unwrap();
        let audits = db.list_agent_lifecycle_audit(agent_id).await.unwrap();
        assert_eq!(audits.len(), 1);
        assert_eq!(audits[0].action, "rename");

        // Stale connectivity generation refusal
        let stale_gen = db
            .commit_agent_removal_atomic(
                agent_id,
                2,
                99,
                "k-gen",
                "tester",
                &AgentRemovalLiveContext {
                    status: Some(AgentStatus::Offline),
                    live_session_ids: vec![],
                    pending_command_count: 0,
                    redact_restricted: false,
                },
            )
            .await
            .unwrap();
        assert!(matches!(
            stale_gen,
            AgentRemoveCommitOutcome::Refused {
                code: AgentLifecycleErrorCode::StaleConnectivityGeneration,
                ..
            }
        ));

        // Stale revision refusal
        let stale_rev = db
            .commit_agent_removal_atomic(
                agent_id,
                99,
                0,
                "k-rev",
                "tester",
                &AgentRemovalLiveContext {
                    status: Some(AgentStatus::Offline),
                    live_session_ids: vec![],
                    pending_command_count: 0,
                    redact_restricted: false,
                },
            )
            .await
            .unwrap();
        assert!(matches!(
            stale_rev,
            AgentRemoveCommitOutcome::Refused {
                code: AgentLifecycleErrorCode::StaleRevision,
                ..
            }
        ));

        // Online refusal -> AgentNotOffline
        let online_refused = db
            .commit_agent_removal_atomic(
                agent_id,
                2,
                0,
                "k-online",
                "tester",
                &AgentRemovalLiveContext {
                    status: Some(AgentStatus::Online),
                    live_session_ids: vec![],
                    pending_command_count: 0,
                    redact_restricted: false,
                },
            )
            .await
            .unwrap();
        assert!(matches!(
            online_refused,
            AgentRemoveCommitOutcome::Refused {
                code: AgentLifecycleErrorCode::AgentNotOffline,
                ..
            }
        ));

        // Non-connectivity blocker refusal -> BlockersPresent
        let blocked = db
            .commit_agent_removal_atomic(
                agent_id,
                2,
                0,
                "k-blocked",
                "tester",
                &AgentRemovalLiveContext {
                    status: Some(AgentStatus::Offline),
                    live_session_ids: vec!["s1".to_string()],
                    pending_command_count: 0,
                    redact_restricted: false,
                },
            )
            .await
            .unwrap();
        assert!(matches!(
            blocked,
            AgentRemoveCommitOutcome::Refused {
                code: AgentLifecycleErrorCode::BlockersPresent,
                ..
            }
        ));

        // Commit removal -> replay -> already_removed -> re-enroll authorization
        let committed = db
            .commit_agent_removal_atomic(
                agent_id,
                2,
                0,
                "k-commit",
                "tester",
                &AgentRemovalLiveContext {
                    status: Some(AgentStatus::Offline),
                    live_session_ids: vec![],
                    pending_command_count: 0,
                    redact_restricted: false,
                },
            )
            .await
            .unwrap();
        assert!(matches!(
            committed,
            AgentRemoveCommitOutcome::Committed(AgentRemoveResponse {
                replayed: false,
                committed_revision: 3,
                ..
            })
        ));

        let replayed = db
            .commit_agent_removal_atomic(
                agent_id,
                2,
                0,
                "k-commit",
                "tester",
                &AgentRemovalLiveContext {
                    status: Some(AgentStatus::Offline),
                    live_session_ids: vec![],
                    pending_command_count: 0,
                    redact_restricted: false,
                },
            )
            .await
            .unwrap();
        assert!(matches!(
            replayed,
            AgentRemoveCommitOutcome::Committed(AgentRemoveResponse {
                replayed: true,
                committed_revision: 3,
                ..
            })
        ));

        let already = db
            .commit_agent_removal_atomic(
                agent_id,
                3,
                0,
                "k-second",
                "tester",
                &AgentRemovalLiveContext {
                    status: Some(AgentStatus::Offline),
                    live_session_ids: vec![],
                    pending_command_count: 0,
                    redact_restricted: false,
                },
            )
            .await
            .unwrap();
        assert!(matches!(
            already,
            AgentRemoveCommitOutcome::Refused {
                code: AgentLifecycleErrorCode::AlreadyRemoved,
                ..
            }
        ));

        let reenrolled = db
            .authorize_agent_reenroll(agent_id, "tester")
            .await
            .unwrap()
            .unwrap();
        assert!(reenrolled.reenroll_authorized);
        assert_eq!(reenrolled.registry_revision, 4);
    }
}
