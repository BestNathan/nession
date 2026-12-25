//! Existing AgentExtension transport adapter for the Chrome manager (#5307, #5309).

use std::sync::Arc;

use async_trait::async_trait;
use nession_common::extension::AgentExtension;
use nession_protocol::{IdentityError, ProtocolDescriptor};
use serde_json::Value;

use crate::manager::{ChromeManager, Fault};
use crate::model::ChromeOutcomeCode;
use crate::protocol::{
    self, auth_decide, auth_request, auth_revoke, auth_status, back, click, create, delete,
    disconnect, events, forward, lease_acquire, lease_release, list, navigate, press, reload,
    screenshot, scroll, snapshot, start, status, stop, tab_activate, tab_close, tab_open, tabs,
    type_text, view_frame, view_subscribe, view_unsubscribe,
};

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
            tabs::WIRE => {
                let request = request!(tabs::v1::ChromeTabsRequestV1);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        manager
                            .tabs(&request.chrome_id, &request.expected_instance_id)
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome, pair, error) = outcome(result);
                let (instance_id, tab_list) = match pair {
                    Some((iid, list)) => (Some(iid), list),
                    None => (None, Vec::new()),
                };
                serde_json::to_value(tabs::v1::ChromeTabsResponseV1 {
                    outcome,
                    agent_id,
                    chrome_id: request.chrome_id,
                    instance_id,
                    tabs: tab_list,
                    error,
                })
            }
            tab_open::WIRE => {
                let request = request!(tab_open::v1::ChromeTabOpenRequestV1);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        manager
                            .tab_open_authorized(
                                &request.chrome_id,
                                &request.expected_instance_id,
                                &request.url,
                                request.activate,
                                request.auth_request_id.as_deref(),
                                request.task_id.as_deref(),
                                request.authenticated_principal.as_deref(),
                            )
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome, tab, error) = outcome(result);
                serde_json::to_value(tab_open::v1::ChromeTabOpenResponseV1 {
                    outcome,
                    agent_id,
                    tab,
                    error,
                })
            }
            tab_close::WIRE => {
                let request = request!(tab_close::v1::ChromeTabCloseRequestV1);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        manager
                            .tab_close(
                                &request.chrome_id,
                                &request.expected_instance_id,
                                &request.tab_id,
                                &request.lease_id,
                                request.lease_generation,
                                request.request_id.as_deref(),
                            )
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome, closed, error) = outcome(result);
                serde_json::to_value(tab_close::v1::ChromeTabCloseResponseV1 {
                    outcome,
                    agent_id,
                    chrome_id: request.chrome_id,
                    tab_id: request.tab_id,
                    closed: closed.unwrap_or(false),
                    error,
                })
            }
            tab_activate::WIRE => {
                let request = request!(tab_activate::v1::ChromeTabActivateRequestV1);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        manager
                            .tab_activate(
                                &request.chrome_id,
                                &request.expected_instance_id,
                                &request.tab_id,
                            )
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome, tab, error) = outcome(result);
                serde_json::to_value(tab_activate::v1::ChromeTabActivateResponseV1 {
                    outcome,
                    agent_id,
                    tab,
                    error,
                })
            }
            navigate::WIRE => {
                let request = request!(navigate::v1::ChromeNavigateRequestV1);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        manager
                            .navigate(
                                &request.chrome_id,
                                &request.expected_instance_id,
                                &request.tab_id,
                                request.expected_document_epoch,
                                &request.lease_id,
                                request.lease_generation,
                                &request.url,
                                request.request_id.as_deref(),
                            )
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome, receipt, error) = outcome(result);
                serde_json::to_value(navigate::v1::ChromeNavigateResponseV1 {
                    outcome,
                    agent_id,
                    receipt,
                    error,
                })
            }
            reload::WIRE => {
                let request = request!(reload::v1::ChromeReloadRequestV1);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        manager
                            .reload(
                                &request.chrome_id,
                                &request.expected_instance_id,
                                &request.tab_id,
                                request.expected_document_epoch,
                                &request.lease_id,
                                request.lease_generation,
                                request.ignore_cache,
                                request.request_id.as_deref(),
                            )
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome, receipt, error) = outcome(result);
                serde_json::to_value(reload::v1::ChromeReloadResponseV1 {
                    outcome,
                    agent_id,
                    receipt,
                    error,
                })
            }
            back::WIRE => {
                let request = request!(back::v1::ChromeBackRequestV1);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        manager
                            .back(
                                &request.chrome_id,
                                &request.expected_instance_id,
                                &request.tab_id,
                                request.expected_document_epoch,
                                &request.lease_id,
                                request.lease_generation,
                                request.request_id.as_deref(),
                            )
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome, receipt, error) = outcome(result);
                serde_json::to_value(back::v1::ChromeBackResponseV1 {
                    outcome,
                    agent_id,
                    receipt,
                    error,
                })
            }
            forward::WIRE => {
                let request = request!(forward::v1::ChromeForwardRequestV1);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        manager
                            .forward(
                                &request.chrome_id,
                                &request.expected_instance_id,
                                &request.tab_id,
                                request.expected_document_epoch,
                                &request.lease_id,
                                request.lease_generation,
                                request.request_id.as_deref(),
                            )
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome, receipt, error) = outcome(result);
                serde_json::to_value(forward::v1::ChromeForwardResponseV1 {
                    outcome,
                    agent_id,
                    receipt,
                    error,
                })
            }
            snapshot::WIRE => {
                let request = request!(snapshot::v1::ChromeSnapshotRequestV1);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        manager
                            .snapshot(
                                &request.chrome_id,
                                &request.expected_instance_id,
                                &request.tab_id,
                                request.max_elements,
                                request.max_text_bytes,
                            )
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome, snapshot, error) = outcome(result);
                serde_json::to_value(snapshot::v1::ChromeSnapshotResponseV1 {
                    outcome,
                    agent_id,
                    snapshot,
                    error,
                })
            }
            screenshot::WIRE => {
                let request = request!(screenshot::v1::ChromeScreenshotRequestV1);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        manager
                            .screenshot(
                                &request.chrome_id,
                                &request.expected_instance_id,
                                &request.tab_id,
                                request.full_page,
                            )
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome, screenshot, error) = outcome(result);
                serde_json::to_value(screenshot::v1::ChromeScreenshotResponseV1 {
                    outcome,
                    agent_id,
                    screenshot,
                    error,
                })
            }
            click::WIRE => {
                let request = request!(click::v1::ChromeClickRequestV1);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        manager
                            .click(
                                &request.chrome_id,
                                &request.expected_instance_id,
                                &request.tab_id,
                                request.expected_document_epoch,
                                &request.lease_id,
                                request.lease_generation,
                                &request.target,
                                request.button.as_deref(),
                                request.click_count,
                                request.request_id.as_deref(),
                            )
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome, receipt, error) = outcome(result);
                serde_json::to_value(click::v1::ChromeClickResponseV1 {
                    outcome,
                    agent_id,
                    receipt,
                    error,
                })
            }
            type_text::WIRE => {
                let request = request!(type_text::v1::ChromeTypeRequestV1);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        manager
                            .type_text(
                                &request.chrome_id,
                                &request.expected_instance_id,
                                &request.tab_id,
                                request.expected_document_epoch,
                                &request.lease_id,
                                request.lease_generation,
                                request.target.as_ref(),
                                &request.text,
                                request.submit,
                                request.request_id.as_deref(),
                            )
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome, receipt, error) = outcome(result);
                serde_json::to_value(type_text::v1::ChromeTypeResponseV1 {
                    outcome,
                    agent_id,
                    receipt,
                    error,
                })
            }
            press::WIRE => {
                let request = request!(press::v1::ChromePressRequestV1);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        manager
                            .press(
                                &request.chrome_id,
                                &request.expected_instance_id,
                                &request.tab_id,
                                request.expected_document_epoch,
                                &request.lease_id,
                                request.lease_generation,
                                &request.key,
                                &request.modifiers,
                                request.request_id.as_deref(),
                            )
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome, receipt, error) = outcome(result);
                serde_json::to_value(press::v1::ChromePressResponseV1 {
                    outcome,
                    agent_id,
                    receipt,
                    error,
                })
            }
            scroll::WIRE => {
                let request = request!(scroll::v1::ChromeScrollRequestV1);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        manager
                            .scroll(
                                &request.chrome_id,
                                &request.expected_instance_id,
                                &request.tab_id,
                                request.expected_document_epoch,
                                &request.lease_id,
                                request.lease_generation,
                                request.delta_x,
                                request.delta_y,
                                request.x,
                                request.y,
                                request.request_id.as_deref(),
                            )
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome, receipt, error) = outcome(result);
                serde_json::to_value(scroll::v1::ChromeScrollResponseV1 {
                    outcome,
                    agent_id,
                    receipt,
                    error,
                })
            }
            lease_acquire::WIRE => {
                let request = request!(lease_acquire::v1::ChromeLeaseAcquireRequestV1);
                match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        match manager
                            .lease_acquire(
                                &request.chrome_id,
                                &request.expected_instance_id,
                                &request.tab_id,
                                &request.holder_id,
                                request.holder_kind,
                                request.ttl_ms,
                                request.takeover,
                            )
                            .await
                        {
                            Ok(lease) => serde_json::to_value(
                                lease_acquire::v1::ChromeLeaseAcquireResponseV1 {
                                    outcome: ChromeOutcomeCode::Ok,
                                    agent_id,
                                    lease: Some(lease),
                                    current_holder: None,
                                    error: None,
                                },
                            ),
                            Err((fault, current_holder)) => serde_json::to_value(
                                lease_acquire::v1::ChromeLeaseAcquireResponseV1 {
                                    outcome: fault.code,
                                    agent_id,
                                    lease: None,
                                    current_holder,
                                    error: Some(fault.message.into()),
                                },
                            ),
                        }
                    }
                    Err(fault) => {
                        serde_json::to_value(lease_acquire::v1::ChromeLeaseAcquireResponseV1 {
                            outcome: fault.code,
                            agent_id,
                            lease: None,
                            current_holder: None,
                            error: Some(fault.message.into()),
                        })
                    }
                }
            }
            lease_release::WIRE => {
                let request = request!(lease_release::v1::ChromeLeaseReleaseRequestV1);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        manager
                            .lease_release(
                                &request.chrome_id,
                                &request.expected_instance_id,
                                &request.tab_id,
                                &request.lease_id,
                                request.lease_generation,
                            )
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome, released, error) = outcome(result);
                serde_json::to_value(lease_release::v1::ChromeLeaseReleaseResponseV1 {
                    outcome,
                    agent_id,
                    released: released.unwrap_or(false),
                    error,
                })
            }
            view_subscribe::WIRE => {
                let request = request!(view_subscribe::v1::ChromeViewSubscribeRequestV1);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        manager
                            .view_subscribe(
                                &request.chrome_id,
                                &request.expected_instance_id,
                                &request.tab_id,
                                request.max_width,
                                request.max_height,
                                request.quality,
                            )
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome, sub, error) = outcome(result);
                let (subscription_id, mode, document_epoch, viewport, initial_frame) = match sub {
                    Some((sid, m, ep, vp, fr)) => (Some(sid), Some(m), Some(ep), vp, fr),
                    None => (None, None, None, None, None),
                };
                serde_json::to_value(view_subscribe::v1::ChromeViewSubscribeResponseV1 {
                    outcome,
                    agent_id,
                    subscription_id,
                    mode,
                    document_epoch,
                    viewport,
                    initial_frame,
                    error,
                })
            }
            view_unsubscribe::WIRE => {
                let request = request!(view_unsubscribe::v1::ChromeViewUnsubscribeRequestV1);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        manager
                            .view_unsubscribe(
                                &request.chrome_id,
                                &request.expected_instance_id,
                                &request.tab_id,
                                &request.subscription_id,
                            )
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome, unsubscribed, error) = outcome(result);
                serde_json::to_value(view_unsubscribe::v1::ChromeViewUnsubscribeResponseV1 {
                    outcome,
                    agent_id,
                    unsubscribed: unsubscribed.unwrap_or(false),
                    error,
                })
            }
            view_frame::WIRE => {
                let request = request!(view_frame::v1::ChromeViewFrameRequestV1);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        manager
                            .view_frame(
                                &request.chrome_id,
                                &request.expected_instance_id,
                                &request.tab_id,
                                &request.subscription_id,
                                request.after_frame_seq,
                                request.ack_frame_seq,
                                request.wait_ms,
                            )
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome, data, error) = outcome(result);
                let (active, dropped_frames, frame, ended_reason) = match data {
                    Some((a, d, f, r)) => (a, d, f, r),
                    None => (false, 0, None, None),
                };
                serde_json::to_value(view_frame::v1::ChromeViewFrameResponseV1 {
                    outcome,
                    agent_id,
                    active,
                    dropped_frames,
                    frame,
                    ended_reason,
                    error,
                })
            }
            events::WIRE => {
                let request = request!(events::v1::ChromeEventsRequestV1);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        manager
                            .events(
                                &request.chrome_id,
                                &request.expected_instance_id,
                                request.after_seq,
                                request.limit,
                            )
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome, data, error) = outcome(result);
                let (latest_seq, evs) = data.unwrap_or((0, Vec::new()));
                serde_json::to_value(events::v1::ChromeEventsResponseV1 {
                    outcome,
                    agent_id,
                    latest_seq,
                    events: evs,
                    error,
                })
            }
            auth_status::WIRE => {
                let request = request!(auth_status::v1::ChromeAuthStatusRequestV1);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        manager
                            .auth_status(
                                &request.chrome_id,
                                request.expected_instance_id.as_deref(),
                                request.audit_limit.unwrap_or(32) as usize,
                            )
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome, data, error) = outcome(result);
                let (remote_control, instance_id, policies, requests, audit) = match data {
                    Some((rc, iid, pol, reqs, aud)) => (Some(rc), iid, pol, reqs, aud),
                    None => (None, None, Vec::new(), Vec::new(), Vec::new()),
                };
                serde_json::to_value(auth_status::v1::ChromeAuthStatusResponseV1 {
                    outcome,
                    agent_id,
                    chrome_id: request.chrome_id,
                    instance_id,
                    remote_control,
                    policies,
                    requests,
                    audit,
                    error,
                })
            }
            auth_request::WIRE => {
                let request = request!(auth_request::v1::ChromeAuthRequestRequestV1);
                let principal = request
                    .authenticated_principal
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(crate::auth::DEFAULT_PRINCIPAL_ID);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        manager
                            .auth_request(
                                &request.chrome_id,
                                &request.expected_instance_id,
                                principal,
                                &request.origin,
                                &request.purpose,
                                request.scope,
                                &request.task_id,
                                request.ttl_ms,
                            )
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome_code, data, error) = outcome(result);
                let (
                    readiness,
                    authorized,
                    denied_previously,
                    policy_revision,
                    policy_id,
                    req_view,
                ) = match data {
                    Some((
                        r,
                        crate::auth::AuthRequestOutcome::AlreadyAuthorized {
                            policy_revision,
                            policy_id,
                            ..
                        },
                    )) => (Some(r), true, false, Some(policy_revision), policy_id, None),
                    Some((
                        r,
                        crate::auth::AuthRequestOutcome::DeniedPreviously {
                            policy_revision, ..
                        },
                    )) => (Some(r), false, true, Some(policy_revision), None, None),
                    Some((r, crate::auth::AuthRequestOutcome::Pending(view))) => (
                        Some(r),
                        false,
                        false,
                        Some(view.policy_revision),
                        None,
                        Some(*view),
                    ),
                    None => (None, false, false, None, None, None),
                };
                serde_json::to_value(auth_request::v1::ChromeAuthRequestResponseV1 {
                    outcome: outcome_code,
                    agent_id,
                    chrome_id: request.chrome_id,
                    readiness,
                    authorized,
                    denied_previously,
                    policy_revision,
                    policy_id,
                    request: req_view,
                    error,
                })
            }
            auth_decide::WIRE => {
                let request = request!(auth_decide::v1::ChromeAuthDecideRequestV1);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        let Some(principal) = request
                            .authenticated_principal
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                        else {
                            return Ok(serde_json::to_value(
                                auth_decide::v1::ChromeAuthDecideResponseV1 {
                                    outcome: ChromeOutcomeCode::PermissionDenied,
                                    agent_id,
                                    chrome_id: request.chrome_id,
                                    request: None,
                                    error: Some("chrome_authenticated_principal_required".into()),
                                },
                            )?);
                        };
                        manager
                            .auth_decide(
                                principal,
                                &request.auth_request_id,
                                &request.nonce,
                                &request.chrome_id,
                                &request.expected_instance_id,
                                &request.origin,
                                request.scope,
                                request.decision,
                                request.idempotency_key,
                                request.once_ttl_ms,
                                request.reason,
                            )
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome, req_view, error) = outcome(result);
                serde_json::to_value(auth_decide::v1::ChromeAuthDecideResponseV1 {
                    outcome,
                    agent_id,
                    chrome_id: request.chrome_id,
                    request: req_view,
                    error,
                })
            }
            auth_revoke::WIRE => {
                let request = request!(auth_revoke::v1::ChromeAuthRevokeRequestV1);
                let result = match manager.check_agent(request.agent_id.as_deref()) {
                    Ok(()) => {
                        let Some(principal) = request
                            .authenticated_principal
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                        else {
                            return Ok(serde_json::to_value(
                                auth_revoke::v1::ChromeAuthRevokeResponseV1 {
                                    outcome: ChromeOutcomeCode::PermissionDenied,
                                    agent_id,
                                    chrome_id: request.chrome_id,
                                    policy_revision: None,
                                    detached_tab_count: 0,
                                    error: Some("chrome_authenticated_principal_required".into()),
                                },
                            )?);
                        };
                        manager
                            .auth_revoke(
                                principal,
                                &request.chrome_id,
                                request.expected_instance_id.as_deref(),
                                request.origin.as_deref(),
                                request.reason.as_deref(),
                            )
                            .await
                    }
                    Err(error) => Err(error),
                };
                let (outcome, data, error) = outcome(result);
                let (policy_revision, detached_tab_count) = match data {
                    Some((rev, detached)) => (Some(rev), detached),
                    None => (None, 0),
                };
                serde_json::to_value(auth_revoke::v1::ChromeAuthRevokeResponseV1 {
                    outcome,
                    agent_id,
                    chrome_id: request.chrome_id,
                    policy_revision,
                    detached_tab_count,
                    error,
                })
            }
            _ => anyhow::bail!("unsupported Chrome protocol unit"),
        }?)
    }
}
