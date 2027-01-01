#![cfg(unix)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine;
use nession_chrome::adapter::{
    parse_ax_tree_snapshot, AdapterActionOutcome, AdapterScreenshot, AdapterSnapshot,
    ExternalCommandBridge, ExternalTabCommand, ExternalTabReply,
};
use nession_chrome::agent::ChromeExtension;
use nession_chrome::manager::{AuthorizedTab, ChromeManager, Fault};
use nession_chrome::model::{
    ChromeElementBounds, ChromeEventKind, ChromeMode, ChromeOutcomeCode, ChromePersistence,
    ChromeSnapshotElement, ChromeTabAccess, ChromeViewportMetrics,
};
use nession_chrome::tools::ChromeTools;
use nession_common::extension::{AgentExtension, ExtensionContext};
use nession_mcp::provider::McpToolProvider;
use nession_mcp::tool::{ToolContent, ToolContext};
use nession_mcp::{UnavailableClusterBackend, UnavailableNodeBackend};
use serde_json::{json, Value};
use uuid::Uuid;

// Minimal valid 1x1 PNG (67 bytes).
const TINY_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

struct FakeExtensionBridge {
    click_count: AtomicUsize,
    screenshot_count: AtomicUsize,
    origin: String,
    url: String,
    open_final_url: std::sync::Mutex<Option<(String, String)>>,
    navigate_final_url: std::sync::Mutex<Option<(String, String)>>,
    closed_owned_tabs: std::sync::Mutex<Vec<Uuid>>,
}

impl FakeExtensionBridge {
    fn new(origin: &str, url: &str) -> Self {
        Self {
            click_count: AtomicUsize::new(0),
            screenshot_count: AtomicUsize::new(0),
            origin: origin.to_owned(),
            url: url.to_owned(),
            open_final_url: std::sync::Mutex::new(None),
            navigate_final_url: std::sync::Mutex::new(None),
            closed_owned_tabs: std::sync::Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl ExternalCommandBridge for FakeExtensionBridge {
    async fn execute(&self, command: ExternalTabCommand) -> Result<ExternalTabReply, Fault> {
        match command {
            ExternalTabCommand::OpenOwnedTab { url, .. } => {
                if let Some((final_url, final_origin)) = self
                    .open_final_url
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
                {
                    return Ok(ExternalTabReply::OwnedTabOpened {
                        url: final_url,
                        origin: final_origin,
                        title: "Redirected Owned Tab".into(),
                    });
                }
                let origin = nession_chrome::adapter::origin_from_url(&url);
                Ok(ExternalTabReply::OwnedTabOpened {
                    url,
                    origin,
                    title: "Owned Background Tab".into(),
                })
            }
            ExternalTabCommand::CloseOwnedTab { local_id } => {
                self.closed_owned_tabs
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(local_id);
                Ok(ExternalTabReply::OwnedTabClosed { closed: true })
            }
            ExternalTabCommand::TabActivate { .. } => Ok(ExternalTabReply::TabActivated {
                url: self.url.clone(),
                origin: self.origin.clone(),
                title: "Fixture Page".into(),
            }),
            ExternalTabCommand::Navigate { url, .. } => {
                if let Some((final_url, final_origin)) = self
                    .navigate_final_url
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
                {
                    return Ok(ExternalTabReply::Action(AdapterActionOutcome {
                        url: final_url,
                        origin: final_origin,
                        navigated: true,
                    }));
                }
                let origin = nession_chrome::adapter::origin_from_url(&url);
                Ok(ExternalTabReply::Action(AdapterActionOutcome {
                    url,
                    origin,
                    navigated: true,
                }))
            }
            ExternalTabCommand::Reload { .. }
            | ExternalTabCommand::Back { .. }
            | ExternalTabCommand::Forward { .. } => {
                Ok(ExternalTabReply::Action(AdapterActionOutcome {
                    url: self.url.clone(),
                    origin: self.origin.clone(),
                    navigated: true,
                }))
            }
            ExternalTabCommand::Click { .. } => {
                self.click_count.fetch_add(1, Ordering::SeqCst);
                Ok(ExternalTabReply::Action(AdapterActionOutcome {
                    url: self.url.clone(),
                    origin: self.origin.clone(),
                    navigated: false,
                }))
            }
            ExternalTabCommand::SelectOption {
                backend_node_id,
                value,
                label,
                index,
                ..
            } => {
                if backend_node_id == 101 {
                    return Ok(ExternalTabReply::Denied {
                        code: ChromeOutcomeCode::InvalidRequest,
                        message: "chrome_element_not_select".into(),
                    });
                }
                let selected = if let Some(v) = value {
                    nession_chrome::model::ChromeSelectedOption {
                        label: v.clone(),
                        value: v,
                        index: 1,
                    }
                } else if let Some(l) = label {
                    nession_chrome::model::ChromeSelectedOption {
                        value: l.to_ascii_lowercase(),
                        label: l,
                        index: 2,
                    }
                } else {
                    let idx = index.unwrap_or(0);
                    nession_chrome::model::ChromeSelectedOption {
                        value: format!("opt_{idx}"),
                        label: format!("Option {idx}"),
                        index: idx,
                    }
                };
                Ok(ExternalTabReply::SelectOption {
                    outcome: AdapterActionOutcome {
                        url: self.url.clone(),
                        origin: self.origin.clone(),
                        navigated: false,
                    },
                    selected,
                })
            }
            ExternalTabCommand::Type { .. }
            | ExternalTabCommand::Press { .. }
            | ExternalTabCommand::Scroll { .. } => {
                Ok(ExternalTabReply::Action(AdapterActionOutcome {
                    url: self.url.clone(),
                    origin: self.origin.clone(),
                    navigated: false,
                }))
            }
            ExternalTabCommand::Snapshot { .. } => {
                Ok(ExternalTabReply::Snapshot(AdapterSnapshot {
                    url: self.url.clone(),
                    origin: self.origin.clone(),
                    title: "Fixture Page".into(),
                    viewport: Some(ChromeViewportMetrics {
                        width: 1280.0,
                        height: 720.0,
                        scroll_x: 0.0,
                        scroll_y: 0.0,
                        device_scale_factor: 1.0,
                    }),
                    elements: vec![
                        ChromeSnapshotElement {
                            ref_id: "e1".into(),
                            role: "button".into(),
                            name: "Submit".into(),
                            tag: Some("button".into()),
                            value: None,
                            selected_label: None,
                            interactive: true,
                            disabled: false,
                            redacted: false,
                            frame_id: None,
                            bounds: None,
                        },
                        ChromeSnapshotElement {
                            ref_id: "e2".into(),
                            role: "textbox".into(),
                            name: "[REDACTED]".into(),
                            tag: Some("input".into()),
                            value: None,
                            selected_label: None,
                            interactive: true,
                            disabled: false,
                            redacted: true,
                            frame_id: None,
                            bounds: None,
                        },
                        ChromeSnapshotElement {
                            ref_id: "e3".into(),
                            role: "combobox".into(),
                            name: "Mode".into(),
                            tag: Some("select".into()),
                            value: Some("daily".into()),
                            selected_label: Some("Daily".into()),
                            interactive: true,
                            disabled: false,
                            redacted: false,
                            frame_id: None,
                            bounds: None,
                        },
                    ],
                    readable_text: "Welcome to Fixture".into(),
                    truncated: false,
                    truncation_reason: None,
                    backend_node_ids: HashMap::from([("e1".into(), 101), ("e3".into(), 103)]),
                }))
            }
            ExternalTabCommand::Screenshot { .. } => {
                self.screenshot_count.fetch_add(1, Ordering::SeqCst);
                let b64 = base64::engine::general_purpose::STANDARD.encode(TINY_PNG);
                Ok(ExternalTabReply::Screenshot(AdapterScreenshot {
                    url: self.url.clone(),
                    origin: self.origin.clone(),
                    mime_type: "image/png".into(),
                    width_px: 1,
                    height_px: 1,
                    byte_length: TINY_PNG.len() as u64,
                    viewport: Some(ChromeViewportMetrics {
                        width: 1280.0,
                        height: 720.0,
                        scroll_x: 0.0,
                        scroll_y: 0.0,
                        device_scale_factor: 1.0,
                    }),
                    image_b64: b64,
                }))
            }
        }
    }
}

async fn setup_external(
    access: ChromeTabAccess,
) -> anyhow::Result<(
    tempfile::TempDir,
    Arc<ChromeManager>,
    Arc<FakeExtensionBridge>,
    nession_chrome::manager::Attachment,
    String,
    String,
    String,
)> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    std::fs::set_permissions(&root, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    let manager = ChromeManager::open(
        "agent-5309".into(),
        ExtensionContext::new("chrome", root),
        None,
    )
    .await?;
    let bridge = Arc::new(FakeExtensionBridge::new(
        "https://fixture.example",
        "https://fixture.example/app",
    ));
    let profile_id = Uuid::new_v4();
    let attachment = manager
        .attach_external_with_bridge(
            "agent-5309",
            profile_id,
            "Paired Browser",
            Arc::clone(&bridge) as Arc<dyn ExternalCommandBridge>,
        )
        .await
        .map_err(|f| anyhow::anyhow!("{f:?}"))?;
    let local_tab = Uuid::new_v4();
    manager
        .replace_inventory(
            &attachment,
            vec![AuthorizedTab {
                local_id: local_tab,
                origin: "https://fixture.example".into(),
                access,
                ownership: nession_chrome::model::ChromeTabOwnership::Manual,
            }],
        )
        .await
        .map_err(|f| anyhow::anyhow!("{f:?}"))?;
    let list = manager.list().await;
    let instance = list
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("missing attached instance"))?;
    let chrome_id = instance.chrome_id;
    let instance_id = instance
        .instance_id
        .ok_or_else(|| anyhow::anyhow!("missing instance_id"))?;
    let tab_id = instance
        .shared_tabs
        .first()
        .ok_or_else(|| anyhow::anyhow!("missing shared tab"))?
        .handle
        .tab_id
        .clone();
    Ok((
        dir,
        manager,
        bridge,
        attachment,
        chrome_id,
        instance_id,
        tab_id,
    ))
}

#[tokio::test]
async fn sc01_unified_contract_refusals_and_security_boundaries() {
    let (_dir, manager, _bridge, _att, chrome_id, instance_id, tab_id) =
        setup_external(ChromeTabAccess::ReadOnly).await.unwrap();
    let ext = ChromeExtension(Arc::clone(&manager));

    // Stale instance_id -> stale
    let stale: Value = ext
        .handle_command(
            "chrome.tabs",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": Uuid::new_v4().to_string()
            }),
        )
        .await
        .unwrap();
    assert_eq!(stale["outcome"], "stale");

