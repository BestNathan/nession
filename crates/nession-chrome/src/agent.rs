//! Existing AgentExtension transport adapter for the Chrome manager.

use std::sync::Arc;

use async_trait::async_trait;
use nession_common::extension::AgentExtension;
use nession_protocol::{IdentityError, ProtocolDescriptor};
use serde_json::Value;

use crate::manager::{ChromeManager, Fault};
use crate::model::ChromeOutcomeCode;
use crate::protocol::{self, create, delete, disconnect, list, start, status, stop};

pub struct ChromeExtension(pub Arc<ChromeManager>);

fn outcome<T>(resolved: Result<T, Fault>) -> (ChromeOutcomeCode, Option<T>, Option<String>) {
    match resolved {
        Ok(value) => (ChromeOutcomeCode::Ok, Some(value), None),
        Err(error) => (error.code, None, Some(error.message.into())),
    }
}

#[async_trait]
impl AgentExtension for ChromeExtension {
    fn name(&self) -> &'static str {
        "chrome"
    }

    fn descriptors(&self) -> Result<Vec<ProtocolDescriptor>, IdentityError> {
        protocol::descriptors()
    }

    async fn handle_command(&self, command: &str, payload: Value) -> anyhow::Result<Value> {
        let manager = &self.0;
        let agent_id = manager.agent_id().to_owned();
        macro_rules! request {
            ($type:ty) => {
                serde_json::from_value::<$type>(payload)
                    .map_err(|_| anyhow::anyhow!("invalid Chrome request"))?
            };
        }
        macro_rules! mutation {
            ($unit:ident, $request:ident, $reply:ident, $method:ident) => {{
                let request = request!($unit::v1::$request);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        manager
                            .$method(&request.chrome_id, request.expected_instance_id.as_deref())
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome, instance, error) = outcome(result);
                serde_json::to_value($unit::v1::$reply {
                    outcome,
                    agent_id,
                    instance,
                    error,
                })
            }};
        }
        Ok(match command {
            list::WIRE => {
                let request = request!(list::v1::ChromeListRequestV1);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => Ok(manager.list().await),
                    Err(error) => Err(error),
                };
                let (outcome, instances, error) = outcome(result);
                serde_json::to_value(list::v1::ChromeListResponseV1 {
                    outcome,
                    agent_id,
                    instances: instances.unwrap_or_default(),
                    availability: manager.availability(),
                    error,
                })
            }
            status::WIRE => {
                let request = request!(status::v1::ChromeStatusRequestV1);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        manager
                            .status(&request.chrome_id, request.expected_instance_id.as_deref())
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome, instance, error) = outcome(result);
                serde_json::to_value(status::v1::ChromeStatusResponseV1 {
                    outcome,
                    agent_id,
                    instance,
                    availability: manager.availability(),
                    error,
                })
            }
            create::WIRE => {
                let request = request!(create::v1::ChromeCreateRequestV1);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        manager
                            .create(
                                &request.display_name,
                                request.mode,
                                request.persistence,
                                request.auto_start,
                            )
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome, instance, error) = outcome(result);
                serde_json::to_value(create::v1::ChromeCreateResponseV1 {
                    outcome,
                    agent_id,
                    instance,
                    error,
                })
            }
            start::WIRE => mutation!(start, ChromeStartRequestV1, ChromeStartResponseV1, start),
            stop::WIRE => mutation!(stop, ChromeStopRequestV1, ChromeStopResponseV1, stop),
            disconnect::WIRE => mutation!(
                disconnect,
                ChromeDisconnectRequestV1,
                ChromeDisconnectResponseV1,
                disconnect
            ),
            delete::WIRE => {
                let request = request!(delete::v1::ChromeDeleteRequestV1);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        manager
                            .delete(
                                &request.chrome_id,
                                request.expected_instance_id.as_deref(),
                                request.confirm_purge,
                            )
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome, purged, error) = outcome(result);
                serde_json::to_value(delete::v1::ChromeDeleteResponseV1 {
                    outcome,
                    agent_id,
                    chrome_id: request.chrome_id,
                    purged_profile: purged.unwrap_or(false),
                    error,
                })
            }
            _ => anyhow::bail!("unsupported Chrome protocol unit"),
        }?)
    }
}
