use super::{entities::session_create_attempts as attempts, Database};
use anyhow::{Context, Result};
use nession_protocol::contracts::session::v1::ClientSessionCreateResponsePayload;
use sea_orm::{
    sea_query::{Expr, OnConflict},
    ActiveValue::Set,
    ColumnTrait, EntityTrait, QueryFilter,
};

pub(crate) enum Reservation {
    New,
    Acknowledged {
        command_id: String,
        response: serde_json::Value,
    },
    Conflict,
    Pending {
        command_id: String,
    },
    Finished(Box<ClientSessionCreateResponsePayload>),
}

impl Database {
    /// A delayed ACK must not overwrite intervening ENV edits or a Project
    /// detach. Include tombstones in the recovery fence.
    async fn create_binding_baseline(
        conn: &impl sea_orm::ConnectionTrait,
        session_id: &str,
    ) -> Result<String> {
        use super::entities::{session_env_bindings, session_project_bindings};
        let project = session_project_bindings::Entity::find_by_id(session_id)
            .one(conn)
            .await?
            .map(|row| row.revision);
        let environment = session_env_bindings::Entity::find_by_id(session_id)
            .one(conn)
            .await?
            .map(|row| (row.desired_revision, row.profiles_json, row.updated_at));
        Ok(serde_json::to_string(&(project, environment))?)
    }

    /// The two binding writes and their completion marker commit together.
    /// A recovery after commit observes the marker and never reapplies them.
    pub(crate) async fn commit_create_bindings(
        &self,
        id: &str,
        session_id: &str,
        env: Option<&super::SessionEnvBindingRow>,
        project: Option<&super::SessionProjectBindingRow>,
    ) -> Result<()> {
        let txn = super::begin_immediate_transaction(&self.conn, "Session create bindings").await?;
        let attempt = attempts::Entity::find_by_id(id)
            .one(&txn)
            .await?
            .context("missing create attempt")?;
        if !attempt.bindings_committed {
            anyhow::ensure!(
                attempt.binding_baseline == Self::create_binding_baseline(&txn, session_id).await?,
                "Session bindings changed after the create attempt was reserved"
            );
            if let Some(env) = env {
                Self::upsert_session_env_binding_on(&txn, env).await?;
            } else {
                Self::delete_session_env_binding_on(&txn, session_id).await?;
            }
            if let Some(project) = project {
                Self::upsert_session_project_binding_on(&txn, project).await?;
            }
            attempts::Entity::update_many()
                .col_expr(attempts::Column::BindingsCommitted, Expr::value(true))
                .filter(attempts::Column::AttemptId.eq(id))
                .exec(&txn)
                .await?;
        }
        txn.commit().await?;
        Ok(())
    }

    pub(crate) async fn reserve_create_attempt(
        &self,
        id: &str,
        intent_hash: &str,
        agent_id: &str,
        command_id: &str,
        effective_hash: &str,
        session_id: &str,
    ) -> Result<Reservation> {
        let inserted = attempts::Entity::insert(attempts::ActiveModel {
            attempt_id: Set(id.to_owned()),
            intent_hash: Set(intent_hash.to_owned()),
            agent_id: Set(agent_id.to_owned()),
            pending_session_id: Set(Some(session_id.to_owned())),
            command_id: Set(command_id.to_owned()),
            binding_baseline: Set(Self::create_binding_baseline(&self.conn, session_id).await?),
            bindings_committed: Set(false),
            effective_hash: Set(effective_hash.to_owned()),
            agent_receipt: Set(None),
            outcome: Set(None),
        })
        .on_conflict(OnConflict::new().do_nothing().to_owned())
        .exec_without_returning(&self.conn)
        .await?;
        if inserted == 1 {
            return Ok(Reservation::New);
        }
        let Some(row) = attempts::Entity::find_by_id(id).one(&self.conn).await? else {
            // Another unresolved attempt owns this recyclable Session name.
            return Ok(Reservation::Conflict);
        };
        if row.intent_hash != intent_hash {
            return Ok(Reservation::Conflict);
        }
        match row.outcome {
            Some(value) => Ok(Reservation::Finished(serde_json::from_str(&value)?)),
            None if row.effective_hash != effective_hash => Ok(Reservation::Conflict),
            None => match row.agent_receipt {
                Some(receipt) => Ok(Reservation::Acknowledged {
                    command_id: row.command_id,
                    response: serde_json::from_str(&receipt)?,
                }),
                None => Ok(Reservation::Pending {
                    command_id: row.command_id,
                }),
            },
        }
    }