    // Foreign agent_id -> not_found
    let foreign: Value = ext
        .handle_command(
            "chrome.tabs",
            json!({
                "agent_id": "other-agent",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id
            }),
        )
        .await
        .unwrap();
    assert_eq!(foreign["outcome"], "not_found");

    // External extension does not support tab_open -> unsupported
    let unsupported: Value = ext
        .handle_command(
            "chrome.tab-open",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "url": "https://fixture.example/new"
            }),
        )
        .await
        .unwrap();
    assert_eq!(unsupported["outcome"], "unsupported");

    // Acquire lease on ReadOnly tab -> permission_denied
    let ro_lease: Value = ext
        .handle_command(
            "chrome.lease-acquire",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "holder_kind": "agent",
                "holder_id": "agent-client-1"
            }),
        )
        .await
        .unwrap();
    assert_eq!(ro_lease["outcome"], "permission_denied");

    // Non-mutating reads succeed even on ReadOnly tab
    let snap: Value = ext
        .handle_command(
            "chrome.snapshot",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id
            }),
        )
        .await
        .unwrap();
    assert_eq!(snap["outcome"], "ok");

    // Security invariant: no raw CDP, JS eval, or cookie export in protocol or MCP catalog
    for desc in nession_chrome::protocol::descriptors().unwrap() {
        let wire = desc.id.to_string().to_lowercase();
        assert!(!wire.contains("cdp") && !wire.contains("eval") && !wire.contains("cookie"));
    }
    for tool in nession_chrome::tools::published_descriptors() {
        let name = tool.name.to_lowercase();
        assert!(!name.contains("cdp") && !name.contains("eval") && !name.contains("cookie"));
    }
}

#[tokio::test]
async fn sc02_and_sc03_actions_lease_contention_takeover_revocation_and_idempotency() {
    let (_dir, manager, bridge, attachment, chrome_id, instance_id, tab_id) =
        setup_external(ChromeTabAccess::Interactive).await.unwrap();
    let ext = ChromeExtension(Arc::clone(&manager));

    // Holder A acquires exclusive lease
    let lease_a: Value = ext
        .handle_command(
            "chrome.lease-acquire",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "holder_kind": "human",
                "holder_id": "human-a",
                "takeover": false,
                "ttl_ms": 30000
            }),
        )
        .await
        .unwrap();
    assert_eq!(lease_a["outcome"], "ok");
    let lease_a_id = lease_a["lease"]["lease_id"].as_str().unwrap().to_owned();
    let lease_a_gen = lease_a["lease"]["lease_generation"].as_u64().unwrap();
    assert_eq!(lease_a_gen, 1);

    // Holder B without takeover -> conflict
    let conflict: Value = ext
        .handle_command(
            "chrome.lease-acquire",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "holder_kind": "agent",
                "holder_id": "agent-b",
                "takeover": false,
                "ttl_ms": 30000
            }),
        )
        .await
        .unwrap();
    assert_eq!(conflict["outcome"], "conflict");

    // Concurrent non-mutating reads succeed while lease is held by Holder A
    let tabs: Value = ext
        .handle_command(
            "chrome.tabs",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id
            }),
        )
        .await
        .unwrap();
    assert_eq!(tabs["outcome"], "ok");
    assert_eq!(tabs["tabs"].as_array().unwrap().len(), 1);

    let snap: Value = ext
        .handle_command(
            "chrome.snapshot",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id
            }),
        )
        .await
        .unwrap();
    assert_eq!(snap["outcome"], "ok");
    let initial_epoch = snap["snapshot"]["document_epoch"].as_u64().unwrap();

    let shot: Value = ext
        .handle_command(
            "chrome.screenshot",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "full_page": false
            }),
        )
        .await
        .unwrap();
    assert_eq!(shot["outcome"], "ok");
    assert_eq!(shot["screenshot"]["mime_type"], "image/png");

    // Forbidden URL scheme -> permission_denied and NOT cached for idempotency
    let bad_nav: Value = ext
        .handle_command(
            "chrome.navigate",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": initial_epoch,
                "lease_id": lease_a_id,
                "lease_generation": lease_a_gen,
                "url": "chrome://settings",
                "request_id": "req-forbidden"
            }),
        )
        .await
        .unwrap();
    assert_eq!(bad_nav["outcome"], "permission_denied");

    let bad_nav_retry: Value = ext
        .handle_command(
            "chrome.navigate",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": initial_epoch,
                "lease_id": lease_a_id,
                "lease_generation": lease_a_gen,
                "url": "javascript:alert(1)",
                "request_id": "req-forbidden"
            }),
        )
        .await
        .unwrap();
    assert_eq!(bad_nav_retry["outcome"], "permission_denied");

    // Committed click with request_id; replay returns cached receipt without re-executing
    let click_req = json!({
        "agent_id": "agent-5309",
        "chrome_id": chrome_id,
        "expected_instance_id": instance_id,
        "tab_id": tab_id,
        "expected_document_epoch": initial_epoch,
        "lease_id": lease_a_id,
        "lease_generation": lease_a_gen,
        "target": {
            "coordinate": {
                "x": 100.0,
                "y": 200.0,
                "viewport_width": 1280.0,
                "viewport_height": 720.0,
                "device_scale_factor": 1.0,
                "frame_seq": 0
            }
        },
        "request_id": "req-click-1"
    });
    let r1: Value = ext
        .handle_command("chrome.click", click_req.clone())
        .await
        .unwrap();
    assert_eq!(r1["outcome"], "ok");
    assert_eq!(bridge.click_count.load(Ordering::SeqCst), 1);

    let r2: Value = ext.handle_command("chrome.click", click_req).await.unwrap();
    assert_eq!(r2["outcome"], "ok");
    assert_eq!(bridge.click_count.load(Ordering::SeqCst), 1);

    // Navigate + type + press + scroll + reload + back + forward + tab-activate
    let nav: Value = ext
        .handle_command(
            "chrome.navigate",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": initial_epoch,
                "lease_id": lease_a_id,
                "lease_generation": lease_a_gen,
                "url": "https://fixture.example/next",
                "request_id": "req-nav-1"
            }),
        )
        .await
        .unwrap();
    assert_eq!(nav["outcome"], "ok");
    let doc_epoch = nav["receipt"]["document_epoch"].as_u64().unwrap();

    let typed: Value = ext
        .handle_command(
            "chrome.type",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_a_id,
                "lease_generation": lease_a_gen,
                "text": "hello world",
                "submit": true
            }),
        )
        .await
        .unwrap();
    assert_eq!(typed["outcome"], "ok");

    // Holder B explicitly takes over the lease
    let lease_b: Value = ext
        .handle_command(
            "chrome.lease-acquire",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "holder_kind": "agent",
                "holder_id": "agent-b",
                "takeover": true,
                "ttl_ms": 30000
            }),
        )
        .await
        .unwrap();
    assert_eq!(lease_b["outcome"], "ok");
    let lease_b_id = lease_b["lease"]["lease_id"].as_str().unwrap().to_owned();
    let lease_b_gen = lease_b["lease"]["lease_generation"].as_u64().unwrap();
    assert_eq!(lease_b_gen, 2);
    assert_ne!(lease_a_id, lease_b_id);

    // Holder A's old lease is now fenced (stale)
    let fenced: Value = ext
        .handle_command(
            "chrome.press",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_a_id,
                "lease_generation": lease_a_gen,
                "key": "Enter"
            }),
        )
        .await
        .unwrap();
    assert_eq!(fenced["outcome"], "stale");

    // Local revocation immediately invalidates Holder B's active lease
    manager
        .replace_inventory(&attachment, Vec::new())
        .await
        .unwrap();
    let after_revoke: Value = ext
        .handle_command(
            "chrome.scroll",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_b_id,
                "lease_generation": lease_b_gen,
                "delta_x": 0.0,
                "delta_y": 120.0
            }),
        )
        .await
        .unwrap();
    assert!(matches!(
        after_revoke["outcome"].as_str(),
        Some("not_found" | "stale")
    ));
}

#[tokio::test]
async fn sc04_bounded_view_stream_backpressure_and_teardown() {
    let (_dir, manager, _bridge, attachment, chrome_id, instance_id, tab_id) =
        setup_external(ChromeTabAccess::Interactive).await.unwrap();
    let ext = ChromeExtension(Arc::clone(&manager));

    let sub: Value = ext
        .handle_command(
            "chrome.view-subscribe",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "max_width": 640,
                "max_height": 360,
                "quality": 70
            }),
        )
        .await
        .unwrap();
    assert_eq!(sub["outcome"], "ok");
    assert_eq!(sub["mode"], "screenshot_refresh");
    let sub_id = sub["subscription_id"].as_str().unwrap().to_owned();

    // Wait briefly so refresh producer emits frames while consumer hasn't read (backpressure)
    tokio::time::sleep(std::time::Duration::from_millis(650)).await;

    // Control plane remains unblocked while view stream is active
    let snap: Value = ext
        .handle_command(
            "chrome.snapshot",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id
            }),
        )
        .await
        .unwrap();
    assert_eq!(snap["outcome"], "ok");

    // Pull latest frame — bounded delivery works cleanly
    let poll: Value = ext
        .handle_command(
            "chrome.view-frame",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "subscription_id": sub_id,
                "after_frame_seq": 0,
                "wait_ms": 50
            }),
        )
        .await
        .unwrap();
    assert_eq!(poll["outcome"], "ok");
    assert_eq!(poll["active"], true);
    assert!(poll["frame"].is_object());

    // Local tab revocation tears down the view stream and emits AccessRevoked
    manager
        .replace_inventory(&attachment, Vec::new())
        .await
        .unwrap();

    let after_revoke_frame: Value = ext
        .handle_command(
            "chrome.view-frame",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "subscription_id": sub_id,
                "after_frame_seq": 0,
                "wait_ms": 10
            }),
        )
        .await
        .unwrap();
    assert_ne!(after_revoke_frame["active"], true);

    let (_latest, events) = manager
        .events(&chrome_id, &instance_id, Some(0), Some(64))
        .await
        .unwrap();
    assert!(
        events
            .iter()
            .any(|e| e.kind == ChromeEventKind::AccessRevoked
                || e.kind == ChromeEventKind::StreamStopped),
        "expected AccessRevoked/StreamStopped event after tab revocation, got: {events:?}"
    );
}

