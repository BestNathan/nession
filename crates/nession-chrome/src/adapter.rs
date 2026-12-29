//! Unified adapter boundary for Managed CDP and Paired Extension Chrome tabs (#5309).
//!
//! All raw CDP target IDs, backend DOM node IDs, and Chrome extension tab IDs
//! stay strictly inside this module and `nession-chrome-bridge`. Neither path
//! ever exposes raw CDP pass-through, `Runtime.evaluate`, arbitrary JavaScript,
//! cookie export, or credential reads.

use std::collections::HashMap;

use async_trait::async_trait;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use url::Url;

use crate::manager::Fault;
use crate::model::{
    ChromeElementBounds, ChromeOutcomeCode as Code, ChromeSnapshotElement, ChromeTabAccess,
    ChromeViewportMetrics,
};
use crate::process::CdpHandle;

pub const MAX_URL_LEN: usize = 2048;
pub const MAX_SNAPSHOT_ELEMENTS: usize = 256;
pub const MAX_SNAPSHOT_TEXT_BYTES: usize = 16 * 1024;
pub const MAX_SCREENSHOT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_TYPE_TEXT_LEN: usize = 4096;
pub const MAX_KEY_LEN: usize = 64;

/// Validate a URL for navigation or tab creation.
///
/// Only `http://`, `https://`, and `about:blank` are permitted. Internal
/// browser schemes (`chrome://`, `chrome-extension://`, `devtools://`,
/// `file://`, `javascript:`, `data:`) are strictly denied.
pub fn validate_navigable_url(raw: &str) -> Result<(String, String), Fault> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_URL_LEN || trimmed.chars().any(char::is_control) {
        return Err(Fault::new(Code::InvalidRequest, "chrome_invalid_url"));
    }
    if trimmed == "about:blank" {
        return Ok(("about:blank".into(), "about:blank".into()));
    }
    let parsed =
        Url::parse(trimmed).map_err(|_| Fault::new(Code::InvalidRequest, "chrome_invalid_url"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(Fault::new(
            Code::PermissionDenied,
            "chrome_forbidden_url_scheme",
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(Fault::new(
            Code::PermissionDenied,
            "chrome_url_userinfo_forbidden",
        ));
    }
    let origin = parsed.origin().ascii_serialization();
    if origin == "null" {
        return Err(Fault::new(
            Code::PermissionDenied,
            "chrome_forbidden_url_origin",
        ));
    }
    Ok((parsed.into(), origin))
}

/// Extract a normalized origin from an observed tab URL.
pub fn origin_from_url(raw: &str) -> String {
    if raw == "about:blank" {
        return "about:blank".into();
    }
    Url::parse(raw)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https"))
        .map(|u| u.origin().ascii_serialization())
        .filter(|o| o != "null")
        .unwrap_or_else(|| "restricted".into())
}

/// Check whether an observed URL is a forbidden internal/privileged page.
pub fn is_forbidden_page_url(raw: &str) -> bool {
    if raw == "about:blank" || raw.is_empty() {
        return false;
    }
    match Url::parse(raw) {
        Ok(u) => !matches!(u.scheme(), "http" | "https"),
        Err(_) => true,
    }
}

/// Read PNG width and height directly from the PNG IHDR header.
pub fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.get(0..8) != Some(b"\x89PNG\r\n\x1a\n") || bytes.get(12..16) != Some(b"IHDR") {
        return None;
    }
    let w_bytes: [u8; 4] = bytes.get(16..20)?.try_into().ok()?;
    let h_bytes: [u8; 4] = bytes.get(20..24)?.try_into().ok()?;
    Some((u32::from_be_bytes(w_bytes), u32::from_be_bytes(h_bytes)))
}

/// Private element target resolved from a semantic snapshot.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedElementRef {
    pub backend_node_id: Option<i64>,
    pub frame_id: Option<String>,
    pub bounds: Option<ChromeElementBounds>,
    pub disabled: bool,
}

/// Adapter-level tab metadata returned by both CDP and extension backends.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdapterTabInfo {
    pub native_id: String,
    pub url: String,
    pub origin: String,
    pub title: String,
    pub active: bool,
    pub access: ChromeTabAccess,
}

/// Adapter-level snapshot output.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdapterSnapshot {
    pub url: String,
    pub origin: String,
    pub title: String,
    pub viewport: Option<ChromeViewportMetrics>,
    pub elements: Vec<ChromeSnapshotElement>,
    pub readable_text: String,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncation_reason: Option<String>,
    #[serde(default)]
    pub backend_node_ids: HashMap<String, i64>,
}

/// Adapter-level screenshot output.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdapterScreenshot {
    pub url: String,
    pub origin: String,
    pub mime_type: String,
    pub width_px: u32,
    pub height_px: u32,
    pub byte_length: u64,
    pub viewport: Option<ChromeViewportMetrics>,
    pub image_b64: String,
}

/// Adapter-level action outcome.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdapterActionOutcome {
    pub url: String,
    pub origin: String,
    pub navigated: bool,
}

