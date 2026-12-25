use anyhow::{anyhow, Result};
use nession_chrome::model::{
    ChromeActionTarget, ChromeCoordinateTarget, ChromeLeaseHolderKind, ChromeMode,
    ChromePersistence,
};
use nession_chrome::protocol;
use nession_client::{proto_msg, wire, ClientConfig, ClientConnection};
use serde::Serialize;

use crate::args::ChromeAction;

fn print_json(value: &impl Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

pub fn is_remote(action: &ChromeAction) -> bool {
    !matches!(
        action,
        ChromeAction::Install { .. }
            | ChromeAction::Upgrade { .. }
            | ChromeAction::Rollback
            | ChromeAction::Status
            | ChromeAction::Uninstall
            | ChromeAction::Pair
    )
}

pub async fn run(server_url: &str, auth_token: &str, action: ChromeAction) -> Result<()> {
    let mut client = ClientConnection::connect(ClientConfig::new(server_url, auth_token)).await?;
    match action {
        ChromeAction::List { agent } => {
            let reply: protocol::list::v1::ChromeListResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_LIST,
                    protocol::list::v1::ChromeListRequestV1 {
                        agent_id: Some(agent),
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::Inspect {
            agent,
            chrome_id,
            expected_instance_id,
        } => {
            let reply: protocol::status::v1::ChromeStatusResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_STATUS,
                    protocol::status::v1::ChromeStatusRequestV1 {
                        agent_id: Some(agent),
                        chrome_id,
                        expected_instance_id,
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::Create {
            agent,
            name,
            headless,
        } => {
            let reply: protocol::create::v1::ChromeCreateResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_CREATE,
                    protocol::create::v1::ChromeCreateRequestV1 {
                        agent_id: Some(agent),
                        display_name: name,
                        mode: if headless {
                            ChromeMode::Headless
                        } else {
                            ChromeMode::Headful
                        },
                        persistence: ChromePersistence::Persistent,
                        auto_start: false,
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::Start { agent, chrome_id } => {
            let reply: protocol::start::v1::ChromeStartResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_START,
                    protocol::start::v1::ChromeStartRequestV1 {
                        agent_id: Some(agent),
                        chrome_id,
                        expected_instance_id: None,
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::Stop {
            agent,
            chrome_id,
            expected_instance_id,
        } => {
            let reply: protocol::stop::v1::ChromeStopResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_STOP,
                    protocol::stop::v1::ChromeStopRequestV1 {
                        agent_id: Some(agent),
                        chrome_id,
                        expected_instance_id,
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::Delete {
            agent,
            chrome_id,
            confirm,
        } => {
            let reply: protocol::delete::v1::ChromeDeleteResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_DELETE,
                    protocol::delete::v1::ChromeDeleteRequestV1 {
                        agent_id: Some(agent),
                        chrome_id,
                        expected_instance_id: None,
                        confirm_purge: confirm,
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::Disconnect {
            agent,
            chrome_id,
            expected_instance_id,
        } => {
            let reply: protocol::disconnect::v1::ChromeDisconnectResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_DISCONNECT,
                    protocol::disconnect::v1::ChromeDisconnectRequestV1 {
                        agent_id: Some(agent),
                        chrome_id,
                        expected_instance_id,
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::Tabs {
            agent,
            chrome_id,
            expected_instance_id,
        } => {
            let reply: protocol::tabs::v1::ChromeTabsResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_TABS,
                    protocol::tabs::v1::ChromeTabsRequestV1 {
                        agent_id: Some(agent),
                        chrome_id,
                        expected_instance_id,
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::TabOpen {
            agent,
            chrome_id,
            expected_instance_id,
            url,
        } => {
            let reply: protocol::tab_open::v1::ChromeTabOpenResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_TAB_OPEN,
                    protocol::tab_open::v1::ChromeTabOpenRequestV1 {
                        agent_id: Some(agent),
                        chrome_id,
                        expected_instance_id,
                        url: url.unwrap_or_else(|| "about:blank".into()),
                        activate: true,
                        request_id: None,
                        auth_request_id: None,
                        task_id: None,
                        authenticated_principal: None,
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::TabClose {
            agent,
            chrome_id,
            expected_instance_id,
            tab_id,
            lease_id,
            lease_generation,
            request_id,
        } => {
            let reply: protocol::tab_close::v1::ChromeTabCloseResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_TAB_CLOSE,
                    protocol::tab_close::v1::ChromeTabCloseRequestV1 {
                        agent_id: Some(agent),
                        chrome_id,
                        expected_instance_id,
                        tab_id,
                        lease_id,
                        lease_generation,
                        request_id,
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::TabActivate {
            agent,
            chrome_id,
            expected_instance_id,
            tab_id,
        } => {
            let reply: protocol::tab_activate::v1::ChromeTabActivateResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_TAB_ACTIVATE,
                    protocol::tab_activate::v1::ChromeTabActivateRequestV1 {
                        agent_id: Some(agent),
                        chrome_id,
                        expected_instance_id,
                        tab_id,
                        request_id: None,
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::Navigate {
            agent,
            chrome_id,
            expected_instance_id,
            tab_id,
            url,
            document_epoch,
            lease_id,
            lease_generation,
            request_id,
        } => {
            let reply: protocol::navigate::v1::ChromeNavigateResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_NAVIGATE,
                    protocol::navigate::v1::ChromeNavigateRequestV1 {
                        agent_id: Some(agent),
                        chrome_id,
                        expected_instance_id,
                        tab_id,
                        expected_document_epoch: document_epoch,
                        lease_id,
                        lease_generation,
                        url,
                        request_id,
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::Reload {
            agent,
            chrome_id,
            expected_instance_id,
            tab_id,
            ignore_cache,
            document_epoch,
            lease_id,
            lease_generation,
            request_id,
        } => {
            let reply: protocol::reload::v1::ChromeReloadResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_RELOAD,
                    protocol::reload::v1::ChromeReloadRequestV1 {
                        agent_id: Some(agent),
                        chrome_id,
                        expected_instance_id,
                        tab_id,
                        expected_document_epoch: document_epoch,
                        lease_id,
                        lease_generation,
                        ignore_cache,
                        request_id,
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::Back {
            agent,
            chrome_id,
            expected_instance_id,
            tab_id,
            document_epoch,
            lease_id,
            lease_generation,
            request_id,
        } => {
            let reply: protocol::back::v1::ChromeBackResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_BACK,
                    protocol::back::v1::ChromeBackRequestV1 {
                        agent_id: Some(agent),
                        chrome_id,
                        expected_instance_id,
                        tab_id,
                        expected_document_epoch: document_epoch,
                        lease_id,
                        lease_generation,
                        request_id,
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::Forward {
            agent,
            chrome_id,
            expected_instance_id,
            tab_id,
            document_epoch,
            lease_id,
            lease_generation,
            request_id,
        } => {
            let reply: protocol::forward::v1::ChromeForwardResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_FORWARD,
                    protocol::forward::v1::ChromeForwardRequestV1 {
                        agent_id: Some(agent),
                        chrome_id,
                        expected_instance_id,
                        tab_id,
                        expected_document_epoch: document_epoch,
                        lease_id,
                        lease_generation,
                        request_id,
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::Snapshot {
            agent,
            chrome_id,
            expected_instance_id,
            tab_id,
        } => {
            let reply: protocol::snapshot::v1::ChromeSnapshotResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_SNAPSHOT,
                    protocol::snapshot::v1::ChromeSnapshotRequestV1 {
                        agent_id: Some(agent),
                        chrome_id,
                        expected_instance_id,
                        tab_id,
                        max_elements: None,
                        max_text_bytes: None,
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::Screenshot {
            agent,
            chrome_id,
            expected_instance_id,
            tab_id,
            full_page,
        } => {
            let reply: protocol::screenshot::v1::ChromeScreenshotResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_SCREENSHOT,
                    protocol::screenshot::v1::ChromeScreenshotRequestV1 {
                        agent_id: Some(agent),
                        chrome_id,
                        expected_instance_id,
                        tab_id,
                        full_page,
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::Click {
            agent,
            chrome_id,
            expected_instance_id,
            tab_id,
            snapshot_id,
            ref_id,
            x,
            y,
            document_epoch,
            lease_id,
            lease_generation,
            request_id,
        } => {
            let target = if let Some(element_ref) = ref_id {
                ChromeActionTarget {
                    snapshot_id,
                    element_ref: Some(element_ref),
                    frame_id: None,
                    coordinate: None,
                }
            } else if let (Some(x), Some(y)) = (x, y) {
                ChromeActionTarget {
                    snapshot_id: None,
                    element_ref: None,
                    frame_id: None,
                    coordinate: Some(ChromeCoordinateTarget {
                        x,
                        y,
                        viewport_width: 0.0,
                        viewport_height: 0.0,
                        device_scale_factor: 1.0,
                        frame_seq: 0,
                    }),
                }
            } else {
                return Err(anyhow!(
                    "click requires either --ref-id or both --x and --y"
                ));
            };
            let reply: protocol::click::v1::ChromeClickResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_CLICK,
                    protocol::click::v1::ChromeClickRequestV1 {
                        agent_id: Some(agent),
                        chrome_id,
                        expected_instance_id,
                        tab_id,
                        expected_document_epoch: document_epoch,
                        lease_id,
                        lease_generation,
                        target,
                        button: None,
                        click_count: None,
                        request_id,
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::Type {
            agent,
            chrome_id,
            expected_instance_id,
            tab_id,
            text,
            snapshot_id,
            ref_id,
            submit,
            document_epoch,
            lease_id,
            lease_generation,
            request_id,
        } => {
            let target = ref_id.map(|element_ref| ChromeActionTarget {
                snapshot_id,
                element_ref: Some(element_ref),
                frame_id: None,
                coordinate: None,
            });
            let reply: protocol::type_text::v1::ChromeTypeResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_TYPE,
                    protocol::type_text::v1::ChromeTypeRequestV1 {
                        agent_id: Some(agent),
                        chrome_id,
                        expected_instance_id,
                        tab_id,
                        expected_document_epoch: document_epoch,
                        lease_id,
                        lease_generation,
                        target,
                        text,
                        submit,
                        request_id,
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::Press {
            agent,
            chrome_id,
            expected_instance_id,
            tab_id,
            key,
            document_epoch,
            lease_id,
            lease_generation,
            request_id,
        } => {
            let reply: protocol::press::v1::ChromePressResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_PRESS,
                    protocol::press::v1::ChromePressRequestV1 {
                        agent_id: Some(agent),
                        chrome_id,
                        expected_instance_id,
                        tab_id,
                        expected_document_epoch: document_epoch,
                        lease_id,
                        lease_generation,
                        key,
                        modifiers: Vec::new(),
                        request_id,
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::Scroll {
            agent,
            chrome_id,
            expected_instance_id,
            tab_id,
            delta_x,
            delta_y,
            document_epoch,
            lease_id,
            lease_generation,
            request_id,
        } => {
            let reply: protocol::scroll::v1::ChromeScrollResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_SCROLL,
                    protocol::scroll::v1::ChromeScrollRequestV1 {
                        agent_id: Some(agent),
                        chrome_id,
                        expected_instance_id,
                        tab_id,
                        expected_document_epoch: document_epoch,
                        lease_id,
                        lease_generation,
                        x: None,
                        y: None,
                        delta_x,
                        delta_y,
                        request_id,
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::LeaseAcquire {
            agent,
            chrome_id,
            expected_instance_id,
            tab_id,
            holder_id,
            takeover,
            ttl_ms,
        } => {
            let reply: protocol::lease_acquire::v1::ChromeLeaseAcquireResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_LEASE_ACQUIRE,
                    protocol::lease_acquire::v1::ChromeLeaseAcquireRequestV1 {
                        agent_id: Some(agent),
                        chrome_id,
                        expected_instance_id,
                        tab_id,
                        holder_kind: ChromeLeaseHolderKind::Cli,
                        holder_id,
                        takeover,
                        ttl_ms,
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::LeaseRelease {
            agent,
            chrome_id,
            expected_instance_id,
            tab_id,
            lease_id,
            lease_generation,
        } => {
            let reply: protocol::lease_release::v1::ChromeLeaseReleaseResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_LEASE_RELEASE,
                    protocol::lease_release::v1::ChromeLeaseReleaseRequestV1 {
                        agent_id: Some(agent),
                        chrome_id,
                        expected_instance_id,
                        tab_id,
                        lease_id,
                        lease_generation,
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::ViewSubscribe {
            agent,
            chrome_id,
            expected_instance_id,
            tab_id,
            max_width,
            max_height,
        } => {
            let reply: protocol::view_subscribe::v1::ChromeViewSubscribeResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_VIEW_SUBSCRIBE,
                    protocol::view_subscribe::v1::ChromeViewSubscribeRequestV1 {
                        agent_id: Some(agent),
                        chrome_id,
                        expected_instance_id,
                        tab_id,
                        max_width,
                        max_height,
                        quality: None,
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::ViewUnsubscribe {
            agent,
            chrome_id,
            expected_instance_id,
            tab_id,
            subscription_id,
        } => {
            let reply: protocol::view_unsubscribe::v1::ChromeViewUnsubscribeResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_VIEW_UNSUBSCRIBE,
                    protocol::view_unsubscribe::v1::ChromeViewUnsubscribeRequestV1 {
                        agent_id: Some(agent),
                        chrome_id,
                        expected_instance_id,
                        tab_id,
                        subscription_id,
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::ViewFrame {
            agent,
            chrome_id,
            expected_instance_id,
            tab_id,
            subscription_id,
            after_frame_seq,
        } => {
            let reply: protocol::view_frame::v1::ChromeViewFrameResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_VIEW_FRAME,
                    protocol::view_frame::v1::ChromeViewFrameRequestV1 {
                        agent_id: Some(agent),
                        chrome_id,
                        expected_instance_id,
                        tab_id,
                        subscription_id,
                        after_frame_seq,
                        ack_frame_seq: None,
                        wait_ms: None,
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::Events {
            agent,
            chrome_id,
            expected_instance_id,
            after_seq,
        } => {
            let reply: protocol::events::v1::ChromeEventsResponseV1 = client
                .request_extension(proto_msg(
                    wire::CHROME_EVENTS,
                    protocol::events::v1::ChromeEventsRequestV1 {
                        agent_id: Some(agent),
                        chrome_id,
                        expected_instance_id,
                        after_seq,
                        limit: None,
                    },
                ))
                .await?;
            print_json(&reply)
        }
        ChromeAction::Install { .. }
        | ChromeAction::Status
        | ChromeAction::Uninstall
        | ChromeAction::Upgrade { .. }
        | ChromeAction::Rollback
        | ChromeAction::Pair => unreachable!("local Chrome actions do not use remote transport"),
    }
}