#[tokio::test]
async fn dropping_manager_with_active_view_stream_releases_lock_immediately() {
    let (_dir, manager, _bridge, _attachment, chrome_id, instance_id, tab_id) =
        setup_external(ChromeTabAccess::Interactive).await.unwrap();
    let context = manager.context().clone();
    let ext = ChromeExtension(Arc::clone(&manager));

    let sub: Value = ext
        .handle_command(
            "chrome.view-subscribe",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "max_width": 640,
                "max_height": 360,
                "quality": 70
            }),
        )
        .await
        .unwrap();
    assert_eq!(sub["outcome"], "ok");

    // Dropping the manager while a view-stream producer is live must not retain
    // a strong Arc cycle that keeps registry.lock held across reopen (#5603).
    drop(ext);
    drop(manager);

    let reopened = ChromeManager::open("agent-5309".into(), context.clone(), None)
        .await
        .expect("reopen must succeed immediately after dropping manager with active view stream");
    let contention = ChromeManager::open("agent-5309".into(), context, None)
        .await
        .err()
        .expect("live reopened manager must still hold exclusive flock");
    assert_eq!(contention.kind(), std::io::ErrorKind::WouldBlock);
    drop(reopened);
}

#[tokio::test]
async fn sc05_mcp_catalog_stability_annotations_native_image_and_redaction() {
    let (_dir, manager, _bridge, _attachment, chrome_id, instance_id, tab_id) =
        setup_external(ChromeTabAccess::Interactive).await.unwrap();

    // 1. Canonical catalog matches published descriptors (25 active tools, 1 retired)
    let inventory: nession_mcp::OwnerContractsDocument = serde_json::from_str(include_str!(
        "../../nession-mcp/catalog/mcp-owner-contracts.v1.json"
    ))
    .unwrap();
    let owner = inventory
        .owners
        .into_iter()
        .find(|entry| entry.owner_id == nession_chrome::tools::OWNER)
        .expect("chrome owner must exist in mcp-owner-contracts.v1.json");
    assert_eq!(owner.tools, nession_chrome::tools::published_descriptors());
    assert_eq!(owner.tools.len(), 25);
    assert_eq!(owner.retired_tools, vec!["nession_chrome_auth_request"]);

    // 2. Catalog stability across online -> offline transitions
    let provider = ChromeTools(Arc::clone(&manager));
    let online_names: Vec<String> = provider
        .tools()
        .unwrap()
        .into_iter()
        .map(|t| t.name().to_owned())
        .collect();
    assert_eq!(online_names.len(), 25);

    // 3. nession_chrome_screenshot emits native ToolContent::Image with NO image_b64 in structuredContent
    let shot_tool = provider
        .tools()
        .unwrap()
        .into_iter()
        .find(|t| t.name() == "nession_chrome_screenshot")
        .unwrap();
    let mut args = serde_json::Map::new();
    args.insert("agent_id".into(), json!("agent-5309"));
    args.insert("chrome_id".into(), json!(chrome_id));
    args.insert("expected_instance_id".into(), json!(instance_id));
    args.insert("tab_id".into(), json!(tab_id));
    args.insert("full_page".into(), json!(false));

    let ctx = ToolContext::new(
        Arc::new(UnavailableClusterBackend::new("test")),
        Arc::new(UnavailableNodeBackend::new("test")),
    );
    let reply = shot_tool.call_reply(&ctx, args).await.unwrap();
    assert!(!reply.is_error);
    assert!(
        reply.structured.get("image_b64").is_none(),
        "image_b64 MUST NOT appear in structuredContent"
    );
    assert_eq!(reply.structured["mime_type"], "image/png");
    assert_eq!(reply.content.len(), 1);
    match &reply.content[0] {
        ToolContent::Image { data, mime_type } => {
            assert_eq!(mime_type, "image/png");
            assert!(!data.is_empty());
        }
        other => panic!("expected ToolContent::Image, got {other:?}"),
    }

    // 4. Password redaction in AX tree parser
    let ax_nodes = vec![
        json!({
            "nodeId": "1",
            "role": { "value": "textbox" },
            "name": { "value": "Password" },
            "value": { "value": "SuperSecret123!" },
            "properties": [
                { "name": "inputType", "value": { "value": "password" } }
            ]
        }),
        json!({
            "nodeId": "2",
            "role": { "value": "button" },
            "name": { "value": "Sign In" }
        }),
    ];
    let (elements, readable, _, _) = parse_ax_tree_snapshot(&ax_nodes, 64, 4096);
    let serialized = serde_json::to_string(&elements).unwrap();
    assert!(
        !serialized.contains("SuperSecret123!") && !readable.contains("SuperSecret123!"),
        "password value leaked into snapshot!"
    );
    assert!(elements.iter().any(|e| e.redacted));

    // 5. Disconnect external instance -> catalog remains identical (23 tools)
    manager
        .disconnect(&chrome_id, Some(&instance_id))
        .await
        .unwrap();
    let offline_names: Vec<String> = provider
        .tools()
        .unwrap()
        .into_iter()
        .map(|t| t.name().to_owned())
        .collect();
    assert_eq!(online_names, offline_names);
}

#[tokio::test]
async fn sc01_managed_instance_offline_and_lifecycle_refusals() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::set_permissions(&root, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let manager = ChromeManager::open(
        "agent-5309".into(),
        ExtensionContext::new("chrome", root),
        None,
    )
    .await
    .unwrap();
    let created = manager
        .create(
            "Managed Test",
            ChromeMode::Headless,
            ChromePersistence::Ephemeral,
            false,
        )
        .await
        .unwrap();
    let err = manager
        .tabs(&created.chrome_id, &Uuid::new_v4().to_string())
        .await
        .unwrap_err();
    assert!(matches!(
        err.code,
        ChromeOutcomeCode::Offline | ChromeOutcomeCode::Stale
    ));
}