    /// Preserve only the create response projection from the authenticated Agent.
    /// A late ACK remains available after its broker waiter has expired.
    pub(crate) async fn observe_create_receipt(
        &self,
        agent_id: &str,
        command_id: &str,
        response: &serde_json::Value,
    ) -> Result<()> {
        let fields = [
            "success",
            "session_name",
            "instance_id",
            "error",
            "workspace",
            "warnings",
            "parent",
            "metadata",
            "sandbox",
        ];
        let receipt: serde_json::Map<_, _> = fields
            .into_iter()
            .filter_map(|key| {
                response
                    .get(key)
                    .map(|value| (key.to_owned(), value.clone()))
            })
            .collect();
        attempts::Entity::update_many()
            .col_expr(
                attempts::Column::AgentReceipt,
                Expr::value(serde_json::to_string(&receipt)?),
            )
            .filter(attempts::Column::AgentId.eq(agent_id))
            .filter(attempts::Column::CommandId.eq(command_id))
            .filter(attempts::Column::AgentReceipt.is_null())
            .filter(attempts::Column::Outcome.is_null())
            .exec(&self.conn)
            .await?;
        Ok(())
    }

    pub(crate) async fn finish_create_attempt(
        &self,
        id: &str,
        outcome: ClientSessionCreateResponsePayload,
    ) -> Result<ClientSessionCreateResponsePayload> {
        let updated = attempts::Entity::update_many()
            .col_expr(
                attempts::Column::PendingSessionId,
                Expr::value(Option::<String>::None),
            )
            .col_expr(
                attempts::Column::Outcome,
                Expr::value(serde_json::to_string(&outcome)?),
            )
            .filter(attempts::Column::AttemptId.eq(id))
            .filter(attempts::Column::Outcome.is_null())
            .exec(&self.conn)
            .await?;
        if updated.rows_affected == 1 {
            return Ok(outcome);
        }
        // Concurrent observers of the same authenticated ACK share the first
        // durable outcome, even if inventory changed while they read it.
        let stored = attempts::Entity::find_by_id(id)
            .one(&self.conn)
            .await?
            .and_then(|row| row.outcome)
            .context("create attempt has no recorded outcome")?;
        Ok(serde_json::from_str(&stored)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn restart_retains_the_original_command_and_filters_the_agent_receipt() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("attempts.sqlite");
        let path = path.to_str().unwrap();
        let db = Database::new(path).await.unwrap();
        assert!(matches!(
            db.reserve_create_attempt(
                "attempt",
                "intent",
                "agent",
                "original",
                "effective",
                "agent:work"
            )
            .await
            .unwrap(),
            Reservation::New
        ));
        drop(db);
        let db = Database::new(path).await.unwrap();
        assert!(matches!(
            db.reserve_create_attempt(
                "attempt",
                "intent",
                "agent",
                "retry",
                "effective",
                "agent:work"
            )
            .await
            .unwrap(),
            Reservation::Pending { .. }
        ));
        assert!(matches!(
            db.reserve_create_attempt(
                "new-attempt",
                "intent",
                "agent",
                "other",
                "effective",
                "agent:work"
            )
            .await
            .unwrap(),
            Reservation::Conflict
        ));
        db.observe_create_receipt(
            "agent",
            "original",
            &serde_json::json!({
                "success": true, "session_name": "work", "instance_id": "instance",
                "env_snapshots": [{"unused_fixture_value": "excluded"}]
            }),
        )
        .await
        .unwrap();
        drop(db);
        let db = Database::new(path).await.unwrap();
        let Reservation::Acknowledged {
            command_id,
            response,
        } = db
            .reserve_create_attempt(
                "attempt",
                "intent",
                "agent",
                "retry",
                "effective",
                "agent:work",
            )
            .await
            .unwrap()
        else {
            panic!("expected the original command receipt");
        };
        assert_eq!(command_id, "original");
        assert_eq!(response["instance_id"], "instance");
        assert!(response.get("env_snapshots").is_none());

        // Crash after committing membership and before saving the caller reply.
        let membership = super::super::SessionProjectBindingRow {
            session_id: "agent:work".into(),
            agent_id: "agent".into(),
            project_id: "project".into(),
            incarnation_id: "instance".into(),
            agent_created_at: 0,
            revision: 1,
            updated_at: 1,
            location_id: None,
            checkout_mode: None,
            effective_working_dir: None,
            worktree: None,
        };
        db.commit_create_bindings("attempt", "agent:work", None, Some(&membership))
            .await
            .unwrap();
        drop(db);
        let db = Database::new(path).await.unwrap();
        let replay = db
            .reserve_create_attempt(
                "attempt",
                "intent",
                "agent",
                "unused",
                "effective",
                "agent:work",
            )
            .await
            .unwrap();
        assert!(matches!(replay, Reservation::Acknowledged { .. }));
        db.commit_create_bindings("attempt", "agent:work", None, Some(&membership))
            .await
            .unwrap();
        let persisted = db
            .get_session_project_binding("agent:work")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(persisted, membership);

        let outcome = |message| {
            serde_json::from_value(serde_json::json!({
                "success": false, "error": message
            }))
            .unwrap()
        };
        let (first, second) = tokio::join!(
            db.finish_create_attempt("attempt", outcome("first")),
            db.finish_create_attempt("attempt", outcome("second")),
        );
        assert_eq!(first.unwrap().error, second.unwrap().error);
        assert!(matches!(
            db.reserve_create_attempt(
                "next",
                "intent",
                "agent",
                "next-command",
                "effective",
                "agent:work"
            )
            .await
            .unwrap(),
            Reservation::New
        ));
    }
}
