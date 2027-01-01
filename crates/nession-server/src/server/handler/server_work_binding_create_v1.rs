//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::work::{
    parse_work_payload, work_binding_success_reply, work_error_reply, work_unauthenticated_reply,
    work_unavailable_reply,
};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::db::{InsertWorkBindingOutcome, WorkSessionBindingRow};
use nession_protocol::contracts::work::v1::{
    validate_work_binding_input, WorkBindingCreatePayload, WorkRefKind, WORK_BINDING_ID_PREFIX,
};

const WIRE: &str = "server.work.binding.create";
const SMART_SESSION_REQUIRED_MSG: &str =
    "Work bindings require a Smart Session running a Coding Agent";

impl ConnectionHandler {
    pub(super) async fn handle_client_work_binding_create(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(work_unauthenticated_reply(&msg.id, WIRE));
        }
        let payload: WorkBindingCreatePayload = match parse_work_payload(&msg.id, WIRE, msg.payload)
        {
            Ok(payload) => payload,
            Err(reply) => return Ok(reply),
        };
        let normalized = match validate_work_binding_input(&payload) {
            Ok(normalized) => normalized,
            Err(error) => {
                return Ok(work_error_reply(&msg.id, WIRE, "invalid", &error.message()));
            }
        };
        if normalized.work_ref.work_ref_kind == WorkRefKind::Native {
            match self
                .db
                .get_native_work(&normalized.work_ref.work_ref_key)
                .await
            {
                Ok(Some(_)) => {}
                Ok(None) => {
                    return Ok(work_error_reply(
                        &msg.id,
                        WIRE,
                        "not_found",
                        "Native Work not found",
                    ));
                }
                Err(e) => {
                    tracing::error!(
                        "Failed to verify native work {} for binding: {e:#}",
                        normalized.work_ref.work_ref_key
                    );
                    return Ok(work_unavailable_reply(
                        &msg.id,
                        WIRE,
                        "Work could not be verified",
                    ));
                }
            }
        }
        match self
            .db
            .events()
            .is_active_smart_session_incarnation(
                &normalized.agent_id,
                &normalized.session_id,
                &normalized.instance_id,
            )
            .await
        {
            Ok(true) => {}
            Ok(false) => {
                return Ok(work_error_reply(
                    &msg.id,
                    WIRE,
                    "invalid",
                    SMART_SESSION_REQUIRED_MSG,
                ));
            }
            Err(e) => {
                tracing::error!(
                    "Failed to verify Smart Session capability for {} ({}): {e:#}",
                    normalized.session_id,
                    normalized.instance_id
                );
                return Ok(work_unavailable_reply(
                    &msg.id,
                    WIRE,
                    "Session capability could not be verified",
                ));
            }
        }
        let now = chrono::Utc::now().timestamp();
        let row = WorkSessionBindingRow {
            binding_id: format!("{WORK_BINDING_ID_PREFIX}{}", uuid::Uuid::new_v4()),
            work_ref_kind: normalized.work_ref.work_ref_kind,
            work_ref_key: normalized.work_ref.work_ref_key,
            agent_id: normalized.agent_id,
            session_id: normalized.session_id,
            instance_id: normalized.instance_id,
            relation_state: normalized.relation_state,
            sort_order: normalized.sort_order,
            dispatch_meta: normalized.dispatch_meta,
            bound_at: now,
            updated_at: now,
        };
        match self.db.insert_work_session_binding(&row).await {
            Ok(InsertWorkBindingOutcome::Inserted) => {
                Ok(work_binding_success_reply(&msg.id, WIRE, &row))
            }
            Ok(InsertWorkBindingOutcome::Duplicate) => Ok(work_error_reply(
                &msg.id,
                WIRE,
                "conflict",
                "Duplicate binding refused: this Session incarnation is already bound to this Work",
            )),
            Err(e) => {
                tracing::error!("Failed to create work session binding: {e:#}");
                Ok(work_unavailable_reply(
                    &msg.id,
                    WIRE,
                    "Work binding could not be saved",
                ))
            }
        }
    }
}