/// Typed reverse command sent from Agent (`ChromeManager`) to a paired external
/// extension via `nession-chrome-bridge`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ExternalTabCommand {
    OpenOwnedTab {
        local_id: uuid::Uuid,
        url: String,
        access: ChromeTabAccess,
    },
    CloseOwnedTab {
        local_id: uuid::Uuid,
    },
    TabActivate {
        local_id: uuid::Uuid,
    },
    Navigate {
        local_id: uuid::Uuid,
        url: String,
    },
    Reload {
        local_id: uuid::Uuid,
        ignore_cache: bool,
    },
    Back {
        local_id: uuid::Uuid,
    },
    Forward {
        local_id: uuid::Uuid,
    },
    Snapshot {
        local_id: uuid::Uuid,
        max_elements: u32,
        max_text_bytes: u32,
    },
    Screenshot {
        local_id: uuid::Uuid,
        full_page: bool,
    },
    Click {
        local_id: uuid::Uuid,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        backend_node_id: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        x: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        y: Option<f64>,
        button: String,
        click_count: u8,
    },
    Type {
        local_id: uuid::Uuid,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        backend_node_id: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        x: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        y: Option<f64>,
        text: String,
        submit: bool,
    },
    Press {
        local_id: uuid::Uuid,
        key: String,
        modifiers: Vec<String>,
    },
    Scroll {
        local_id: uuid::Uuid,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
    },
}

/// Typed reply from a paired external extension.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExternalTabReply {
    OwnedTabOpened {
        url: String,
        origin: String,
        title: String,
    },
    OwnedTabClosed {
        closed: bool,
    },
    Action(AdapterActionOutcome),
    Snapshot(AdapterSnapshot),
    Screenshot(AdapterScreenshot),
    TabActivated {
        url: String,
        origin: String,
        title: String,
    },
    Denied {
        code: Code,
        message: String,
    },
}

/// Trait implemented by `nession-chrome-bridge` to forward typed commands to an
/// attached Chrome extension over the private same-user Unix socket.
#[async_trait]
pub trait ExternalCommandBridge: Send + Sync {
    async fn execute(&self, command: ExternalTabCommand) -> Result<ExternalTabReply, Fault>;
}

// AX nodes arrive breadth-first. Preserve each landmark's child order and
// prioritize main content when a caller requests a small element budget.
fn semantic_order<'a>(nodes: &'a [Value]) -> Vec<&'a Value> {
    let frame = |node: &'a Value| {
        node.get("frameId")
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    let indexed = nodes.iter().enumerate();
    let indices: HashMap<_, _> = indexed
        .clone()
        .filter_map(|(i, node)| Some(((frame(node), node.get("nodeId")?.as_str()?), (i, node))))
        .collect();
    let mut seen = std::collections::HashSet::with_capacity(nodes.len());
    let mut ordered = Vec::with_capacity(nodes.len());
    let main = indexed
        .clone()
        .filter(|(_, node)| node.pointer("/role/value").and_then(Value::as_str) == Some("main"));
    for root in main.chain(indexed) {
        let mut stack = vec![root];
        while let Some((index, node)) = stack.pop() {
            if !seen.insert(index) {
                continue;
            }
            let parent = node
                .get("parentId")
                .and_then(Value::as_str)
                .and_then(|id| indices.get(&(frame(node), id)));
            let duplicate_group = node.pointer("/role/value").and_then(Value::as_str)
                == Some("group")
                && parent.is_some_and(|(_, parent)| {
                    parent.pointer("/role/value") == node.pointer("/role/value")
                        && parent.pointer("/name/value") == node.pointer("/name/value")
                });
            if !duplicate_group {
                ordered.push(node);
            }
            if let Some(children) = node.get("childIds").and_then(Value::as_array) {
                stack.extend(
                    children
                        .iter()
                        .rev()
                        .filter_map(|child| indices.get(&(frame(node), child.as_str()?)).copied()),
                );
            }
        }
    }
    ordered
}