#[tokio::test]
#[ignore = "requires NESSION_CHROME_TEST_EXECUTABLE pointing to a real sandboxed Chrome binary"]
async fn sc02_sc04_managed_cdp_real_browser() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let executable = std::env::var("NESSION_CHROME_FIXTURE_EXECUTABLE")
        .or_else(|_| std::env::var("NESSION_CHROME_TEST_EXECUTABLE"))
        .expect("set NESSION_CHROME_FIXTURE_EXECUTABLE or NESSION_CHROME_TEST_EXECUTABLE");

    // Start a tiny local HTTP fixture server with interactive controls & a password field.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let body = if req.contains("GET /page2") {
                    "<!doctype html><html><head><title>Page Two</title></head><body><h1>Page Two</h1><a href='/'>Home</a></body></html>"
                } else {
                    "<!doctype html><html><head><title>Fixture One</title></head><body><h1>Fixture One</h1><label>Name <input id='name' type='text' value=''></label><label>Timeout <input id='timeout' type='number' value='900'></label><label>Notes <textarea id='notes'>old notes</textarea></label><label>Mode <select id='mode'><option value='daily'>Daily</option><option value='pinned'>Pinned revision</option><option value='off' disabled>Disabled opt</option></select></label><label>Locked <select id='locked' disabled><option value='a'>Alpha</option></select></label><label>Secret <input id='pw' type='password' value='TopSecretPass99!'></label><button id='btn' onclick=\"document.getElementById('out').textContent='Clicked:'+document.getElementById('name').value\">Go</button><div id='out'>idle</div><div id='select-events'>0:0</div><a href='/page2'>Next</a><script>const m=document.getElementById('mode');let ic=0,cc=0;m.addEventListener('input',()=>{ic++;document.getElementById('select-events').textContent=ic+':'+cc;});m.addEventListener('change',()=>{cc++;document.getElementById('select-events').textContent=ic+':'+cc;});const t=document.getElementById('timeout');t.addEventListener('input',()=>{if(t.value==='')t.value='0';});</script></body></html>"
                };
                let body = body.replace(
                    "</body>",
                    concat!(include_str!("fixtures/semantic-page.html"), "</body>"),
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::set_permissions(&root, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let manager = ChromeManager::open(
        "agent-real-cdp".into(),
        ExtensionContext::new("chrome", root),
        Some(std::path::Path::new(&executable)),
    )
    .await
    .unwrap();
    let ext = ChromeExtension(Arc::clone(&manager));

    // Create + start managed headless Chrome
    let created = manager
        .create(
            "Real CDP Managed",
            ChromeMode::Headless,
            ChromePersistence::Ephemeral,
            true,
        )
        .await
        .unwrap();
    let chrome_id = created.chrome_id;
    let instance_id = created
        .instance_id
        .expect("auto_start must produce instance_id");

    // Open tab to fixture page
    let opened: Value = ext
        .handle_command(
            "chrome.tab-open",
            json!({
                "agent_id": "agent-real-cdp",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "url": format!("{base_url}/"),
                "activate": true
            }),
        )
        .await
        .unwrap();
    assert_eq!(opened["outcome"], "ok", "tab-open failed: {opened}");
    let tab_id = opened["tab"]["handle"]["tab_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Give page a moment to finish initial load
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;

    // Acquire lease
    let lease: Value = ext
        .handle_command(
            "chrome.lease-acquire",
            json!({
                "agent_id": "agent-real-cdp",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "holder_kind": "agent",
                "holder_id": "real-cdp-test",
                "takeover": false
            }),
        )
        .await
        .unwrap();
    assert_eq!(lease["outcome"], "ok", "lease-acquire failed: {lease}");
    let lease_id = lease["lease"]["lease_id"].as_str().unwrap().to_owned();
    let lease_gen = lease["lease"]["lease_generation"].as_u64().unwrap();

    let limited = ext.handle_command("chrome.snapshot", json!({
        "agent_id": "agent-real-cdp", "chrome_id": chrome_id, "expected_instance_id": instance_id,
        "tab_id": tab_id, "max_elements": 2, "max_text_bytes": 64
    })).await.unwrap();
    let limited = &limited["snapshot"];
    assert_eq!(limited["effective_max_elements"], 2);
    assert_eq!(limited["effective_max_text_bytes"], 64);
    assert_eq!(limited["truncated"], true);
    assert!(limited["truncation_reason"].is_string());
    assert!(limited["readable_text"].as_str().unwrap().len() <= 64);

    // Snapshot & verify password redaction on real Chrome AX tree
    let snap: Value = ext
        .handle_command(
            "chrome.snapshot",
            json!({
                "agent_id": "agent-real-cdp",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id
            }),
        )
        .await
        .unwrap();
    assert_eq!(snap["outcome"], "ok", "snapshot failed: {snap}");
    let reading = snap["snapshot"]["readable_text"].as_str().unwrap();
    assert!(reading.starts_with("Fixture conversation"));
    assert!(
        reading.find("Preserve Unicode 世界").unwrap()
            < reading.find("Read visible rows 🧭").unwrap()
    );
    assert_eq!(reading.matches("Preserve Unicode 世界").count(), 1);
    assert!(!reading.contains("hidden-fixture-marker"));
    assert!(!reading.contains("unavailable-fixture-marker"));
    let snap_str = serde_json::to_string(&snap).unwrap();
    assert!(
        !snap_str.contains("TopSecretPass99!"),
        "real Chrome password leaked into snapshot!"
    );
    let doc_epoch = snap["snapshot"]["document_epoch"].as_u64().unwrap();

    // Screenshot on real Chrome & verify PNG
    let shot: Value = ext
        .handle_command(
            "chrome.screenshot",
            json!({
                "agent_id": "agent-real-cdp",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "full_page": false
            }),
        )
        .await
        .unwrap();
    assert_eq!(shot["outcome"], "ok", "screenshot failed: {shot}");
    assert_eq!(shot["screenshot"]["mime_type"], "image/png");
    assert!(shot["screenshot"]["width_px"].as_u64().unwrap() > 0);
    assert!(shot["screenshot"]["height_px"].as_u64().unwrap() > 0);

    // Click, type, press, and scroll on real Chrome with readback
    let name_ref = snap["snapshot"]["elements"]
        .as_array()
        .and_then(|els| {
            els.iter()
                .find(|e| e["role"] == "textbox" && e["redacted"] == false)
                .and_then(|e| e["ref_id"].as_str())
        })
        .map(str::to_owned);
    let snap_id = snap["snapshot"]["snapshot_id"].as_str().map(str::to_owned);
    let typed: Value = ext
        .handle_command(
            "chrome.type",
            json!({
                "agent_id": "agent-real-cdp",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "target": name_ref.as_ref().map(|r| json!({
                    "snapshot_id": snap_id,
                    "element_ref": r
                })),
                "text": "Nession",
                "submit": false
            }),
        )
        .await
        .unwrap();
    assert_eq!(typed["outcome"], "ok", "type failed: {typed}");

    let btn_ref = snap["snapshot"]["elements"]
        .as_array()
        .and_then(|els| {
            els.iter()
                .find(|e| e["role"] == "button")
                .and_then(|e| e["ref_id"].as_str())
        })
        .map(str::to_owned);
    if let Some(ref_id) = btn_ref {
        let clicked: Value = ext
            .handle_command(
                "chrome.click",
                json!({
                    "agent_id": "agent-real-cdp",
                    "chrome_id": chrome_id,
                    "expected_instance_id": instance_id,
                    "tab_id": tab_id,
                    "expected_document_epoch": doc_epoch,
                    "lease_id": lease_id,
                    "lease_generation": lease_gen,
                    "target": {
                        "snapshot_id": snap_id,
                        "element_ref": ref_id
                    }
                }),
            )
            .await
            .unwrap();
        assert_eq!(clicked["outcome"], "ok", "click failed: {clicked}");
    }

    let scrolled: Value = ext
        .handle_command(
            "chrome.scroll",
            json!({
                "agent_id": "agent-real-cdp",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "delta_x": 0.0,
                "delta_y": 120.0
            }),
        )
        .await
        .unwrap();
    assert_eq!(scrolled["outcome"], "ok", "scroll failed: {scrolled}");

    // SC-02: select-option by value, label, index + snapshot readback + fail-closed guards
    let mode_el = snap["snapshot"]["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "Mode" && e["role"] == "combobox")
        .expect("Mode select element must exist in snapshot");
    assert_eq!(mode_el["tag"], "select");
    assert_eq!(mode_el["value"], "daily");
    assert_eq!(mode_el["selected_label"], "Daily");
    let mode_ref = mode_el["ref_id"].as_str().unwrap().to_owned();

    let sel_val: Value = ext
        .handle_command(
            "chrome.select-option",
            json!({
                "agent_id": "agent-real-cdp",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "target": { "snapshot_id": snap_id, "element_ref": mode_ref },
                "value": "pinned"
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        sel_val["outcome"], "ok",
        "select-option by value failed: {sel_val}"
    );
    assert_eq!(sel_val["selected"]["value"], "pinned");
    assert_eq!(sel_val["selected"]["label"], "Pinned revision");
    assert_eq!(sel_val["selected"]["index"], 1);

    let snap_after_sel: Value = ext
        .handle_command(
            "chrome.snapshot",
            json!({
                "agent_id": "agent-real-cdp",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id
            }),
        )
        .await
        .unwrap();
    let mode_after = snap_after_sel["snapshot"]["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "Mode" && e["role"] == "combobox")
        .unwrap();
    assert_eq!(mode_after["value"], "pinned");
    assert_eq!(mode_after["selected_label"], "Pinned revision");
    assert!(
        snap_after_sel["snapshot"]["readable_text"]
            .as_str()
            .unwrap()
            .contains("1:1"),
        "expected input and change events to fire: {}",
        snap_after_sel["snapshot"]["readable_text"]
    );

    let snap_id_2 = snap_after_sel["snapshot"]["snapshot_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mode_ref_2 = mode_after["ref_id"].as_str().unwrap().to_owned();
    let sel_lbl: Value = ext
        .handle_command(
            "chrome.select-option",
            json!({
                "agent_id": "agent-real-cdp",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "target": { "snapshot_id": snap_id_2, "element_ref": mode_ref_2 },
                "label": "Daily"
            }),
        )
        .await
        .unwrap();
    assert_eq!(sel_lbl["outcome"], "ok");
    assert_eq!(sel_lbl["selected"]["index"], 0);

    let sel_disabled_opt: Value = ext
        .handle_command(
            "chrome.select-option",
            json!({
                "agent_id": "agent-real-cdp",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "target": { "snapshot_id": snap_id_2, "element_ref": mode_ref_2 },
                "value": "off"
            }),
        )
        .await
        .unwrap();
    assert_eq!(sel_disabled_opt["outcome"], "conflict");
    assert_eq!(sel_disabled_opt["error"], "chrome_select_option_disabled");

    let locked_ref = snap_after_sel["snapshot"]["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "Locked")
        .and_then(|e| e["ref_id"].as_str())
        .expect("Locked disabled select must exist")
        .to_owned();
    let sel_disabled_el: Value = ext
        .handle_command(
            "chrome.select-option",
            json!({
                "agent_id": "agent-real-cdp",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "target": { "snapshot_id": snap_id_2, "element_ref": locked_ref },
                "value": "a"
            }),
        )
        .await
        .unwrap();
    assert_eq!(sel_disabled_el["outcome"], "conflict");
    assert_eq!(sel_disabled_el["error"], "chrome_element_disabled");

    let btn_ref_2 = snap_after_sel["snapshot"]["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["role"] == "button")
        .and_then(|e| e["ref_id"].as_str())
        .unwrap()
        .to_owned();
    let sel_non_select: Value = ext
        .handle_command(
            "chrome.select-option",
            json!({
                "agent_id": "agent-real-cdp",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "target": { "snapshot_id": snap_id_2, "element_ref": btn_ref_2 },
                "value": "x"
            }),
        )
        .await
        .unwrap();
    assert_eq!(sel_non_select["outcome"], "invalid_request");
    assert_eq!(sel_non_select["error"], "chrome_element_not_select");

    // SC-03: clearable chrome.type replaces numeric spinbutton (900 -> 1800) and textarea cleanly
    let timeout_ref = snap_after_sel["snapshot"]["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "Timeout")
        .and_then(|e| e["ref_id"].as_str())
        .expect("Timeout spinbutton must exist")
        .to_owned();
    let replaced_num: Value = ext
        .handle_command(
            "chrome.type",
            json!({
                "agent_id": "agent-real-cdp",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "target": { "snapshot_id": snap_id_2, "element_ref": timeout_ref },
                "text": "1800",
                "clear": true,
                "submit": false
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        replaced_num["outcome"], "ok",
        "clearable numeric type failed: {replaced_num}"
    );

    let notes_ref = snap_after_sel["snapshot"]["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "Notes")
        .and_then(|e| e["ref_id"].as_str())
        .expect("Notes textarea must exist")
        .to_owned();
    let replaced_ta: Value = ext
        .handle_command(
            "chrome.type",
            json!({
                "agent_id": "agent-real-cdp",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "target": { "snapshot_id": snap_id_2, "element_ref": notes_ref },
                "text": "fresh notes",
                "clear": true,
                "submit": false
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        replaced_ta["outcome"], "ok",
        "clearable textarea type failed: {replaced_ta}"
    );

    // SC-04: cross-platform selectAll + Backspace + printable key press
    for (key, mods) in [
        ("a", json!(["Meta"])),
        ("Backspace", json!([])),
        ("a", json!(["Control"])),
        ("Backspace", json!([])),
        ("H", json!([])),
        ("Home", json!([])),
        ("End", json!([])),
        ("Delete", json!([])),
    ] {
        let pressed: Value = ext
            .handle_command(
                "chrome.press",
                json!({
                    "agent_id": "agent-real-cdp",
                    "chrome_id": chrome_id,
                    "expected_instance_id": instance_id,
                    "tab_id": tab_id,
                    "expected_document_epoch": doc_epoch,
                    "lease_id": lease_id,
                    "lease_generation": lease_gen,
                    "key": key,
                    "modifiers": mods
                }),
            )
            .await
            .unwrap();
        assert_eq!(pressed["outcome"], "ok", "press {key} failed: {pressed}");
    }

    // Navigate to /page2 then back
    let nav: Value = ext
        .handle_command(
            "chrome.navigate",
            json!({
                "agent_id": "agent-real-cdp",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "url": format!("{base_url}/page2")
            }),
        )
        .await
        .unwrap();
    assert_eq!(nav["outcome"], "ok", "navigate failed: {nav}");

    // Subscribe to real CDP screencast view stream
    let sub: Value = ext
        .handle_command(
            "chrome.view-subscribe",
            json!({
                "agent_id": "agent-real-cdp",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "max_width": 640,
                "max_height": 360,
                "quality": 70
            }),
        )
        .await
        .unwrap();
    assert_eq!(sub["outcome"], "ok", "view-subscribe failed: {sub}");
    assert_eq!(sub["mode"], "screencast");
    let sub_id = sub["subscription_id"].as_str().unwrap().to_owned();

    // Unsubscribe cleanly
    let unsub: Value = ext
        .handle_command(
            "chrome.view-unsubscribe",
            json!({
                "agent_id": "agent-real-cdp",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "subscription_id": sub_id
            }),
        )
        .await
        .unwrap();
    assert_eq!(unsub["outcome"], "ok");

    // Close tab + stop + delete
    let closed: Value = ext
        .handle_command(
            "chrome.tab-close",
            json!({
                "agent_id": "agent-real-cdp",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "lease_id": lease_id,
                "lease_generation": lease_gen
            }),
        )
        .await
        .unwrap();
    assert_eq!(closed["outcome"], "ok", "tab-close failed: {closed}");

    manager.stop(&chrome_id, Some(&instance_id)).await.unwrap();
    manager.delete(&chrome_id, None, true).await.unwrap();
    server.abort();
}

type RecordedClick = (Option<i64>, Option<f64>, Option<f64>);
type RecordedType = (Option<i64>, Option<f64>, Option<f64>, String);

struct RecordingExtensionBridge {
    origin: String,
    url: String,
    clicks: tokio::sync::Mutex<Vec<RecordedClick>>,
    types: tokio::sync::Mutex<Vec<RecordedType>>,
    stale_backend_id: i64,
    invisible_backend_id: i64,
}

#[async_trait]
impl ExternalCommandBridge for RecordingExtensionBridge {
    async fn execute(&self, command: ExternalTabCommand) -> Result<ExternalTabReply, Fault> {
        match command {
            ExternalTabCommand::Snapshot { .. } => {
                Ok(ExternalTabReply::Snapshot(AdapterSnapshot {
                    url: self.url.clone(),
                    origin: self.origin.clone(),
                    title: "Paired Bounds Fixture".into(),
                    viewport: Some(ChromeViewportMetrics {
                        width: 1024.0,
                        height: 768.0,
                        scroll_x: 0.0,
                        scroll_y: 240.0,
                        device_scale_factor: 1.0,
                    }),
                    elements: vec![
                        ChromeSnapshotElement {
                            ref_id: "e1".into(),
                            role: "button".into(),
                            name: "Submit".into(),
                            tag: None,
                            value: None,
                            selected_label: None,
                            interactive: true,
                            disabled: false,
                            redacted: false,
                            frame_id: Some("frame-main".into()),
                            bounds: Some(ChromeElementBounds {
                                x: 40.0,
                                y: 80.0,
                                width: 120.0,
                                height: 40.0,
                            }),
                        },
                        ChromeSnapshotElement {
                            ref_id: "e2".into(),
                            role: "button".into(),
                            name: "Iframe Action".into(),
                            tag: None,
                            value: None,
                            selected_label: None,
                            interactive: true,
                            disabled: false,
                            redacted: false,
                            frame_id: Some("frame-sub-1".into()),
                            bounds: Some(ChromeElementBounds {
                                x: 130.0,
                                y: 240.0,
                                width: 100.0,
                                height: 30.0,
                            }),
                        },
                        ChromeSnapshotElement {
                            ref_id: "e3".into(),
                            role: "button".into(),
                            name: "No Geometry".into(),
                            tag: None,
                            value: None,
                            selected_label: None,
                            interactive: true,
                            disabled: false,
                            redacted: false,
                            frame_id: Some("frame-main".into()),
                            bounds: None,
                        },
                        ChromeSnapshotElement {
                            ref_id: "e4".into(),
                            role: "button".into(),
                            name: "Vanished".into(),
                            tag: None,
                            value: None,
                            selected_label: None,
                            interactive: true,
                            disabled: false,
                            redacted: false,
                            frame_id: Some("frame-main".into()),
                            bounds: Some(ChromeElementBounds {
                                x: 20.0,
                                y: 20.0,
                                width: 80.0,
                                height: 30.0,
                            }),
                        },
                        ChromeSnapshotElement {
                            ref_id: "e5".into(),
                            role: "button".into(),
                            name: "Offscreen".into(),
                            tag: None,
                            value: None,
                            selected_label: None,
                            interactive: true,
                            disabled: false,
                            redacted: false,
                            frame_id: Some("frame-main".into()),
                            bounds: Some(ChromeElementBounds {
                                x: 20.0,
                                y: 60.0,
                                width: 80.0,
                                height: 30.0,
                            }),
                        },
                        ChromeSnapshotElement {
                            ref_id: "e6".into(),
                            role: "button".into(),
                            name: "Disabled".into(),
                            tag: None,
                            value: None,
                            selected_label: None,
                            interactive: true,
                            disabled: true,
                            redacted: false,
                            frame_id: Some("frame-main".into()),
                            bounds: Some(ChromeElementBounds {
                                x: 20.0,
                                y: 100.0,
                                width: 80.0,
                                height: 30.0,
                            }),
                        },
                        ChromeSnapshotElement {
                            ref_id: "e7".into(),
                            role: "textbox".into(),
                            name: "[REDACTED]".into(),
                            tag: None,
                            value: None,
                            selected_label: None,
                            interactive: true,
                            disabled: false,
                            redacted: true,
                            frame_id: Some("frame-main".into()),
                            bounds: Some(ChromeElementBounds {
                                x: 20.0,
                                y: 150.0,
                                width: 160.0,
                                height: 30.0,
                            }),
                        },
                        ChromeSnapshotElement {
                            ref_id: "e8".into(),
                            role: "textbox".into(),
                            name: "Username".into(),
                            tag: None,
                            value: None,
                            selected_label: None,
                            interactive: true,
                            disabled: false,
                            redacted: false,
                            frame_id: Some("frame-main".into()),
                            bounds: Some(ChromeElementBounds {
                                x: 20.0,
                                y: 200.0,
                                width: 160.0,
                                height: 30.0,
                            }),
                        },
                    ],
                    readable_text: "Paired Bounds Fixture".into(),
                    truncated: false,
                    truncation_reason: None,
                    backend_node_ids: HashMap::from([
                        ("e1".into(), 101),
                        ("e2".into(), 202),
                        // e3 intentionally omits backend_node_id AND bounds
                        ("e4".into(), self.stale_backend_id),
                        ("e5".into(), self.invisible_backend_id),
                        ("e6".into(), 606),
                        ("e7".into(), 707),
                        ("e8".into(), 808),
                    ]),
                }))
            }
            ExternalTabCommand::Click {
                backend_node_id,
                x,
                y,
                ..
            } => {
                if backend_node_id == Some(self.stale_backend_id) {
                    return Ok(ExternalTabReply::Denied {
                        code: ChromeOutcomeCode::Stale,
                        message: "chrome_element_ref_stale".into(),
                    });
                }
                if backend_node_id == Some(self.invisible_backend_id) {
                    return Ok(ExternalTabReply::Denied {
                        code: ChromeOutcomeCode::Stale,
                        message: "chrome_element_not_visible".into(),
                    });
                }
                self.clicks.lock().await.push((backend_node_id, x, y));
                Ok(ExternalTabReply::Action(AdapterActionOutcome {
                    url: self.url.clone(),
                    origin: self.origin.clone(),
                    navigated: false,
                }))
            }
            ExternalTabCommand::Type {
                backend_node_id,
                x,
                y,
                text,
                ..
            } => {
                self.types.lock().await.push((backend_node_id, x, y, text));
                Ok(ExternalTabReply::Action(AdapterActionOutcome {
                    url: self.url.clone(),
                    origin: self.origin.clone(),
                    navigated: false,
                }))
            }
            ExternalTabCommand::Navigate { url, .. } => {
                Ok(ExternalTabReply::Action(AdapterActionOutcome {
                    url,
                    origin: self.origin.clone(),
                    navigated: true,
                }))
            }
            _ => Ok(ExternalTabReply::Action(AdapterActionOutcome {
                url: self.url.clone(),
                origin: self.origin.clone(),
                navigated: false,
            })),
        }
    }
}

#[tokio::test]
async fn paired_extension_element_ref_bounds_and_negative_cases_5522() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::set_permissions(&root, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let manager = ChromeManager::open(
        "agent-5522".into(),
        ExtensionContext::new("chrome", root),
        None,
    )
    .await
    .unwrap();
    let bridge = Arc::new(RecordingExtensionBridge {
        origin: "https://fixture.example".into(),
        url: "https://fixture.example/form".into(),
        clicks: tokio::sync::Mutex::new(Vec::new()),
        types: tokio::sync::Mutex::new(Vec::new()),
        stale_backend_id: 404,
        invisible_backend_id: 405,
    });
    let attachment = manager
        .attach_external_with_bridge(
            "agent-5522",
            Uuid::new_v4(),
            "Paired Browser 5522",
            Arc::clone(&bridge) as Arc<dyn ExternalCommandBridge>,
        )
        .await
        .unwrap();
    manager
        .replace_inventory(
            &attachment,
            vec![AuthorizedTab {
                local_id: Uuid::new_v4(),
                origin: "https://fixture.example".into(),
                access: ChromeTabAccess::Interactive,
                ownership: nession_chrome::model::ChromeTabOwnership::Manual,
            }],
        )
        .await
        .unwrap();
    let instance = manager.list().await.into_iter().next().unwrap();
    let chrome_id = instance.chrome_id;
    let instance_id = instance.instance_id.unwrap();
    let tab_id = instance.shared_tabs[0].handle.tab_id.clone();
    let ext = ChromeExtension(Arc::clone(&manager));

    // Acquire exclusive lease
    let lease: Value = ext
        .handle_command(
            "chrome.lease-acquire",
            json!({
                "agent_id": "agent-5522",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "holder_kind": "agent",
                "holder_id": "agent-5522-client"
            }),
        )
        .await
        .unwrap();
    assert_eq!(lease["outcome"], "ok");
    let lease_id = lease["lease"]["lease_id"].as_str().unwrap().to_owned();
    let lease_gen = lease["lease"]["lease_generation"].as_u64().unwrap();

    // Snapshot returns viewport scroll + element bounds + redacted password
    let snap: Value = ext
        .handle_command(
            "chrome.snapshot",
            json!({
                "agent_id": "agent-5522",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id
            }),
        )
        .await
        .unwrap();
    assert_eq!(snap["outcome"], "ok");
    assert_eq!(snap["snapshot"]["viewport"]["scroll_y"], 240.0);
    let snap_id = snap["snapshot"]["snapshot_id"].as_str().unwrap().to_owned();
    let doc_epoch = snap["snapshot"]["document_epoch"].as_u64().unwrap();
    let elements = snap["snapshot"]["elements"].as_array().unwrap();
    let e1 = elements.iter().find(|e| e["ref_id"] == "e1").unwrap();
    assert_eq!(e1["bounds"]["x"], 40.0);
    assert_eq!(e1["bounds"]["y"], 80.0);
    assert_eq!(e1["bounds"]["width"], 120.0);
    assert_eq!(e1["bounds"]["height"], 40.0);
    let pwd = elements.iter().find(|e| e["ref_id"] == "e7").unwrap();
    assert_eq!(pwd["redacted"], true);
    assert_eq!(pwd["name"], "[REDACTED]");

    // 1. element_ref click succeeds and forwards backend_node_id + bounds center (100, 100)
    let click_ok: Value = ext
        .handle_command(
            "chrome.click",
            json!({
                "agent_id": "agent-5522",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "target": {
                    "snapshot_id": snap_id,
                    "element_ref": "e1"
                }
            }),
        )
        .await
        .unwrap();
    assert_eq!(click_ok["outcome"], "ok", "click_ok: {click_ok}");
    assert_eq!(
        *bridge.clicks.lock().await,
        vec![(Some(101), Some(100.0), Some(100.0))]
    );

    // 2. Same-origin iframe element_ref click succeeds with matching frame_id
    let click_iframe: Value = ext
        .handle_command(
            "chrome.click",
            json!({
                "agent_id": "agent-5522",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "target": {
                    "snapshot_id": snap_id,
                    "element_ref": "e2",
                    "frame_id": "frame-sub-1"
                }
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        click_iframe["outcome"], "ok",
        "click_iframe: {click_iframe}"
    );

    // 3. Mismatched frame_id fails closed as stale
    let frame_mismatch: Value = ext
        .handle_command(
            "chrome.click",
            json!({
                "agent_id": "agent-5522",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "target": {
                    "snapshot_id": snap_id,
                    "element_ref": "e2",
                    "frame_id": "frame-other"
                }
            }),
        )
        .await
        .unwrap();
    assert_eq!(frame_mismatch["outcome"], "stale");
    assert_eq!(frame_mismatch["error"], "chrome_frame_ref_mismatch");

    // 4. element_ref type forwards backend_node_id + bounds center
    let typed: Value = ext
        .handle_command(
            "chrome.type",
            json!({
                "agent_id": "agent-5522",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "target": {
                    "snapshot_id": snap_id,
                    "element_ref": "e8"
                },
                "text": "alice",
                "submit": false
            }),
        )
        .await
        .unwrap();
    assert_eq!(typed["outcome"], "ok", "typed: {typed}");
    assert_eq!(
        *bridge.types.lock().await,
        vec![(Some(808), Some(100.0), Some(215.0), "alice".to_owned())]
    );

    // 5. Element missing both bounds and backend_node_id -> chrome_element_bounds_missing
    let no_geom: Value = ext
        .handle_command(
            "chrome.click",
            json!({
                "agent_id": "agent-5522",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "target": {
                    "snapshot_id": snap_id,
                    "element_ref": "e3"
                }
            }),
        )
        .await
        .unwrap();
    assert_eq!(no_geom["outcome"], "stale");
    assert_eq!(no_geom["error"], "chrome_element_bounds_missing");

    // 6. Vanished DOM element -> chrome_element_ref_stale
    let vanished: Value = ext
        .handle_command(
            "chrome.click",
            json!({
                "agent_id": "agent-5522",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "target": {
                    "snapshot_id": snap_id,
                    "element_ref": "e4"
                }
            }),
        )
        .await
        .unwrap();
    assert_eq!(vanished["outcome"], "stale");
    assert_eq!(vanished["error"], "chrome_element_ref_stale");

    // 7. Invisible/offscreen DOM element -> chrome_element_not_visible
    let invisible: Value = ext
        .handle_command(
            "chrome.click",
            json!({
                "agent_id": "agent-5522",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "target": {
                    "snapshot_id": snap_id,
                    "element_ref": "e5"
                }
            }),
        )
        .await
        .unwrap();
    assert_eq!(invisible["outcome"], "stale");
    assert_eq!(invisible["error"], "chrome_element_not_visible");

    // 8. Disabled element -> conflict
    let disabled: Value = ext
        .handle_command(
            "chrome.click",
            json!({
                "agent_id": "agent-5522",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "target": {
                    "snapshot_id": snap_id,
                    "element_ref": "e6"
                }
            }),
        )
        .await
        .unwrap();
    assert_eq!(disabled["outcome"], "conflict");
    assert_eq!(disabled["error"], "chrome_element_disabled");

    // 9. Stale lease generation & stale instance_id fencing
    let fenced_lease: Value = ext
        .handle_command(
            "chrome.click",
            json!({
                "agent_id": "agent-5522",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen + 99,
                "target": {
                    "snapshot_id": snap_id,
                    "element_ref": "e1"
                }
            }),
        )
        .await
        .unwrap();
    assert_eq!(fenced_lease["outcome"], "stale");

    let fenced_instance: Value = ext
        .handle_command(
            "chrome.click",
            json!({
                "agent_id": "agent-5522",
                "chrome_id": chrome_id,
                "expected_instance_id": Uuid::new_v4().to_string(),
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "target": {
                    "snapshot_id": snap_id,
                    "element_ref": "e1"
                }
            }),
        )
        .await
        .unwrap();
    assert_eq!(fenced_instance["outcome"], "stale");

    // 10. Navigation bumps document_epoch and invalidates previous snapshot_id
    let nav: Value = ext
        .handle_command(
            "chrome.navigate",
            json!({
                "agent_id": "agent-5522",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "url": "https://fixture.example/next"
            }),
        )
        .await
        .unwrap();
    assert_eq!(nav["outcome"], "ok");
    let new_epoch = nav["receipt"]["document_epoch"].as_u64().unwrap();
    assert!(new_epoch > doc_epoch);

    let stale_doc: Value = ext
        .handle_command(
            "chrome.click",
            json!({
                "agent_id": "agent-5522",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": new_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "target": {
                    "snapshot_id": snap_id,
                    "element_ref": "e1"
                }
            }),
        )
        .await
        .unwrap();
    assert_eq!(stale_doc["outcome"], "stale");
    assert_eq!(stale_doc["error"], "chrome_snapshot_ref_stale");
}

#[tokio::test]
async fn chrome_remote_access_toggle_and_domain_allowlist_5767() {
    use nession_chrome::auth::{ExternalRemoteControlCapabilities, OWNED_TAB_LIMIT};
    use nession_chrome::model::{ChromeLeaseHolderKind, ChromeTabOwnership};
    use nession_common::extension::AgentExtension;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::set_permissions(&root, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let manager = ChromeManager::open(
        "agent-5767".into(),
        ExtensionContext::new("chrome", root),
        None,
    )
    .await
    .unwrap();
    let profile_id = Uuid::new_v4();
    let fake_bridge = Arc::new(FakeExtensionBridge::new(
        "https://github.com",
        "https://github.com/home",
    ));
    let bridge: Arc<dyn ExternalCommandBridge> = fake_bridge.clone();
    let attachment = manager
        .attach_external_with_bridge(
            "agent-5767",
            profile_id,
            "Daily Chrome",
            Arc::clone(&bridge),
        )
        .await
        .unwrap();
    let chrome_id = attachment.chrome_id.to_string();
    let instance_id = attachment.instance_id.to_string();
    let ext = ChromeExtension(Arc::clone(&manager));

    // 1. Default attached unconfigured client fails closed as unsupported.
    let unsup = ext
        .handle_command(
            "chrome.tab-open",
            json!({
                "agent_id": "agent-5767",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "url": "https://github.com/home",
                "activate": false
            }),
        )
        .await
        .unwrap();
    assert_eq!(unsup["outcome"], "unsupported");

    // 2. Missing Chrome permissions fails closed as local_setup_required.
    manager
        .update_external_capabilities(
            &attachment,
            ExternalRemoteControlCapabilities {
                supported: true,
                opt_in_enabled: true,
                chrome_permissions_ready: false,
                default_profile: true,
                domain_allowlist_enabled: false,
                allowed_domains: Vec::new(),
                bridge_protocol_version: Some(nession_chrome::auth::BRIDGE_PROTOCOL_VERSION),
                compatible_nession: Some(env!("CARGO_PKG_VERSION").into()),
                extension_version: Some(env!("CARGO_PKG_VERSION").into()),
                agent_version: Some(env!("CARGO_PKG_VERSION").into()),
            },
        )
        .await
        .unwrap();
    let setup = ext
        .handle_command(
            "chrome.tab-open",
            json!({
                "agent_id": "agent-5767",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "url": "https://github.com/home",
                "activate": false
            }),
        )
        .await
        .unwrap();
    assert_eq!(setup["outcome"], "permission_denied");
    assert_eq!(setup["error"], "local_setup_required");

    // 3. opt_in_enabled=true, allowlist OFF: direct tab-open works without approval round-trip,
    // stays inactive, allows cross-origin navigate, and forbids bad schemes/userinfo.
    manager
        .update_external_capabilities(
            &attachment,
            ExternalRemoteControlCapabilities {
                supported: true,
                opt_in_enabled: true,
                chrome_permissions_ready: true,
                default_profile: true,
                domain_allowlist_enabled: false,
                allowed_domains: Vec::new(),
                bridge_protocol_version: Some(nession_chrome::auth::BRIDGE_PROTOCOL_VERSION),
                compatible_nession: Some(env!("CARGO_PKG_VERSION").into()),
                extension_version: Some(env!("CARGO_PKG_VERSION").into()),
                agent_version: Some(env!("CARGO_PKG_VERSION").into()),
            },
        )
        .await
        .unwrap();
    let tab = manager
        .tab_open(&chrome_id, &instance_id, "https://any.example/start", true)
        .await
        .unwrap();
    assert!(!tab.active, "owned tab must always open inactive");
    assert_eq!(tab.tab_ownership, ChromeTabOwnership::Owned);
    assert_eq!(tab.origin, "https://any.example");

    for bad_url in [
        "chrome://settings",
        "file:///etc/passwd",
        "javascript:alert(1)",
        "data:text/html,hi",
        "about:blank",
        "https://user:pass@example.com/secret",
    ] {
        let err = manager
            .tab_open(&chrome_id, &instance_id, bad_url, false)
            .await
            .unwrap_err();
        assert_eq!(
            err.code,
            ChromeOutcomeCode::PermissionDenied,
            "url={bad_url}"
        );
    }

    let lease = manager
        .lease_acquire(
            &chrome_id,
            &instance_id,
            &tab.handle.tab_id,
            "agent-5767",
            ChromeLeaseHolderKind::Agent,
            Some(60_000),
            false,
        )
        .await
        .unwrap();
    let nav = manager
        .navigate(
            &chrome_id,
            &instance_id,
            &tab.handle.tab_id,
            tab.document_epoch,
            &lease.lease_id,
            lease.lease_generation,
            "https://other.example/page",
            None,
        )
        .await
        .unwrap();
    assert_eq!(nav.origin, "https://other.example");

    // 4. Enable allowlist: previously opened disallowed tab is immediately detached.
    manager
        .patch_external_capabilities(
            &attachment,
            None,
            None,
            None,
            Some(true),
            Some(vec!["GitHub.com".into(), "127.0.0.1".into()]),
            None,
            None,
            None,
        )
        .await
        .unwrap();
    let (_, tabs_after_tighten) = manager.tabs(&chrome_id, &instance_id).await.unwrap();
    assert!(
        tabs_after_tighten.is_empty(),
        "disallowed owned tab must detach"
    );

    // Allowed domain, subdomain, and exact IP succeed; lookalike/disallowed fail closed.
    let gh_tab = manager
        .tab_open(&chrome_id, &instance_id, "https://api.github.com/v1", false)
        .await
        .unwrap();
    assert_eq!(gh_tab.origin, "https://api.github.com");

    let blocked = manager
        .tab_open(
            &chrome_id,
            &instance_id,
            "https://notgithub.com/phish",
            false,
        )
        .await
        .unwrap_err();
    assert_eq!(blocked.code, ChromeOutcomeCode::PermissionDenied);
    assert_eq!(blocked.message, "chrome_domain_not_allowed");

    let blocked_suffix = manager
        .tab_open(
            &chrome_id,
            &instance_id,
            "https://github.com.evil.com",
            false,
        )
        .await
        .unwrap_err();
    assert_eq!(blocked_suffix.message, "chrome_domain_not_allowed");

    // Post-open redirect to disallowed host closes the tab and fails closed.
    *fake_bridge.open_final_url.lock().unwrap() = Some((
        "https://blocked.example/landed".into(),
        "https://blocked.example".into(),
    ));
    let redir_err = manager
        .tab_open(&chrome_id, &instance_id, "https://github.com/redir", false)
        .await
        .unwrap_err();
    assert_eq!(redir_err.message, "chrome_domain_not_allowed");
    assert_eq!(fake_bridge.closed_owned_tabs.lock().unwrap().len(), 1);
    *fake_bridge.open_final_url.lock().unwrap() = None;

    // Disallowed navigate fails closed with chrome_domain_not_allowed.
    let gh_lease = manager
        .lease_acquire(
            &chrome_id,
            &instance_id,
            &gh_tab.handle.tab_id,
            "agent-5767",
            ChromeLeaseHolderKind::Agent,
            Some(60_000),
            false,
        )
        .await
        .unwrap();
    let nav_blocked = manager
        .navigate(
            &chrome_id,
            &instance_id,
            &gh_tab.handle.tab_id,
            gh_tab.document_epoch,
            &gh_lease.lease_id,
            gh_lease.lease_generation,
            "https://evil.example/",
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(nav_blocked.message, "chrome_domain_not_allowed");

    // Disallowed redirect during navigate revokes and removes the owned tab.
    *fake_bridge.navigate_final_url.lock().unwrap() = Some((
        "https://evil.example/302".into(),
        "https://evil.example".into(),
    ));
    let nav_redir_err = manager
        .navigate(
            &chrome_id,
            &instance_id,
            &gh_tab.handle.tab_id,
            gh_tab.document_epoch,
            &gh_lease.lease_id,
            gh_lease.lease_generation,
            "https://github.com/redirect",
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(nav_redir_err.message, "chrome_domain_not_allowed");
    *fake_bridge.navigate_final_url.lock().unwrap() = None;
    let (_, after_redir) = manager.tabs(&chrome_id, &instance_id).await.unwrap();
    assert!(after_redir.is_empty());

    // 5. Enforce OWNED_TAB_LIMIT = 8 concurrent owned tabs.
    for i in 0..OWNED_TAB_LIMIT {
        manager
            .tab_open(
                &chrome_id,
                &instance_id,
                &format!("https://github.com/tab-{i}"),
                false,
            )
            .await
            .unwrap();
    }
    let over_limit = manager
        .tab_open(
            &chrome_id,
            &instance_id,
            "https://github.com/tab-overflow",
            false,
        )
        .await
        .unwrap_err();
    assert_eq!(over_limit.code, ChromeOutcomeCode::QuotaExceeded);
    assert_eq!(over_limit.message, "chrome_tab_limit_reached");

    // Verify status projects allowlist and owned tab count.
    let status = ext
        .handle_command(
            "chrome.auth-status",
            json!({
                "agent_id": "agent-5767",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id
            }),
        )
        .await
        .unwrap();
    assert_eq!(status["outcome"], "ok");
    assert_eq!(status["remote_control"]["domain_allowlist_enabled"], true);
    assert_eq!(
        status["remote_control"]["allowed_domains"],
        json!(["github.com", "127.0.0.1"])
    );
    assert_eq!(status["remote_control"]["owned_tab_count"], OWNED_TAB_LIMIT);

    // Turning opt_in_enabled OFF immediately detaches all owned tabs.
    manager
        .patch_external_capabilities(
            &attachment,
            Some(false),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
    let (_, after_off) = manager.tabs(&chrome_id, &instance_id).await.unwrap();
    assert!(after_off.is_empty());

    // Verify MCP catalog exposes chrome_auth_status and ZERO request/decide/approve/revoke tools.
    let tool_names: Vec<String> = nession_chrome::tools::published_descriptors()
        .into_iter()
        .map(|d| d.name)
        .collect();
    assert!(tool_names.contains(&"nession_chrome_auth_status".to_string()));
    assert!(!tool_names.iter().any(|n| {
        n.contains("auth_request")
            || n.contains("decide")
            || n.contains("approve")
            || n.contains("revoke")
    }));
}

#[tokio::test]
async fn chrome_mcp_tools_reject_unknown_fields_and_emit_bounded_reason_codes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::set_permissions(&root, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let manager = Arc::new(
        ChromeManager::open(
            "agent-5819".into(),
            ExtensionContext::new("chrome", root),
            None,
        )
        .await
        .unwrap(),
    );
    let provider = ChromeTools(Arc::clone(&manager));
    let status_tool = provider
        .tools()
        .unwrap()
        .into_iter()
        .find(|t| t.name() == "nession_chrome_status")
        .expect("nession_chrome_status tool");
    let ctx = ToolContext::new(
        Arc::new(UnavailableClusterBackend::new("test")),
        Arc::new(UnavailableNodeBackend::new("test")),
    );

    // 1. Unknown fields are rejected (matching `additionalProperties: false`).
    let mut extra = serde_json::Map::new();
    extra.insert("agent_id".into(), json!("agent-5819"));
    extra.insert("chrome_id".into(), json!("chrome-missing"));
    extra.insert("unexpected_extra_field".into(), json!(true));
    let err = status_tool.call_reply(&ctx, extra).await.unwrap_err();
    assert_eq!(err.kind, nession_mcp::ToolErrorKind::InvalidArgument);
    assert!(err.message.contains("unknown field"));

    // 2. `chrome_tool!` returns `is_error: true` with bounded snake_case outcome/error.
    let mut missing = serde_json::Map::new();
    missing.insert("agent_id".into(), json!("agent-5819"));
    missing.insert("chrome_id".into(), json!("chrome-missing"));
    let reply = status_tool.call_reply(&ctx, missing).await.unwrap();
    assert!(reply.is_error);
    assert_eq!(reply.structured["outcome"], "invalid_request");
    let code = reply.structured["error"].as_str().expect("error code");
    assert_eq!(code, "invalid_chrome_id");
    assert!(code
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'));

    // 3. `map_fault` paths (e.g. `nession_chrome_screenshot`) emit bounded snake_case `reason` codes.
    let shot_tool = provider
        .tools()
        .unwrap()
        .into_iter()
        .find(|t| t.name() == "nession_chrome_screenshot")
        .expect("nession_chrome_screenshot tool");
    let mut shot_missing = serde_json::Map::new();
    shot_missing.insert("agent_id".into(), json!("agent-5819"));
    shot_missing.insert("chrome_id".into(), json!(Uuid::new_v4().to_string()));
    shot_missing.insert("expected_instance_id".into(), json!("inst-missing"));
    shot_missing.insert("tab_id".into(), json!("tab-missing"));
    shot_missing.insert("full_page".into(), json!(false));
    let err = shot_tool.call_reply(&ctx, shot_missing).await.unwrap_err();
    assert_eq!(err.kind, nession_mcp::ToolErrorKind::NotFound);
    let reason = err.effective_reason();
    assert_eq!(reason, "chrome_not_found");
    assert!(reason
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'));
}

#[tokio::test]
async fn chrome_extension_protocol_mismatch_and_deprecated_denial_5818() {
    use nession_chrome::auth::{ExternalRemoteControlCapabilities, BRIDGE_PROTOCOL_VERSION};
    use nession_common::extension::AgentExtension;

    struct DeprecatedDenyBridge;

    #[async_trait]
    impl ExternalCommandBridge for DeprecatedDenyBridge {
        async fn execute(&self, _command: ExternalTabCommand) -> Result<ExternalTabReply, Fault> {
            Ok(ExternalTabReply::Denied {
                code: ChromeOutcomeCode::PermissionDenied,
                message: "chrome_cross_origin_approval_required".into(),
            })
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::set_permissions(&root, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let manager = ChromeManager::open(
        "agent-5818".into(),
        ExtensionContext::new("chrome", root),
        None,
    )
    .await
    .unwrap();
    let attachment = manager
        .attach_external_with_bridge(
            "agent-5818",
            Uuid::new_v4(),
            "Legacy Chrome",
            Arc::new(DeprecatedDenyBridge),
        )
        .await
        .unwrap();
    let chrome_id = attachment.chrome_id.to_string();
    let instance_id = attachment.instance_id.to_string();
    let ext = ChromeExtension(Arc::clone(&manager));

    // Incompatible extension never projects `ready`.
    manager
        .update_external_capabilities(
            &attachment,
            ExternalRemoteControlCapabilities {
                supported: true,
                opt_in_enabled: true,
                chrome_permissions_ready: true,
                default_profile: true,
                domain_allowlist_enabled: false,
                allowed_domains: Vec::new(),
                bridge_protocol_version: None,
                compatible_nession: Some("1.8.0".into()),
                extension_version: Some("1.8.0".into()),
                agent_version: Some(env!("CARGO_PKG_VERSION").into()),
            },
        )
        .await
        .unwrap();
    let status = ext
        .handle_command(
            "chrome.auth-status",
            json!({
                "agent_id": "agent-5818",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id
            }),
        )
        .await
        .unwrap();
    assert_eq!(status["remote_control"]["readiness"], "upgrade_required");
    assert_eq!(status["remote_control"]["compatible_nession"], "1.8.0");
    assert_eq!(
        status["remote_control"]["expected_bridge_protocol_version"],
        BRIDGE_PROTOCOL_VERSION
    );

    let list = ext
        .handle_command("chrome.list", json!({ "agent_id": "agent-5818" }))
        .await
        .unwrap();
    assert_eq!(
        list["instances"][0]["remote_control"]["readiness"],
        "upgrade_required"
    );

    let open_blocked = ext
        .handle_command(
            "chrome.tab-open",
            json!({
                "agent_id": "agent-5818",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "url": "https://github.com/BestNathan/nession",
                "activate": false
            }),
        )
        .await
        .unwrap();
    assert_eq!(open_blocked["outcome"], "unsupported");
    assert_eq!(open_blocked["error"], "chrome_extension_upgrade_required");

    // Even if an extension reports matching metadata yet returns deprecated
    // `chrome_cross_origin_approval_required`, map it to upgrade-required.
    manager
        .update_external_capabilities(
            &attachment,
            ExternalRemoteControlCapabilities {
                supported: true,
                opt_in_enabled: true,
                chrome_permissions_ready: true,
                default_profile: true,
                domain_allowlist_enabled: false,
                allowed_domains: Vec::new(),
                bridge_protocol_version: Some(BRIDGE_PROTOCOL_VERSION),
                compatible_nession: Some(env!("CARGO_PKG_VERSION").into()),
                extension_version: Some(env!("CARGO_PKG_VERSION").into()),
                agent_version: Some(env!("CARGO_PKG_VERSION").into()),
            },
        )
        .await
        .unwrap();
    let deprecated = ext
        .handle_command(
            "chrome.tab-open",
            json!({
                "agent_id": "agent-5818",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "url": "https://github.com/BestNathan/nession",
                "activate": false
            }),
        )
        .await
        .unwrap();
    assert_eq!(deprecated["outcome"], "unsupported");
    assert_eq!(deprecated["error"], "chrome_extension_upgrade_required");
}

#[tokio::test]
async fn sc01_select_option_contract_and_guards() {
    let (_dir, manager, _bridge, _attachment, chrome_id, instance_id, tab_id) =
        setup_external(ChromeTabAccess::Interactive).await.unwrap();
    let ext = ChromeExtension(Arc::clone(&manager));

    let snap: Value = ext
        .handle_command(
            "chrome.snapshot",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id
            }),
        )
        .await
        .unwrap();
    assert_eq!(snap["outcome"], "ok");
    let doc_epoch = snap["snapshot"]["document_epoch"].as_u64().unwrap();
    let snap_id = snap["snapshot"]["snapshot_id"].as_str().unwrap().to_owned();
    let mode_el = snap["snapshot"]["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["ref_id"] == "e3")
        .unwrap();
    assert_eq!(mode_el["value"], "daily");
    assert_eq!(mode_el["selected_label"], "Daily");

    // 1. Missing lease is rejected.
    let no_lease: Value = ext
        .handle_command(
            "chrome.select-option",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": "missing",
                "lease_generation": 1,
                "target": { "snapshot_id": snap_id, "element_ref": "e3" },
                "value": "pinned"
            }),
        )
        .await
        .unwrap();
    assert_eq!(no_lease["outcome"], "conflict");

    // Acquire lease.
    let lease: Value = ext
        .handle_command(
            "chrome.lease-acquire",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "holder_kind": "agent",
                "holder_id": "agent-5883",
                "takeover": false
            }),
        )
        .await
        .unwrap();
    let lease_id = lease["lease"]["lease_id"].as_str().unwrap().to_owned();
    let lease_gen = lease["lease"]["lease_generation"].as_u64().unwrap();

    // 2. Stale document epoch is rejected.
    let stale_epoch: Value = ext
        .handle_command(
            "chrome.select-option",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch + 99,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "target": { "snapshot_id": snap_id, "element_ref": "e3" },
                "value": "pinned"
            }),
        )
        .await
        .unwrap();
    assert_eq!(stale_epoch["outcome"], "stale");

    // 3. Zero matchers and multiple matchers fail closed.
    let zero_match: Value = ext
        .handle_command(
            "chrome.select-option",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "target": { "snapshot_id": snap_id, "element_ref": "e3" }
            }),
        )
        .await
        .unwrap();
    assert_eq!(zero_match["outcome"], "invalid_request");
    assert_eq!(zero_match["error"], "chrome_select_option_matcher_required");

    let two_match: Value = ext
        .handle_command(
            "chrome.select-option",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "target": { "snapshot_id": snap_id, "element_ref": "e3" },
                "value": "pinned",
                "label": "Pinned"
            }),
        )
        .await
        .unwrap();
    assert_eq!(two_match["outcome"], "invalid_request");
    assert_eq!(two_match["error"], "chrome_select_option_matcher_conflict");

    // 4. Coordinate-only target is rejected.
    let coord_only: Value = ext
        .handle_command(
            "chrome.select-option",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "target": {
                    "coordinate": {
                        "x": 10.0,
                        "y": 10.0,
                        "frame_seq": 1,
                        "viewport_width": 1280.0,
                        "viewport_height": 720.0,
                        "device_scale_factor": 1.0
                    }
                },
                "value": "pinned"
            }),
        )
        .await
        .unwrap();
    assert_eq!(coord_only["outcome"], "invalid_request");
    assert_eq!(
        coord_only["error"],
        "chrome_select_option_requires_element_ref"
    );

    // 5. Non-select element fails closed.
    let not_select: Value = ext
        .handle_command(
            "chrome.select-option",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "target": { "snapshot_id": snap_id, "element_ref": "e1" },
                "value": "pinned"
            }),
        )
        .await
        .unwrap();
    assert_eq!(not_select["outcome"], "invalid_request");
    assert_eq!(not_select["error"], "chrome_element_not_select");

    // 6. Successful select + idempotent retry returns saved selected option.
    let req_id = "sel-req-1";
    let ok_1: Value = ext
        .handle_command(
            "chrome.select-option",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "target": { "snapshot_id": snap_id, "element_ref": "e3" },
                "value": "pinned",
                "request_id": req_id
            }),
        )
        .await
        .unwrap();
    assert_eq!(ok_1["outcome"], "ok");
    assert_eq!(ok_1["selected"]["value"], "pinned");
    assert_eq!(ok_1["receipt"]["deduplicated"], false);

    let ok_dup: Value = ext
        .handle_command(
            "chrome.select-option",
            json!({
                "agent_id": "agent-5309",
                "chrome_id": chrome_id,
                "expected_instance_id": instance_id,
                "tab_id": tab_id,
                "expected_document_epoch": doc_epoch,
                "lease_id": lease_id,
                "lease_generation": lease_gen,
                "target": { "snapshot_id": snap_id, "element_ref": "e3" },
                "value": "pinned",
                "request_id": req_id
            }),
        )
        .await
        .unwrap();
    assert_eq!(ok_dup["outcome"], "ok");
    assert_eq!(ok_dup["selected"]["value"], "pinned");
    assert_eq!(ok_dup["receipt"]["deduplicated"], true);

    // 7. No arbitrary JS / Runtime.evaluate tool or parameter is exposed.
    let descs = nession_chrome::tools::published_descriptors();
    assert!(
        !descs
            .iter()
            .any(|d| d.name.contains("eval") || d.name.contains("script")),
        "chrome MCP catalog must never expose arbitrary JS tools"
    );
    let sel_desc = descs
        .iter()
        .find(|d| d.name == "nession_chrome_select_option")
        .expect("nession_chrome_select_option descriptor");
    let props = sel_desc.input_schema["properties"].as_object().unwrap();
    assert!(!props.contains_key("expression"));
    assert!(!props.contains_key("script"));
    assert!(!props.contains_key("function"));
}