/// Build a bounded, password-redacted semantic snapshot from a CDP
/// `Accessibility.getFullAXTree` response.
pub fn parse_ax_tree_snapshot(
    ax_nodes: &[Value],
    max_elements: usize,
    max_text_bytes: usize,
) -> (
    Vec<ChromeSnapshotElement>,
    String,
    bool,
    HashMap<String, i64>,
) {
    let mut elements = Vec::new();
    let mut backend_ids = HashMap::new();
    let mut text_parts = String::new();
    let mut truncated = false;
    let mut counter = 0usize;

    for node in semantic_order(ax_nodes) {
        if node
            .get("ignored")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            continue;
        }
        let role = node
            .get("role")
            .and_then(|r| r.get("value"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if role.is_empty()
            || role == "none"
            || role == "generic"
            || role == "RootWebArea"
            || role == "InlineTextBox"
        {
            continue;
        }
        let mut is_password = role.eq_ignore_ascii_case("password");
        let mut disabled = false;
        let mut hidden = false;
        if let Some(props) = node.get("properties").and_then(Value::as_array) {
            for prop in props {
                let pname = prop.get("name").and_then(Value::as_str).unwrap_or("");
                let pval = prop.get("value").and_then(|v| v.get("value"));
                match pname {
                    "disabled" if pval.and_then(Value::as_bool) == Some(true) => disabled = true,
                    "hidden" if pval.and_then(Value::as_bool) == Some(true) => hidden = true,
                    "invalid" => {}
                    "type" if pval.and_then(Value::as_str) == Some("password") => {
                        is_password = true;
                    }
                    _ => {}
                }
            }
        }
        if hidden {
            continue;
        }
        let raw_name = node
            .get("name")
            .and_then(|n| n.get("value"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let lower_name = raw_name.to_ascii_lowercase();
        if lower_name.contains("password") || lower_name.contains("passcode") {
            is_password = true;
        }

        let interactive = matches!(
            role.as_str(),
            "button"
                | "link"
                | "textbox"
                | "searchbox"
                | "checkbox"
                | "radio"
                | "combobox"
                | "listbox"
                | "option"
                | "menuitem"
                | "tab"
                | "switch"
                | "slider"
                | "spinbutton"
        );

        let safe_name = if is_password {
            // Never leak password/secret values; keep only a generic label.
            "password".to_owned()
        } else {
            truncate_utf8(raw_name, 200)
        };

        if role == "StaticText" || role == "heading" {
            if !is_password && !safe_name.is_empty() {
                let needed = safe_name.len() + usize::from(!text_parts.is_empty());
                if text_parts.len() + needed <= max_text_bytes {
                    if !text_parts.is_empty() {
                        text_parts.push('\n');
                    }
                    text_parts.push_str(&safe_name);
                } else {
                    truncated = true;
                }
            }
            if role == "StaticText" {
                continue;
            }
        }

        if !interactive && safe_name.is_empty() {
            continue;
        }

        if elements.len() >= max_elements {
            truncated = true;
            continue;
        }

        counter += 1;
        let ref_id = format!("el_{counter}");
        if let Some(backend_id) = node.get("backendDOMNodeId").and_then(Value::as_i64) {
            backend_ids.insert(ref_id.clone(), backend_id);
        }
        let frame_id = node
            .get("frameId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        elements.push(ChromeSnapshotElement {
            ref_id,
            role,
            name: safe_name,
            tag: None,
            interactive,
            disabled,
            redacted: is_password,
            frame_id,
            bounds: None,
        });
    }

    (elements, text_parts, truncated, backend_ids)
}

fn truncate_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    input[..end].to_owned()
}

/// Safe typed CDP operations against a managed Chrome instance's private pipe.
pub(crate) struct CdpDriver {
    cdp: CdpHandle,
}

impl CdpDriver {
    pub(crate) fn new(cdp: CdpHandle) -> Self {
        Self { cdp }
    }

    pub(crate) async fn list_page_targets(&self) -> Result<Vec<AdapterTabInfo>, Fault> {
        let resp = self
            .cdp
            .call("Target.getTargets", json!({}), None)
            .await
            .map_err(|_| Fault::new(Code::Unavailable, "chrome_cdp_unreachable"))?;
        let infos = resp
            .get("targetInfos")
            .and_then(Value::as_array)
            .ok_or_else(|| Fault::new(Code::Unavailable, "chrome_cdp_invalid_targets"))?;
        let mut tabs = Vec::new();
        for (idx, info) in infos.iter().enumerate() {
            if info.get("type").and_then(Value::as_str) != Some("page") {
                continue;
            }
            let Some(target_id) = info.get("targetId").and_then(Value::as_str) else {
                continue;
            };
            let url = info
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if is_forbidden_page_url(&url) {
                continue;
            }
            let title = info
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let origin = origin_from_url(&url);
            tabs.push(AdapterTabInfo {
                native_id: target_id.to_owned(),
                url,
                origin,
                title,
                active: idx == 0,
                access: ChromeTabAccess::Interactive,
            });
        }
        Ok(tabs)
    }

    pub(crate) async fn open_tab(&self, url: &str) -> Result<AdapterTabInfo, Fault> {
        let (normalized, origin) = validate_navigable_url(url)?;
        let resp = self
            .cdp
            .call("Target.createTarget", json!({ "url": normalized }), None)
            .await
            .map_err(|_| Fault::new(Code::Unavailable, "chrome_cdp_open_tab_failed"))?;
        let target_id = resp
            .get("targetId")
            .and_then(Value::as_str)
            .ok_or_else(|| Fault::new(Code::Unavailable, "chrome_cdp_missing_target_id"))?
            .to_owned();
        // Wait briefly for initial navigation commit on the new target.
        let sid = self.attach(&target_id).await?;
        let (final_url, final_origin, title) = self.read_target_doc(&sid).await.unwrap_or((
            normalized.clone(),
            origin.clone(),
            String::new(),
        ));
        let _ = self.detach(&sid).await;
        Ok(AdapterTabInfo {
            native_id: target_id,
            url: final_url,
            origin: final_origin,
            title,
            active: true,
            access: ChromeTabAccess::Interactive,
        })
    }

    pub(crate) async fn close_tab(&self, target_id: &str) -> Result<bool, Fault> {
        let resp = self
            .cdp
            .call("Target.closeTarget", json!({ "targetId": target_id }), None)
            .await
            .map_err(|_| Fault::new(Code::Unavailable, "chrome_cdp_close_tab_failed"))?;
        Ok(resp
            .get("success")
            .and_then(Value::as_bool)
            .unwrap_or(false))
    }

    pub(crate) async fn activate_tab(&self, target_id: &str) -> Result<(), Fault> {
        self.cdp
            .call(
                "Target.activateTarget",
                json!({ "targetId": target_id }),
                None,
            )
            .await
            .map_err(|_| Fault::new(Code::Unavailable, "chrome_cdp_activate_tab_failed"))?;
        Ok(())
    }

    pub(crate) async fn attach(&self, target_id: &str) -> Result<String, Fault> {
        let resp = self
            .cdp
            .call(
                "Target.attachToTarget",
                json!({ "targetId": target_id, "flatten": true }),
                None,
            )
            .await
            .map_err(|_| Fault::new(Code::NotFound, "chrome_tab_target_not_found"))?;
        resp.get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| Fault::new(Code::Unavailable, "chrome_cdp_missing_session_id"))
    }

    pub(crate) async fn detach(&self, session_id: &str) -> Result<(), Fault> {
        let _ = self
            .cdp
            .call(
                "Target.detachFromTarget",
                json!({ "sessionId": session_id }),
                None,
            )
            .await;
        Ok(())
    }

    async fn read_target_doc(&self, session_id: &str) -> Result<(String, String, String), Fault> {
        let tree = self
            .cdp
            .call("Page.getFrameTree", json!({}), Some(session_id))
            .await
            .map_err(|_| Fault::new(Code::Unavailable, "chrome_cdp_frame_tree_failed"))?;
        let url = tree
            .pointer("/frameTree/frame/url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let origin = origin_from_url(&url);
        let hist = self
            .cdp
            .call("Page.getNavigationHistory", json!({}), Some(session_id))
            .await
            .ok();
        let title = hist
            .as_ref()
            .and_then(|h| {
                let idx = usize::try_from(h.get("currentIndex")?.as_u64()?).ok()?;
                h.get("entries")?
                    .as_array()?
                    .get(idx)?
                    .get("title")?
                    .as_str()
            })
            .unwrap_or("")
            .to_owned();
        Ok((url, origin, title))
    }

    pub(crate) async fn viewport_metrics(
        &self,
        session_id: &str,
    ) -> Result<ChromeViewportMetrics, Fault> {
        let metrics = self
            .cdp
            .call("Page.getLayoutMetrics", json!({}), Some(session_id))
            .await
            .map_err(|_| Fault::new(Code::Unavailable, "chrome_cdp_layout_metrics_failed"))?;
        let css = metrics
            .get("cssVisualViewport")
            .or_else(|| metrics.get("visualViewport"));
        let width = css
            .and_then(|v| v.get("clientWidth"))
            .and_then(Value::as_f64)
            .unwrap_or(1280.0);
        let height = css
            .and_then(|v| v.get("clientHeight"))
            .and_then(Value::as_f64)
            .unwrap_or(720.0);
        let scroll_x = css
            .and_then(|v| v.get("pageX"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let scroll_y = css
            .and_then(|v| v.get("pageY"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let scale = css
            .and_then(|v| v.get("scale"))
            .and_then(Value::as_f64)
            .filter(|s| *s > 0.0)
            .unwrap_or(1.0);
        Ok(ChromeViewportMetrics {
            width,
            height,
            scroll_x,
            scroll_y,
            device_scale_factor: scale,
        })
    }

    pub(crate) async fn navigate(
        &self,
        target_id: &str,
        url: &str,
    ) -> Result<AdapterActionOutcome, Fault> {
        let (normalized, _) = validate_navigable_url(url)?;
        let sid = self.attach(target_id).await?;
        let result = async {
            let _ = self.cdp.call("Page.enable", json!({}), Some(&sid)).await;
            let mut events = self.cdp.subscribe_events();
            self.cdp
                .call("Page.navigate", json!({ "url": normalized }), Some(&sid))
                .await
                .map_err(|_| Fault::new(Code::Unavailable, "chrome_cdp_navigate_failed"))?;
            // Wait boundedly for loadEventFired or frameStoppedLoading.
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
            while tokio::time::Instant::now() < deadline {
                match tokio::time::timeout(std::time::Duration::from_millis(200), events.recv())
                    .await
                {
                    Ok(Ok(ev))
                        if ev.session_id.as_deref() == Some(sid.as_str())
                            && matches!(
                                ev.method.as_str(),
                                "Page.loadEventFired" | "Page.frameStoppedLoading"
                            ) =>
                    {
                        break;
                    }
                    Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => break,
                    _ => {
                        if let Ok((cur, _, _)) = self.read_target_doc(&sid).await {
                            if cur == normalized {
                                break;
                            }
                        }
                    }
                }
            }
            let (final_url, final_origin, _) = self.read_target_doc(&sid).await?;
            if is_forbidden_page_url(&final_url) {
                return Err(Fault::new(
                    Code::PermissionDenied,
                    "chrome_redirected_to_forbidden_origin",
                ));
            }
            Ok(AdapterActionOutcome {
                url: final_url,
                origin: final_origin,
                navigated: true,
            })
        }
        .await;
        let _ = self.detach(&sid).await;
        result
    }

    pub(crate) async fn reload(
        &self,
        target_id: &str,
        ignore_cache: bool,
    ) -> Result<AdapterActionOutcome, Fault> {
        let sid = self.attach(target_id).await?;
        let result = async {
            let _ = self.cdp.call("Page.enable", json!({}), Some(&sid)).await;
            self.cdp
                .call(
                    "Page.reload",
                    json!({ "ignoreCache": ignore_cache }),
                    Some(&sid),
                )
                .await
                .map_err(|_| Fault::new(Code::Unavailable, "chrome_cdp_reload_failed"))?;
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            let (final_url, final_origin, _) = self.read_target_doc(&sid).await?;
            Ok(AdapterActionOutcome {
                url: final_url,
                origin: final_origin,
                navigated: true,
            })
        }
        .await;
        let _ = self.detach(&sid).await;
        result
    }

    pub(crate) async fn history_step(
        &self,
        target_id: &str,
        delta: isize,
    ) -> Result<AdapterActionOutcome, Fault> {
        let sid = self.attach(target_id).await?;
        let result = async {
            let hist = self
                .cdp
                .call("Page.getNavigationHistory", json!({}), Some(&sid))
                .await
                .map_err(|_| Fault::new(Code::Unavailable, "chrome_cdp_history_failed"))?;
            let current = hist
                .get("currentIndex")
                .and_then(Value::as_i64)
                .ok_or_else(|| Fault::new(Code::Unavailable, "chrome_cdp_history_invalid"))?;
            let entries = hist
                .get("entries")
                .and_then(Value::as_array)
                .ok_or_else(|| Fault::new(Code::Unavailable, "chrome_cdp_history_invalid"))?;
            let target_idx = current + i64::try_from(delta).unwrap_or(0);
            let target_usize = usize::try_from(target_idx).ok();
            let entry = target_usize
                .and_then(|idx| entries.get(idx))
                .ok_or_else(|| {
                    Fault::new(Code::Unavailable, "chrome_navigation_history_boundary")
                })?;
            let entry_id = entry
                .get("id")
                .and_then(Value::as_i64)
                .ok_or_else(|| Fault::new(Code::Unavailable, "chrome_cdp_history_invalid"))?;
            if let Some(entry_url) = entry.get("url").and_then(Value::as_str) {
                if is_forbidden_page_url(entry_url) {
                    return Err(Fault::new(
                        Code::PermissionDenied,
                        "chrome_forbidden_url_scheme",
                    ));
                }
            }
            self.cdp
                .call(
                    "Page.navigateToHistoryEntry",
                    json!({ "entryId": entry_id }),
                    Some(&sid),
                )
                .await
                .map_err(|_| Fault::new(Code::Unavailable, "chrome_cdp_history_navigate_failed"))?;
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            let (final_url, final_origin, _) = self.read_target_doc(&sid).await?;
            Ok(AdapterActionOutcome {
                url: final_url,
                origin: final_origin,
                navigated: true,
            })
        }
        .await;
        let _ = self.detach(&sid).await;
        result
    }

    async fn frame_ax_nodes(
        &self,
        sid: &str,
        tree: &Value,
        origin: &str,
    ) -> Result<(Vec<Value>, bool), Fault> {
        let mut pending = tree.get("frameTree").into_iter().collect::<Vec<_>>();
        let mut nodes = Vec::new();
        let mut frames = 0;
        let mut partial = false;
        'frames: while let Some(branch) = pending.pop() {
            let frame = branch
                .get("frame")
                .ok_or_else(|| Fault::new(Code::Stale, "chrome_frame_changed"))?;
            let top = frames == 0;
            if !top && frame.get("securityOrigin").and_then(Value::as_str) != Some(origin) {
                continue;
            }
            if frames >= 32 {
                partial = true;
                break;
            }
            frames += 1;
            let frame_id = frame
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| Fault::new(Code::Stale, "chrome_frame_changed"))?;
            let ax = self
                .cdp
                .call(
                    "Accessibility.getFullAXTree",
                    json!({"frameId": frame_id}),
                    Some(sid),
                )
                .await;
            match ax
                .ok()
                .and_then(|mut ax| match ax.get_mut("nodes")?.take() {
                    Value::Array(nodes) => Some(nodes),
                    _ => None,
                }) {
                Some(batch) => {
                    for mut node in batch {
                        if nodes.len() == 12000 {
                            partial = true;
                            break 'frames;
                        }
                        if let Some(fields) = node.as_object_mut() {
                            fields.insert("frameId".into(), json!(frame_id));
                        }
                        nodes.push(node);
                    }
                }
                None if top => {
                    return Err(Fault::new(Code::Unavailable, "chrome_cdp_ax_tree_failed"))
                }
                None => partial = true,
            }
            if let Some(children) = branch.get("childFrames").and_then(Value::as_array) {
                pending.extend(children.iter().rev());
            }
        }
        Ok((nodes, partial))
    }

    pub(crate) async fn snapshot(
        &self,
        target_id: &str,
        max_elements: usize,
        max_text_bytes: usize,
    ) -> Result<AdapterSnapshot, Fault> {
        let sid = self.attach(target_id).await?;
        let result = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let (url, origin, title) = self.read_target_doc(&sid).await?;
            if is_forbidden_page_url(&url) {
                return Err(Fault::new(
                    Code::PermissionDenied,
                    "chrome_forbidden_page_access",
                ));
            }
            let viewport = self.viewport_metrics(&sid).await.ok();
            let _ = self
                .cdp
                .call("Accessibility.enable", json!({}), Some(&sid))
                .await;
            let tree = self.cdp.call("Page.getFrameTree", json!({}), Some(&sid)).await
                .map_err(|_| Fault::new(Code::Unavailable, "chrome_cdp_frame_tree_failed"))?;
            let (nodes, partial) = self.frame_ax_nodes(&sid, &tree, &origin).await?;
            let (mut elements, _, mut truncated, backend_node_ids) =
                parse_ax_tree_snapshot(&nodes, max_elements, max_text_bytes);
            truncated |= partial;
            let frame = tree.pointer("/frameTree/frame/id").and_then(Value::as_str)
                .ok_or_else(|| Fault::new(Code::Stale, "chrome_snapshot_document_changed"))?;
            let world = self.cdp.call("Page.createIsolatedWorld", json!({"frameId": frame,
                "worldName": "nession-perception"}), Some(&sid)).await
                .map_err(|_| Fault::new(Code::Unavailable, "chrome_snapshot_world_unavailable"))?;
            let context = world.get("executionContextId").and_then(Value::as_i64)
                .ok_or_else(|| Fault::new(Code::Stale, "chrome_snapshot_document_changed"))?;
            let reading = self.cdp.call("Runtime.callFunctionOn", json!({
                "executionContextId": context, "functionDeclaration": include_str!("../assets/visible_text.txt"),
                "returnByValue": true, "arguments": [{"value":origin}, {"value":max_text_bytes}]
            }), Some(&sid)).await.map_err(|_| Fault::new(Code::Stale, "chrome_snapshot_document_changed"))?;
            let value = reading.pointer("/result/value").ok_or_else(||
                Fault::new(Code::Stale, "chrome_snapshot_document_changed"))?;
            let readable_text = value.get("text").and_then(Value::as_str).unwrap_or_default().to_owned();
            truncated |= value.get("truncated").and_then(Value::as_bool).unwrap_or(true);
            // Populate CSS bounds for interactive elements via DOM.getBoxModel (bounded).
            let _ = self.cdp.call("DOM.enable", json!({}), Some(&sid)).await;
            for el in &mut elements {
                if !el.interactive {
                    continue;
                }
                if let Some(&bid) = backend_node_ids.get(&el.ref_id) {
                    if let Ok(box_res) = self
                        .cdp
                        .call(
                            "DOM.getBoxModel",
                            json!({ "backendNodeId": bid }),
                            Some(&sid),
                        )
                        .await
                    {
                        if let Some(quad) = box_res
                            .pointer("/model/border")
                            .and_then(Value::as_array)
                            .filter(|q| q.len() >= 8)
                        {
                            let x0 = quad.first().and_then(Value::as_f64).unwrap_or(0.0);
                            let y0 = quad.get(1).and_then(Value::as_f64).unwrap_or(0.0);
                            let x2 = quad.get(4).and_then(Value::as_f64).unwrap_or(x0);
                            let y2 = quad.get(5).and_then(Value::as_f64).unwrap_or(y0);
                            el.bounds = Some(ChromeElementBounds {
                                x: x0,
                                y: y0,
                                width: (x2 - x0).max(0.0),
                                height: (y2 - y0).max(0.0),
                            });
                        }
                    }
                }
            }
            let current = self.cdp.call("Page.getFrameTree", json!({}), Some(&sid)).await
                .map_err(|_| Fault::new(Code::Stale, "chrome_snapshot_document_changed"))?;
            if current.pointer("/frameTree/frame/loaderId") != tree.pointer("/frameTree/frame/loaderId") {
                return Err(Fault::new(Code::Stale, "chrome_snapshot_document_changed"));
            }
            Ok(AdapterSnapshot {
                url,
                origin,
                title,
                viewport,
                elements,
                readable_text,
                truncation_reason: if partial {
                    Some("frame_limit_or_unavailable".into())
                } else if let Some(reason) = value.get("reason").and_then(Value::as_str) {
                    Some(reason.to_owned())
                } else {
                    truncated.then(|| "ax_budget".to_owned())
                },
                truncated,
                backend_node_ids,
            })
        }).await;
        let _ = self.detach(&sid).await;
        result.unwrap_or_else(|_| Err(Fault::new(Code::Unavailable, "chrome_snapshot_timeout")))
    }

    pub(crate) async fn screenshot(
        &self,
        target_id: &str,
        full_page: bool,
    ) -> Result<AdapterScreenshot, Fault> {
        let sid = self.attach(target_id).await?;
        let result = async {
            let (url, origin, _) = self.read_target_doc(&sid).await?;
            if is_forbidden_page_url(&url) {
                return Err(Fault::new(
                    Code::PermissionDenied,
                    "chrome_forbidden_page_access",
                ));
            }
            let viewport = self.viewport_metrics(&sid).await.ok();
            let resp = self
                .cdp
                .call(
                    "Page.captureScreenshot",
                    json!({ "format": "png", "captureBeyondViewport": full_page }),
                    Some(&sid),
                )
                .await
                .map_err(|_| Fault::new(Code::Unavailable, "chrome_cdp_screenshot_failed"))?;
            let data = resp
                .get("data")
                .and_then(Value::as_str)
                .ok_or_else(|| Fault::new(Code::Unavailable, "chrome_cdp_screenshot_empty"))?;
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(data)
                .map_err(|_| Fault::new(Code::Unavailable, "chrome_cdp_screenshot_invalid"))?;
            if decoded.len() > MAX_SCREENSHOT_BYTES {
                return Err(Fault::new(
                    Code::QuotaExceeded,
                    "chrome_screenshot_exceeds_budget",
                ));
            }
            let (width_px, height_px) = png_dimensions(&decoded).unwrap_or((0, 0));
            Ok(AdapterScreenshot {
                url,
                origin,
                mime_type: "image/png".into(),
                width_px,
                height_px,
                byte_length: decoded.len() as u64,
                viewport,
                image_b64: data.to_owned(),
            })
        }
        .await;
        let _ = self.detach(&sid).await;
        result
    }

    pub(crate) async fn click(
        &self,
        target_id: &str,
        backend_node_id: Option<i64>,
        fallback_point: Option<(f64, f64)>,
        button: &str,
        click_count: u8,
    ) -> Result<AdapterActionOutcome, Fault> {
        let sid = self.attach(target_id).await?;
        let result = async {
            let (x, y) = self
                .resolve_point(&sid, backend_node_id, fallback_point)
                .await?;
            self.cdp
                .call(
                    "Input.dispatchMouseEvent",
                    json!({ "type": "mouseMoved", "x": x, "y": y }),
                    Some(&sid),
                )
                .await
                .map_err(|_| Fault::new(Code::Unavailable, "chrome_cdp_click_failed"))?;
            self.cdp
                .call(
                    "Input.dispatchMouseEvent",
                    json!({ "type": "mousePressed", "x": x, "y": y, "button": button, "clickCount": click_count }),
                    Some(&sid),
                )
                .await
                .map_err(|_| Fault::new(Code::Unavailable, "chrome_cdp_click_failed"))?;
            self.cdp
                .call(
                    "Input.dispatchMouseEvent",
                    json!({ "type": "mouseReleased", "x": x, "y": y, "button": button, "clickCount": click_count }),
                    Some(&sid),
                )
                .await
                .map_err(|_| Fault::new(Code::Unavailable, "chrome_cdp_click_failed"))?;
            let (url, origin, _) = self.read_target_doc(&sid).await?;
            Ok(AdapterActionOutcome {
                url,
                origin,
                navigated: false,
            })
        }
        .await;
        let _ = self.detach(&sid).await;
        result
    }

    pub(crate) async fn type_text(
        &self,
        target_id: &str,
        backend_node_id: Option<i64>,
        fallback_point: Option<(f64, f64)>,
        text: &str,
        submit: bool,
    ) -> Result<AdapterActionOutcome, Fault> {
        let sid = self.attach(target_id).await?;
        let result = async {
            if let Some(bid) = backend_node_id {
                let _ = self.cdp.call("DOM.enable", json!({}), Some(&sid)).await;
                let _ = self
                    .cdp
                    .call(
                        "DOM.scrollIntoViewIfNeeded",
                        json!({ "backendNodeId": bid }),
                        Some(&sid),
                    )
                    .await;
                self.cdp
                    .call("DOM.focus", json!({ "backendNodeId": bid }), Some(&sid))
                    .await
                    .map_err(|_| Fault::new(Code::Stale, "chrome_element_ref_stale"))?;
            } else if let Some((x, y)) = fallback_point {
                let _ = self
                    .cdp
                    .call(
                        "Input.dispatchMouseEvent",
                        json!({ "type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 1 }),
                        Some(&sid),
                    )
                    .await;
                let _ = self
                    .cdp
                    .call(
                        "Input.dispatchMouseEvent",
                        json!({ "type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": 1 }),
                        Some(&sid),
                    )
                    .await;
            }
            self.cdp
                .call("Input.insertText", json!({ "text": text }), Some(&sid))
                .await
                .map_err(|_| Fault::new(Code::Unavailable, "chrome_cdp_type_failed"))?;
            if submit {
                self.dispatch_key(&sid, "Enter", 0).await?;
            }
            let (url, origin, _) = self.read_target_doc(&sid).await?;
            Ok(AdapterActionOutcome {
                url,
                origin,
                navigated: false,
            })
        }
        .await;
        let _ = self.detach(&sid).await;
        result
    }

    pub(crate) async fn press(
        &self,
        target_id: &str,
        key: &str,
        modifiers: &[String],
    ) -> Result<AdapterActionOutcome, Fault> {
        let mut mask = 0u32;
        for m in modifiers {
            match m.to_ascii_lowercase().as_str() {
                "alt" => mask |= 1,
                "control" | "ctrl" => mask |= 2,
                "meta" | "cmd" => mask |= 4,
                "shift" => mask |= 8,
                _ => return Err(Fault::new(Code::InvalidRequest, "chrome_invalid_modifier")),
            }
        }
        let sid = self.attach(target_id).await?;
        let result = async {
            self.dispatch_key(&sid, key, mask).await?;
            let (url, origin, _) = self.read_target_doc(&sid).await?;
            Ok(AdapterActionOutcome {
                url,
                origin,
                navigated: false,
            })
        }
        .await;
        let _ = self.detach(&sid).await;
        result
    }

    pub(crate) async fn scroll(
        &self,
        target_id: &str,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
    ) -> Result<AdapterActionOutcome, Fault> {
        let sid = self.attach(target_id).await?;
        let result = async {
            self.cdp
                .call(
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mouseWheel",
                        "x": x,
                        "y": y,
                        "deltaX": delta_x,
                        "deltaY": delta_y
                    }),
                    Some(&sid),
                )
                .await
                .map_err(|_| Fault::new(Code::Unavailable, "chrome_cdp_scroll_failed"))?;
            let (url, origin, _) = self.read_target_doc(&sid).await?;
            Ok(AdapterActionOutcome {
                url,
                origin,
                navigated: false,
            })
        }
        .await;
        let _ = self.detach(&sid).await;
        result
    }

    async fn resolve_point(
        &self,
        sid: &str,
        backend_node_id: Option<i64>,
        fallback_point: Option<(f64, f64)>,
    ) -> Result<(f64, f64), Fault> {
        if let Some(bid) = backend_node_id {
            let _ = self.cdp.call("DOM.enable", json!({}), Some(sid)).await;
            let _ = self
                .cdp
                .call(
                    "DOM.scrollIntoViewIfNeeded",
                    json!({ "backendNodeId": bid }),
                    Some(sid),
                )
                .await;
            let box_res = self
                .cdp
                .call(
                    "DOM.getBoxModel",
                    json!({ "backendNodeId": bid }),
                    Some(sid),
                )
                .await
                .map_err(|_| Fault::new(Code::Stale, "chrome_element_ref_stale"))?;
            let quad = box_res
                .pointer("/model/content")
                .or_else(|| box_res.pointer("/model/border"))
                .and_then(Value::as_array)
                .filter(|q| q.len() >= 8)
                .ok_or_else(|| Fault::new(Code::Stale, "chrome_element_not_visible"))?;
            let x0 = quad.first().and_then(Value::as_f64).unwrap_or(0.0);
            let y0 = quad.get(1).and_then(Value::as_f64).unwrap_or(0.0);
            let x2 = quad.get(4).and_then(Value::as_f64).unwrap_or(x0);
            let y2 = quad.get(5).and_then(Value::as_f64).unwrap_or(y0);
            if (x2 - x0).abs() < 0.5 || (y2 - y0).abs() < 0.5 {
                return Err(Fault::new(Code::Stale, "chrome_element_not_visible"));
            }
            return Ok(((x0 + x2) / 2.0, (y0 + y2) / 2.0));
        }
        fallback_point.ok_or_else(|| Fault::new(Code::InvalidRequest, "chrome_missing_target"))
    }

    async fn dispatch_key(&self, sid: &str, key: &str, modifiers: u32) -> Result<(), Fault> {
        let (code, vk) = match key {
            "Enter" => ("Enter", 13),
            "Tab" => ("Tab", 9),
            "Escape" => ("Escape", 27),
            "Backspace" => ("Backspace", 8),
            "ArrowUp" => ("ArrowUp", 38),
            "ArrowDown" => ("ArrowDown", 40),
            "ArrowLeft" => ("ArrowLeft", 37),
            "ArrowRight" => ("ArrowRight", 39),
            "Space" | " " => ("Space", 32),
            other => (other, 0),
        };
        let mut down = serde_json::Map::new();
        down.insert("type".into(), json!("keyDown"));
        down.insert("key".into(), json!(key));
        down.insert("code".into(), json!(code));
        down.insert("modifiers".into(), json!(modifiers));
        if vk != 0 {
            down.insert("windowsVirtualKeyCode".into(), json!(vk));
        }
        if key == "Enter" {
            down.insert("text".into(), json!("\r"));
        }
        self.cdp
            .call("Input.dispatchKeyEvent", Value::Object(down), Some(sid))
            .await
            .map_err(|_| Fault::new(Code::Unavailable, "chrome_cdp_key_failed"))?;
        let mut up = serde_json::Map::new();
        up.insert("type".into(), json!("keyUp"));
        up.insert("key".into(), json!(key));
        up.insert("code".into(), json!(code));
        up.insert("modifiers".into(), json!(modifiers));
        if vk != 0 {
            up.insert("windowsVirtualKeyCode".into(), json!(vk));
        }
        self.cdp
            .call("Input.dispatchKeyEvent", Value::Object(up), Some(sid))
            .await
            .map_err(|_| Fault::new(Code::Unavailable, "chrome_cdp_key_failed"))?;
        Ok(())
    }
}
