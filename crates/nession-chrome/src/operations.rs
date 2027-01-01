//! Unified Chrome automation, control lease, view stream, and event operations (#5309).
//!
//! Both managed CDP and paired extension adapters pass through the exact same
//! identity, generation, authorization, origin-scope, lease, queue, and
//! deduplication invariants owned here.

use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::Duration;

use base64::Engine;
use chrono::Utc;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::adapter::{
    origin_from_url, validate_navigable_url, AdapterActionOutcome, AdapterScreenshot,
    AdapterSnapshot, CdpDriver, ExternalCommandBridge, ExternalTabCommand, ExternalTabReply,
    ResolvedElementRef, MAX_KEY_LEN, MAX_SCREENSHOT_BYTES, MAX_SNAPSHOT_ELEMENTS,
    MAX_SNAPSHOT_TEXT_BYTES, MAX_TYPE_TEXT_LEN,
};
use crate::manager::{ChromeManager, Fault};
use crate::model::{
    ChromeActionReceipt, ChromeActionTarget, ChromeEvent, ChromeEventKind, ChromeLeaseHolderKind,
    ChromeLeaseView, ChromeOutcomeCode as Code, ChromeRemoteReadiness, ChromeScreenshotView,
    ChromeSelectedOption, ChromeSharedTab, ChromeSnapshotView, ChromeTabAccess, ChromeTabHandle,
    ChromeTabOwnership, ChromeTabView, ChromeViewFrame, ChromeViewStreamMode,
    ChromeViewportMetrics,
};
use crate::process::CdpHandle;

type Result<T> = std::result::Result<T, Fault>;

const DEFAULT_SNAPSHOT_ELEMENTS: usize = 128;
const DEFAULT_SNAPSHOT_TEXT_BYTES: usize = 8192;
const MAX_VIEW_WAIT_MS: u32 = 2000;
const EXTENSION_REFRESH_INTERVAL: Duration = Duration::from_millis(500);

enum TabTarget {
    Managed {
        cdp: CdpHandle,
        native_id: String,
    },
    External {
        bridge: Arc<dyn ExternalCommandBridge>,
        local_id: Uuid,
        origin: String,
        ownership: ChromeTabOwnership,
    },
}

fn require_non_empty<'a>(value: &'a str, message: &'static str) -> Result<&'a str> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(Fault::new(Code::InvalidRequest, message));
    }
    Ok(trimmed)
}

fn require_valid_tab_id(tab_id: &str) -> Result<&str> {
    let trimmed = require_non_empty(tab_id, "chrome_invalid_tab_id")?;
    if trimmed.len() > 64 || trimmed.chars().any(char::is_control) {
        return Err(Fault::new(Code::InvalidRequest, "chrome_invalid_tab_id"));
    }
    Ok(trimmed)
}

impl ChromeManager {
    async fn resolve_tab(
        &self,
        chrome_id: &str,
        expected_instance_id: &str,
        tab_id: &str,
        require_interactive: bool,
    ) -> Result<(TabTarget, Arc<tokio::sync::Mutex<()>>)> {
        let tab_id = require_valid_tab_id(tab_id)?;
        let entry_ref = self.lookup(chrome_id).await?;
        let mut entry = entry_ref.lock().await;
        self.refresh(&mut entry)?;
        entry.check(Some(expected_instance_id))?;

        if let Some(process) = &entry.process {
            let cdp = process.cdp();
            let state = entry
                .control
                .tabs
                .get(tab_id)
                .ok_or_else(|| Fault::new(Code::NotFound, "chrome_tab_not_found"))?;
            return Ok((
                TabTarget::Managed {
                    cdp,
                    native_id: state.native_id.clone(),
                },
                Arc::clone(&state.mutation_lock),
            ));
        }

        if entry.attachment.is_some() {
            let shared = entry
                .tabs
                .iter()
                .find(|(_, tab)| tab.handle.tab_id == tab_id)
                .map(|(local_id, tab)| {
                    (*local_id, tab.origin.clone(), tab.access, tab.tab_ownership)
                })
                .ok_or_else(|| Fault::new(Code::NotFound, "chrome_tab_not_found"))?;
            if shared.3 == ChromeTabOwnership::Owned {
                match entry.remote_readiness() {
                    ChromeRemoteReadiness::Ready => {}
                    ChromeRemoteReadiness::Unsupported => {
                        return Err(Fault::new(
                            Code::Unsupported,
                            "chrome_remote_auth_unsupported",
                        ));
                    }
                    ChromeRemoteReadiness::Offline | ChromeRemoteReadiness::Unpaired => {
                        return Err(Fault::new(Code::Offline, "chrome_extension_offline"));
                    }
                    ChromeRemoteReadiness::LocalSetupRequired => {
                        return Err(Fault::new(Code::PermissionDenied, "local_setup_required"));
                    }
                    ChromeRemoteReadiness::ManualOnly => {
                        return Err(Fault::new(
                            Code::PermissionDenied,
                            "chrome_remote_opt_in_required",
                        ));
                    }
                    ChromeRemoteReadiness::UpgradeRequired => {
                        return Err(Fault::new(
                            Code::Unsupported,
                            "chrome_extension_upgrade_required",
                        ));
                    }
                }
                entry.external_caps.check_url_allowed(&shared.1)?;
            }
            if require_interactive && shared.2 != ChromeTabAccess::Interactive {
                return Err(Fault::new(
                    Code::PermissionDenied,
                    "chrome_tab_read_only_access",
                ));
            }
            let bridge = entry
                .external_bridge
                .clone()
                .ok_or_else(|| Fault::new(Code::Offline, "chrome_extension_bridge_offline"))?;
            let lock = entry
                .control
                .tabs
                .get(tab_id)
                .map(|s| Arc::clone(&s.mutation_lock))
                .ok_or_else(|| Fault::new(Code::NotFound, "chrome_tab_not_found"))?;
            return Ok((
                TabTarget::External {
                    bridge,
                    local_id: shared.0,
                    origin: shared.1,
                    ownership: shared.3,
                },
                lock,
            ));
        }

        Err(Fault::new(Code::Offline, "chrome_instance_offline"))
    }

    pub async fn tabs(
        &self,
        chrome_id: &str,
        expected_instance_id: &str,
    ) -> Result<(String, Vec<ChromeTabView>)> {
        let entry_ref = self.lookup(chrome_id).await?;
        let cdp_opt = {
            let mut entry = entry_ref.lock().await;
            self.refresh(&mut entry)?;
            entry.check(Some(expected_instance_id))?;
            entry.process.as_ref().map(super::process::Process::cdp)
        };

        if let Some(cdp) = cdp_opt {
            let targets = CdpDriver::new(cdp).list_page_targets().await?;
            let mut entry = entry_ref.lock().await;
            entry.check(Some(expected_instance_id))?;
            let mut live_opaque = std::collections::HashSet::new();
            let mut views = Vec::with_capacity(targets.len());
            for t in targets {
                let opaque_id = entry.control.ensure_managed_tab(
                    &t.native_id,
                    t.url.clone(),
                    t.origin.clone(),
                    t.title.clone(),
                );
                live_opaque.insert(opaque_id.clone());
                let active = entry
                    .control
                    .active_tab_id
                    .as_deref()
                    .map(|a| a == opaque_id)
                    .unwrap_or(t.active);
                if active && entry.control.active_tab_id.is_none() {
                    entry.control.active_tab_id = Some(opaque_id.clone());
                }
                let (lease, document_epoch, viewport) = entry
                    .control
                    .tabs
                    .get_mut(&opaque_id)
                    .map(|state| (state.active_lease(), state.document_epoch, state.viewport))
                    .unwrap_or((None, 1, None));
                views.push(ChromeTabView {
                    handle: ChromeTabHandle {
                        chrome_id: chrome_id.to_owned(),
                        instance_id: expected_instance_id.to_owned(),
                        tab_id: opaque_id,
                    },
                    url: t.url,
                    origin: t.origin,
                    title: t.title,
                    active,
                    access: ChromeTabAccess::Interactive,
                    tab_ownership: ChromeTabOwnership::Manual,
                    document_epoch,
                    lease,
                    viewport,
                });
            }
            // Prune closed targets.
            let stale: Vec<String> = entry
                .control
                .tabs
                .keys()
                .filter(|id| !live_opaque.contains(*id))
                .cloned()
                .collect();
            for id in stale {
                if let Some(mut state) = entry.control.tabs.remove(&id) {
                    state.revoke_lease_and_stream("tab_closed");
                    entry.control.native_to_opaque.remove(&state.native_id);
                }
            }
            views.sort_unstable_by(|a, b| a.handle.tab_id.cmp(&b.handle.tab_id));
            return Ok((expected_instance_id.to_owned(), views));
        }

        let mut entry = entry_ref.lock().await;
        entry.check(Some(expected_instance_id))?;
        if entry.attachment.is_none() {
            return Err(Fault::new(Code::Offline, "chrome_extension_offline"));
        }
        let shared_list: Vec<_> = entry.tabs.values().cloned().collect();
        let active_id = entry.control.active_tab_id.clone();
        let mut views = Vec::with_capacity(shared_list.len());
        for shared in shared_list {
            let tab_id = shared.handle.tab_id.clone();
            let (url, title, document_epoch, lease, viewport) =
                if let Some(state) = entry.control.tabs.get_mut(&tab_id) {
                    (
                        state.url.clone(),
                        state.title.clone(),
                        state.document_epoch,
                        state.active_lease(),
                        state.viewport,
                    )
                } else {
                    (shared.origin.clone(), String::new(), 1, None, None)
                };
            let active = active_id.as_deref() == Some(tab_id.as_str());
            views.push(ChromeTabView {
                handle: shared.handle,
                url,
                origin: shared.origin,
                title,
                active,
                access: shared.access,
                tab_ownership: shared.tab_ownership,
                document_epoch,
                lease,
                viewport,
            });
        }
        views.sort_unstable_by(|a, b| a.handle.tab_id.cmp(&b.handle.tab_id));
        Ok((expected_instance_id.to_owned(), views))
    }

    pub async fn tab_open(
        &self,
        chrome_id: &str,
        expected_instance_id: &str,
        url: &str,
        activate: bool,
    ) -> Result<ChromeTabView> {
        let (normalized, target_origin) = validate_navigable_url(url)?;
        let entry_ref = self.lookup(chrome_id).await?;
        let (cdp_opt, external_opt) = {
            let mut entry = entry_ref.lock().await;
            self.refresh(&mut entry)?;
            entry.check(Some(expected_instance_id))?;
            if entry.attachment.is_some() {
                match entry.remote_readiness() {
                    ChromeRemoteReadiness::Ready => {}
                    ChromeRemoteReadiness::Unsupported => {
                        return Err(Fault::new(
                            Code::Unsupported,
                            "chrome_remote_auth_unsupported",
                        ));
                    }
                    ChromeRemoteReadiness::Offline | ChromeRemoteReadiness::Unpaired => {
                        return Err(Fault::new(Code::Offline, "chrome_extension_offline"));
                    }
                    ChromeRemoteReadiness::LocalSetupRequired => {
                        return Err(Fault::new(Code::PermissionDenied, "local_setup_required"));
                    }
                    ChromeRemoteReadiness::ManualOnly => {
                        return Err(Fault::new(
                            Code::PermissionDenied,
                            "chrome_remote_opt_in_required",
                        ));
                    }
                    ChromeRemoteReadiness::UpgradeRequired => {
                        return Err(Fault::new(
                            Code::Unsupported,
                            "chrome_extension_upgrade_required",
                        ));
                    }
                }
                if target_origin == "about:blank" {
                    return Err(Fault::new(
                        Code::PermissionDenied,
                        "chrome_forbidden_url_scheme",
                    ));
                }
                let owned_count = entry
                    .tabs
                    .values()
                    .filter(|t| t.tab_ownership == ChromeTabOwnership::Owned)
                    .count();
                if owned_count >= crate::auth::OWNED_TAB_LIMIT {
                    return Err(Fault::new(Code::QuotaExceeded, "chrome_tab_limit_reached"));
                }
                entry.external_caps.check_url_allowed(&normalized)?;
                let bridge = entry
                    .external_bridge
                    .clone()
                    .ok_or_else(|| Fault::new(Code::Offline, "chrome_extension_bridge_offline"))?;
                (None, Some(bridge))
            } else {
                let cdp = entry
                    .process
                    .as_ref()
                    .map(super::process::Process::cdp)
                    .ok_or_else(|| Fault::new(Code::Offline, "chrome_instance_offline"))?;
                (Some(cdp), None)
            }
        };

        if let Some(bridge) = external_opt {
            let access = ChromeTabAccess::Interactive;
            let local_id = Uuid::new_v4();
            // Always create owned tabs INACTIVE (never steal foreground).
            let reply = bridge
                .execute(ExternalTabCommand::OpenOwnedTab {
                    local_id,
                    url: normalized.clone(),
                    access,
                })
                .await?;
            let (final_url, final_origin, title) = match reply {
                ExternalTabReply::OwnedTabOpened { url, origin, title } => (url, origin, title),
                ExternalTabReply::Denied { code, message } => {
                    return Err(map_ext_denied_fault("tab_open", code, &message));
                }
                _ => return Err(Fault::new(Code::Unavailable, "chrome_extension_bad_reply")),
            };
            let post_check = {
                let entry = entry_ref.lock().await;
                if let Err(err) = entry.check(Some(expected_instance_id)) {
                    Err(err)
                } else {
                    match entry.remote_readiness() {
                        ChromeRemoteReadiness::Ready => entry
                            .external_caps
                            .check_url_allowed(&final_url)
                            .and_then(|(_, checked_origin)| {
                                if checked_origin == final_origin {
                                    Ok(())
                                } else {
                                    Err(Fault::new(
                                        Code::PermissionDenied,
                                        "chrome_forbidden_url_origin",
                                    ))
                                }
                            }),
                        ChromeRemoteReadiness::Unsupported => Err(Fault::new(
                            Code::Unsupported,
                            "chrome_remote_auth_unsupported",
                        )),
                        ChromeRemoteReadiness::Offline | ChromeRemoteReadiness::Unpaired => {
                            Err(Fault::new(Code::Offline, "chrome_extension_offline"))
                        }
                        ChromeRemoteReadiness::LocalSetupRequired => {
                            Err(Fault::new(Code::PermissionDenied, "local_setup_required"))
                        }
                        ChromeRemoteReadiness::ManualOnly => Err(Fault::new(
                            Code::PermissionDenied,
                            "chrome_remote_opt_in_required",
                        )),
                        ChromeRemoteReadiness::UpgradeRequired => Err(Fault::new(
                            Code::Unsupported,
                            "chrome_extension_upgrade_required",
                        )),
                    }
                }
            };
            if let Err(err) = post_check {
                let _ = bridge
                    .execute(ExternalTabCommand::CloseOwnedTab { local_id })
                    .await;
                return Err(err);
            }
            let mut entry = entry_ref.lock().await;
            entry.check(Some(expected_instance_id))?;
            let tab_id = Uuid::new_v4().to_string();
            let handle = ChromeTabHandle {
                chrome_id: chrome_id.to_owned(),
                instance_id: expected_instance_id.to_owned(),
                tab_id: tab_id.clone(),
            };
            entry.tabs.insert(
                local_id,
                ChromeSharedTab {
                    handle: handle.clone(),
                    origin: final_origin.clone(),
                    access,
                    tab_ownership: ChromeTabOwnership::Owned,
                },
            );
            // Bounded owned-tab retention: 15 minutes unless closed or revoked earlier.
            entry.owned_expiries.insert(
                local_id,
                Utc::now().timestamp_millis() + crate::auth::OWNED_TAB_TTL_MS,
            );
            entry
                .control
                .native_to_opaque
                .insert(local_id.to_string(), tab_id.clone());
            entry.control.tabs.insert(
                tab_id.clone(),
                crate::control::TabState::new(
                    local_id.to_string(),
                    final_url.clone(),
                    final_origin.clone(),
                    title.clone(),
                ),
            );
            entry.control.push_event(
                chrome_id,
                expected_instance_id,
                Some(tab_id),
                ChromeEventKind::TabUpdated,
                Some(1),
                Some("owned_background_tab_opened".into()),
            );
            return Ok(ChromeTabView {
                handle,
                url: final_url,
                origin: final_origin,
                title,
                active: false,
                access,
                tab_ownership: ChromeTabOwnership::Owned,
                document_epoch: 1,
                lease: None,
                viewport: None,
            });
        }

        let cdp = cdp_opt.ok_or_else(|| Fault::new(Code::Offline, "chrome_instance_offline"))?;
        let info = CdpDriver::new(cdp).open_tab(&normalized).await?;
        let mut entry = entry_ref.lock().await;
        entry.check(Some(expected_instance_id))?;
        let opaque_id = entry.control.ensure_managed_tab(
            &info.native_id,
            info.url.clone(),
            info.origin.clone(),
            info.title.clone(),
        );
        if activate {
            entry.control.active_tab_id = Some(opaque_id.clone());
            entry
                .control
                .stop_other_tab_streams(&opaque_id, chrome_id, expected_instance_id);
        }
        let document_epoch = entry
            .control
            .tabs
            .get(&opaque_id)
            .map(|s| s.document_epoch)
            .unwrap_or(1);
        entry.control.push_event(
            chrome_id,
            expected_instance_id,
            Some(opaque_id.clone()),
            ChromeEventKind::TabUpdated,
            Some(document_epoch),
            Some("tab_opened".into()),
        );
        Ok(ChromeTabView {
            handle: ChromeTabHandle {
                chrome_id: chrome_id.to_owned(),
                instance_id: expected_instance_id.to_owned(),
                tab_id: opaque_id,
            },
            url: info.url,
            origin: info.origin,
            title: info.title,
            active: activate || info.active,
            access: ChromeTabAccess::Interactive,
            tab_ownership: ChromeTabOwnership::Manual,
            document_epoch,
            lease: None,
            viewport: None,
        })
    }

    pub async fn tab_close(
        &self,
        chrome_id: &str,
        expected_instance_id: &str,
        tab_id: &str,
        lease_id: &str,
        lease_generation: u64,
        request_id: Option<&str>,
    ) -> Result<bool> {
        let (target, lock) = self
            .resolve_tab(chrome_id, expected_instance_id, tab_id, true)
            .await?;
        let _guard = lock.lock().await;
        let entry_ref = self.lookup(chrome_id).await?;
        {
            let mut entry = entry_ref.lock().await;
            entry.check(Some(expected_instance_id))?;
            let state = entry
                .control
                .tabs
                .get_mut(tab_id)
                .ok_or_else(|| Fault::new(Code::NotFound, "chrome_tab_not_found"))?;
            state.validate_lease(lease_id, lease_generation)?;
            if state.begin_request(request_id)?.is_some() {
                return Ok(true);
            }
        }
        let closed = match target {
            TabTarget::Managed { cdp, native_id } => {
                CdpDriver::new(cdp).close_tab(&native_id).await?
            }
            TabTarget::External {
                bridge, local_id, ..
            } => {
                let is_owned = {
                    let entry = entry_ref.lock().await;
                    entry
                        .tabs
                        .get(&local_id)
                        .is_some_and(|t| t.tab_ownership == ChromeTabOwnership::Owned)
                };
                if !is_owned {
                    // Legacy manual user-shared tabs are never closed by Agent (#5308/#5309).
                    return Err(Fault::new(
                        Code::Unsupported,
                        "chrome_external_tab_close_unsupported",
                    ));
                }
                let ok = match bridge
                    .execute(ExternalTabCommand::CloseOwnedTab { local_id })
                    .await?
                {
                    ExternalTabReply::OwnedTabClosed { closed } => closed,
                    ExternalTabReply::Denied { code, message } => {
                        return Err(map_ext_denied_fault("tab_close", code, &message));
                    }
                    _ => return Err(Fault::new(Code::Unavailable, "chrome_extension_bad_reply")),
                };
                let mut entry = entry_ref.lock().await;
                entry.tabs.remove(&local_id);
                entry.owned_expiries.remove(&local_id);
                ok
            }
        };
        let mut entry = entry_ref.lock().await;
        if let Some(mut state) = entry.control.tabs.remove(tab_id) {
            state.revoke_lease_and_stream("tab_closed");
            entry.control.native_to_opaque.remove(&state.native_id);
        }
        if entry.control.active_tab_id.as_deref() == Some(tab_id) {
            entry.control.active_tab_id = None;
        }
        entry.control.push_event(
            chrome_id,
            expected_instance_id,
            Some(tab_id.to_owned()),
            ChromeEventKind::TabRemoved,
            None,
            Some("tab_closed".into()),
        );
        Ok(closed)
    }

    pub async fn tab_activate(
        &self,
        chrome_id: &str,
        expected_instance_id: &str,
        tab_id: &str,
    ) -> Result<ChromeTabView> {
        let (target, _lock) = self
            .resolve_tab(chrome_id, expected_instance_id, tab_id, false)
            .await?;
        let entry_ref = self.lookup(chrome_id).await?;
        match target {
            TabTarget::Managed { cdp, native_id } => {
                CdpDriver::new(cdp).activate_tab(&native_id).await?;
            }
            TabTarget::External {
                bridge, local_id, ..
            } => match bridge
                .execute(ExternalTabCommand::TabActivate { local_id })
                .await?
            {
                ExternalTabReply::TabActivated { url, origin, title } => {
                    let mut entry = entry_ref.lock().await;
                    if let Some(state) = entry.control.tabs.get_mut(tab_id) {
                        state.url = url;
                        state.origin = origin;
                        state.title = title;
                    }
                }
                ExternalTabReply::Denied { code, message } => {
                    return Err(map_ext_denied_fault("tab_activate", code, &message));
                }
                _ => return Err(Fault::new(Code::Unavailable, "chrome_extension_bad_reply")),
            },
        }
        let mut entry = entry_ref.lock().await;
        entry.check(Some(expected_instance_id))?;
        entry.control.active_tab_id = Some(tab_id.to_owned());
        entry
            .control
            .stop_other_tab_streams(tab_id, chrome_id, expected_instance_id);
        let (access, tab_ownership) = entry
            .tabs
            .values()
            .find(|t| t.handle.tab_id == tab_id)
            .map(|t| (t.access, t.tab_ownership))
            .unwrap_or((ChromeTabAccess::Interactive, ChromeTabOwnership::Manual));
        let state = entry
            .control
            .tabs
            .get_mut(tab_id)
            .ok_or_else(|| Fault::new(Code::NotFound, "chrome_tab_not_found"))?;
        Ok(ChromeTabView {
            handle: ChromeTabHandle {
                chrome_id: chrome_id.to_owned(),
                instance_id: expected_instance_id.to_owned(),
                tab_id: tab_id.to_owned(),
            },
            url: state.url.clone(),
            origin: state.origin.clone(),
            title: state.title.clone(),
            active: true,
            access,
            tab_ownership,
            document_epoch: state.document_epoch,
            lease: state.active_lease(),
            viewport: state.viewport,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_tab_mutation<F, Fut>(
        &self,
        chrome_id: &str,
        expected_instance_id: &str,
        tab_id: &str,
        expected_document_epoch: u64,
        lease_id: &str,
        lease_generation: u64,
        request_id: Option<&str>,
        target_selector: Option<&ChromeActionTarget>,
        run: F,
    ) -> Result<ChromeActionReceipt>
    where
        F: FnOnce(TabTarget, Option<i64>, Option<(f64, f64)>) -> Fut,
        Fut: std::future::Future<Output = Result<AdapterActionOutcome>>,
    {
        let (target, lock) = self
            .resolve_tab(chrome_id, expected_instance_id, tab_id, true)
            .await?;
        let _guard = lock.lock().await;
        let entry_ref = self.lookup(chrome_id).await?;
        let (backend_node_id, fallback_point) = {
            let mut entry = entry_ref.lock().await;
            entry.check(Some(expected_instance_id))?;
            let state = entry
                .control
                .tabs
                .get_mut(tab_id)
                .ok_or_else(|| Fault::new(Code::NotFound, "chrome_tab_not_found"))?;
            state.validate_lease(lease_id, lease_generation)?;
            if let Some(dup) = state.begin_request(request_id)? {
                return Ok(dup);
            }
            if expected_document_epoch != state.document_epoch {
                state.finish_request_failed(request_id);
                return Err(Fault::new(Code::Stale, "chrome_document_epoch_changed"));
            }
            if let Some(sel) = target_selector {
                match state.resolve_target(expected_document_epoch, sel) {
                    Ok(resolved) => resolved,
                    Err(err) => {
                        state.finish_request_failed(request_id);
                        return Err(err);
                    }
                }
            } else {
                (None, None)
            }
        };

        let expected_ext_target = match &target {
            TabTarget::External {
                local_id,
                origin,
                ownership,
                ..
            } => Some((*local_id, origin.clone(), *ownership)),
            TabTarget::Managed { .. } => None,
        };

        let outcome = match run(target, backend_node_id, fallback_point).await {
            Ok(outcome) => outcome,
            Err(err) => {
                let mut entry = entry_ref.lock().await;
                if err.message == "chrome_domain_not_allowed" {
                    if let Some((local_id, _, ChromeTabOwnership::Owned)) = &expected_ext_target {
                        entry.tabs.remove(local_id);
                        entry.owned_expiries.remove(local_id);
                    }
                    if let Some(mut state) = entry.control.tabs.remove(tab_id) {
                        state.revoke_lease_and_stream("chrome_domain_not_allowed");
                        entry.control.native_to_opaque.remove(&state.native_id);
                    }
                    entry.control.push_event(
                        chrome_id,
                        expected_instance_id,
                        Some(tab_id.to_owned()),
                        ChromeEventKind::AccessRevoked,
                        None,
                        Some("chrome_domain_not_allowed".into()),
                    );
                    return Err(err);
                }
                if let Some(state) = entry.control.tabs.get_mut(tab_id) {
                    if err.message == "chrome_extension_command_timeout" {
                        // Uncertain side-effect: never replay under the same request_id.
                        state.finish_request_indeterminate(request_id);
                    } else {
                        state.finish_request_failed(request_id);
                    }
                }
                return Err(err);
            }
        };

        let mut entry = entry_ref.lock().await;
        entry.check(Some(expected_instance_id))?;
        if let Some((local_id, allowed, ownership)) = expected_ext_target {
            if ownership == ChromeTabOwnership::Owned {
                if let Err(err) = entry.external_caps.check_url_allowed(&outcome.url) {
                    entry.tabs.remove(&local_id);
                    entry.owned_expiries.remove(&local_id);
                    if let Some(mut state) = entry.control.tabs.remove(tab_id) {
                        state.revoke_lease_and_stream(err.message);
                        entry.control.native_to_opaque.remove(&state.native_id);
                    }
                    entry.control.push_event(
                        chrome_id,
                        expected_instance_id,
                        Some(tab_id.to_owned()),
                        ChromeEventKind::AccessRevoked,
                        None,
                        Some(err.message.into()),
                    );
                    return Err(err);
                }
                if let Some(shared) = entry.tabs.get_mut(&local_id) {
                    shared.origin = outcome.origin.clone();
                }
            } else if outcome.origin != allowed {
                let state = entry
                    .control
                    .tabs
                    .get_mut(tab_id)
                    .ok_or_else(|| Fault::new(Code::NotFound, "chrome_tab_not_found"))?;
                if outcome.navigated || state.url != outcome.url || state.origin != outcome.origin {
                    state.bump_document_epoch(outcome.url.clone(), outcome.origin.clone());
                }
                state.revoke_lease_and_stream("origin_changed_outside_scope");
                state.finish_request_failed(request_id);
                let epoch = state.document_epoch;
                entry.control.push_event(
                    chrome_id,
                    expected_instance_id,
                    Some(tab_id.to_owned()),
                    ChromeEventKind::AccessRevoked,
                    Some(epoch),
                    Some("origin_changed_outside_scope".into()),
                );
                return Err(Fault::new(
                    Code::PermissionDenied,
                    "chrome_origin_changed_outside_scope",
                ));
            }
        }
        let state = entry
            .control
            .tabs
            .get_mut(tab_id)
            .ok_or_else(|| Fault::new(Code::NotFound, "chrome_tab_not_found"))?;
        if outcome.navigated || state.url != outcome.url || state.origin != outcome.origin {
            state.bump_document_epoch(outcome.url.clone(), outcome.origin.clone());
        }
        let epoch = state.document_epoch;
        let receipt = ChromeActionReceipt {
            handle: ChromeTabHandle {
                chrome_id: chrome_id.to_owned(),
                instance_id: expected_instance_id.to_owned(),
                tab_id: tab_id.to_owned(),
            },
            document_epoch: epoch,
            url: outcome.url,
            origin: outcome.origin,
            deduplicated: false,
        };
        state.finish_request_ok(request_id, &receipt);
        entry.control.push_event(
            chrome_id,
            expected_instance_id,
            Some(tab_id.to_owned()),
            ChromeEventKind::TabUpdated,
            Some(epoch),
            None,
        );
        Ok(receipt)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn navigate(
        &self,
        chrome_id: &str,
        expected_instance_id: &str,
        tab_id: &str,
        expected_document_epoch: u64,
        lease_id: &str,
        lease_generation: u64,
        url: &str,
        request_id: Option<&str>,
    ) -> Result<ChromeActionReceipt> {
        let (normalized, target_origin) = validate_navigable_url(url)?;
        // Pre-flight allowlist / scheme check for external tabs before touching the bridge.
        {
            let entry_ref = self.lookup(chrome_id).await?;
            let entry = entry_ref.lock().await;
            if entry.attachment.is_some() {
                if let Some((_, shared)) = entry
                    .tabs
                    .iter()
                    .find(|(_, tab)| tab.handle.tab_id == tab_id)
                {
                    if shared.tab_ownership == ChromeTabOwnership::Owned {
                        entry.external_caps.check_url_allowed(&normalized)?;
                    } else if target_origin != shared.origin {
                        return Err(Fault::new(
                            Code::PermissionDenied,
                            "chrome_navigation_outside_authorized_origin",
                        ));
                    }
                }
            }
        }
        self.execute_tab_mutation(
            chrome_id,
            expected_instance_id,
            tab_id,
            expected_document_epoch,
            lease_id,
            lease_generation,
            request_id,
            None,
            |target, _, _| async move {
                match target {
                    TabTarget::Managed { cdp, native_id } => {
                        CdpDriver::new(cdp).navigate(&native_id, &normalized).await
                    }
                    TabTarget::External {
                        bridge,
                        local_id,
                        origin,
                        ownership,
                    } => {
                        if ownership == ChromeTabOwnership::Manual && target_origin != origin {
                            return Err(Fault::new(
                                Code::PermissionDenied,
                                "chrome_navigation_outside_authorized_origin",
                            ));
                        }
                        map_ext_action(
                            bridge
                                .execute(ExternalTabCommand::Navigate {
                                    local_id,
                                    url: normalized,
                                })
                                .await?,
                        )
                    }
                }
            },
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn reload(
        &self,
        chrome_id: &str,
        expected_instance_id: &str,
        tab_id: &str,
        expected_document_epoch: u64,
        lease_id: &str,
        lease_generation: u64,
        ignore_cache: bool,
        request_id: Option<&str>,
    ) -> Result<ChromeActionReceipt> {
        self.execute_tab_mutation(
            chrome_id,
            expected_instance_id,
            tab_id,
            expected_document_epoch,
            lease_id,
            lease_generation,
            request_id,
            None,
            |target, _, _| async move {
                match target {
                    TabTarget::Managed { cdp, native_id } => {
                        CdpDriver::new(cdp).reload(&native_id, ignore_cache).await
                    }
                    TabTarget::External {
                        bridge, local_id, ..
                    } => map_ext_action(
                        bridge
                            .execute(ExternalTabCommand::Reload {
                                local_id,
                                ignore_cache,
                            })
                            .await?,
                    ),
                }
            },
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn back(
        &self,
        chrome_id: &str,
        expected_instance_id: &str,
        tab_id: &str,
        expected_document_epoch: u64,
        lease_id: &str,
        lease_generation: u64,
        request_id: Option<&str>,
    ) -> Result<ChromeActionReceipt> {
        self.execute_tab_mutation(
            chrome_id,
            expected_instance_id,
            tab_id,
            expected_document_epoch,
            lease_id,
            lease_generation,
            request_id,
            None,
            |target, _, _| async move {
                match target {
                    TabTarget::Managed { cdp, native_id } => {
                        CdpDriver::new(cdp).history_step(&native_id, -1).await
                    }
                    TabTarget::External {
                        bridge, local_id, ..
                    } => map_ext_action(
                        bridge
                            .execute(ExternalTabCommand::Back { local_id })
                            .await?,
                    ),
                }
            },
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn forward(
        &self,
        chrome_id: &str,
        expected_instance_id: &str,
        tab_id: &str,
        expected_document_epoch: u64,
        lease_id: &str,
        lease_generation: u64,
        request_id: Option<&str>,
    ) -> Result<ChromeActionReceipt> {
        self.execute_tab_mutation(
            chrome_id,
            expected_instance_id,
            tab_id,
            expected_document_epoch,
            lease_id,
            lease_generation,
            request_id,
            None,
            |target, _, _| async move {
                match target {
                    TabTarget::Managed { cdp, native_id } => {
                        CdpDriver::new(cdp).history_step(&native_id, 1).await
                    }
                    TabTarget::External {
                        bridge, local_id, ..
                    } => map_ext_action(
                        bridge
                            .execute(ExternalTabCommand::Forward { local_id })
                            .await?,
                    ),
                }
            },
        )
        .await
    }

    pub async fn snapshot(
        &self,
        chrome_id: &str,
        expected_instance_id: &str,
        tab_id: &str,
        max_elements: Option<u32>,
        max_text_bytes: Option<u32>,
    ) -> Result<ChromeSnapshotView> {
        let max_el = max_elements
            .map(|n| (n as usize).clamp(1, MAX_SNAPSHOT_ELEMENTS))
            .unwrap_or(DEFAULT_SNAPSHOT_ELEMENTS);
        let max_txt = max_text_bytes
            .map(|n| (n as usize).clamp(64, MAX_SNAPSHOT_TEXT_BYTES))
            .unwrap_or(DEFAULT_SNAPSHOT_TEXT_BYTES);
        let (target, _) = self
            .resolve_tab(chrome_id, expected_instance_id, tab_id, false)
            .await?;
        let snap: AdapterSnapshot = match target {
            TabTarget::Managed { cdp, native_id } => {
                CdpDriver::new(cdp)
                    .snapshot(&native_id, max_el, max_txt)
                    .await?
            }
            TabTarget::External {
                bridge, local_id, ..
            } => match bridge
                .execute(ExternalTabCommand::Snapshot {
                    local_id,
                    max_elements: u32::try_from(max_el).unwrap_or(u32::MAX),
                    max_text_bytes: u32::try_from(max_txt).unwrap_or(u32::MAX),
                })
                .await?
            {
                ExternalTabReply::Snapshot(s) => s,
                ExternalTabReply::Denied { code, message } => {
                    return Err(map_ext_denied_fault("snapshot", code, &message));
                }
                _ => return Err(Fault::new(Code::Unavailable, "chrome_extension_bad_reply")),
            },
        };
        let entry_ref = self.lookup(chrome_id).await?;
        let mut entry = entry_ref.lock().await;
        entry.check(Some(expected_instance_id))?;
        let state = entry
            .control
            .tabs
            .get_mut(tab_id)
            .ok_or_else(|| Fault::new(Code::NotFound, "chrome_tab_not_found"))?;
        if state.url != snap.url || state.origin != snap.origin {
            state.bump_document_epoch(snap.url.clone(), snap.origin.clone());
        }
        state.title = snap.title.clone();
        state.viewport = snap.viewport;
        let snapshot_id = Uuid::new_v4().to_string();
        let mut refs = HashMap::with_capacity(snap.elements.len());
        for el in &snap.elements {
            refs.insert(
                el.ref_id.clone(),
                ResolvedElementRef {
                    backend_node_id: snap.backend_node_ids.get(&el.ref_id).copied(),
                    frame_id: el.frame_id.clone(),
                    bounds: el.bounds,
                    disabled: el.disabled,
                },
            );
        }
        state.store_snapshot(snapshot_id.clone(), refs);
        Ok(ChromeSnapshotView {
            handle: ChromeTabHandle {
                chrome_id: chrome_id.to_owned(),
                instance_id: expected_instance_id.to_owned(),
                tab_id: tab_id.to_owned(),
            },
            snapshot_id,
            document_epoch: state.document_epoch,
            url: snap.url,
            origin: snap.origin,
            title: snap.title,
            viewport: snap.viewport,
            elements: snap.elements,
            readable_text: snap.readable_text,
            truncated: snap.truncated,
            effective_max_elements: u32::try_from(max_el).ok(),
            effective_max_text_bytes: u32::try_from(max_txt).ok(),
            truncation_reason: snap.truncated.then(|| {
                snap.truncation_reason
                    .unwrap_or_else(|| "adapter_limit".into())
            }),
        })
    }

    pub async fn screenshot(
        &self,
        chrome_id: &str,
        expected_instance_id: &str,
        tab_id: &str,
        full_page: bool,
    ) -> Result<ChromeScreenshotView> {
        let (target, binding) = self
            .resolve_tab(chrome_id, expected_instance_id, tab_id, false)
            .await?;
        let entry_ref = self.lookup(chrome_id).await?;
        let epoch = {
            let mut entry = entry_ref.lock().await;
            entry.check(Some(expected_instance_id))?;
            let state = entry
                .control
                .tabs
                .get_mut(tab_id)
                .filter(|state| Arc::ptr_eq(&binding, &state.mutation_lock))
                .ok_or_else(|| Fault::new(Code::Stale, "chrome_tab_binding_changed"))?;
            if state
                .last_screenshot
                .is_some_and(|t| t.elapsed() < EXTENSION_REFRESH_INTERVAL)
            {
                return Err(Fault::new(
                    Code::QuotaExceeded,
                    "chrome_screenshot_rate_limit",
                ));
            }
            state.last_screenshot = Some(std::time::Instant::now());
            state.document_epoch
        };
        let managed = matches!(&target, TabTarget::Managed { .. });
        let shot: AdapterScreenshot = match target {
            TabTarget::Managed { cdp, native_id } => {
                CdpDriver::new(cdp)
                    .screenshot(&native_id, full_page)
                    .await?
            }
            TabTarget::External {
                bridge, local_id, ..
            } => match bridge
                .execute(ExternalTabCommand::Screenshot {
                    local_id,
                    full_page,
                })
                .await?
            {
                ExternalTabReply::Screenshot(s) => s,
                ExternalTabReply::Denied { code, message } => {
                    return Err(map_ext_denied_fault("screenshot", code, &message));
                }
                _ => return Err(Fault::new(Code::Unavailable, "chrome_extension_bad_reply")),
            },
        };
        if shot.byte_length > MAX_SCREENSHOT_BYTES as u64 {
            return Err(Fault::new(
                Code::QuotaExceeded,
                "chrome_screenshot_exceeds_budget",
            ));
        }
        let mut entry = entry_ref.lock().await;
        entry.check(Some(expected_instance_id))?;
        let state = entry
            .control
            .tabs
            .get_mut(tab_id)
            .ok_or_else(|| Fault::new(Code::NotFound, "chrome_tab_not_found"))?;
        if state.document_epoch != epoch
            || !Arc::ptr_eq(&binding, &state.mutation_lock)
            || (managed && state.url != shot.url)
            || state.origin != shot.origin
        {
            return Err(Fault::new(
                Code::Stale,
                "chrome_screenshot_document_changed",
            ));
        }
        state.viewport = shot.viewport;
        Ok(ChromeScreenshotView {
            handle: ChromeTabHandle {
                chrome_id: chrome_id.to_owned(),
                instance_id: expected_instance_id.to_owned(),
                tab_id: tab_id.to_owned(),
            },
            document_epoch: state.document_epoch,
            url: shot.url,
            origin: shot.origin,
            mime_type: shot.mime_type,
            width_px: shot.width_px,
            height_px: shot.height_px,
            byte_length: shot.byte_length,
            viewport: shot.viewport,
            image_b64: shot.image_b64,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn click(
        &self,
        chrome_id: &str,
        expected_instance_id: &str,
        tab_id: &str,
        expected_document_epoch: u64,
        lease_id: &str,
        lease_generation: u64,
        target: &ChromeActionTarget,
        button: Option<&str>,
        click_count: Option<u8>,
        request_id: Option<&str>,
    ) -> Result<ChromeActionReceipt> {
        let btn = button.unwrap_or("left");
        if !matches!(btn, "left" | "middle" | "right") {
            return Err(Fault::new(Code::InvalidRequest, "chrome_invalid_button"));
        }
        let count = click_count.unwrap_or(1).clamp(1, 3);
        let btn_owned = btn.to_owned();
        self.execute_tab_mutation(
            chrome_id,
            expected_instance_id,
            tab_id,
            expected_document_epoch,
            lease_id,
            lease_generation,
            request_id,
            Some(target),
            |tab_target, backend_node_id, fallback_point| async move {
                match tab_target {
                    TabTarget::Managed { cdp, native_id } => {
                        CdpDriver::new(cdp)
                            .click(
                                &native_id,
                                backend_node_id,
                                fallback_point,
                                &btn_owned,
                                count,
                            )
                            .await
                    }
                    TabTarget::External {
                        bridge, local_id, ..
                    } => {
                        if backend_node_id.is_none() && fallback_point.is_none() {
                            return Err(Fault::new(Code::Stale, "chrome_element_bounds_missing"));
                        }
                        map_ext_action(
                            bridge
                                .execute(ExternalTabCommand::Click {
                                    local_id,
                                    backend_node_id,
                                    x: fallback_point.map(|p| p.0),
                                    y: fallback_point.map(|p| p.1),
                                    button: btn_owned,
                                    click_count: count,
                                })
                                .await?,
                        )
                    }
                }
            },
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn type_text(
        &self,
        chrome_id: &str,
        expected_instance_id: &str,
        tab_id: &str,
        expected_document_epoch: u64,
        lease_id: &str,
        lease_generation: u64,
        target: Option<&ChromeActionTarget>,
        text: &str,
        clear: bool,
        submit: bool,
        request_id: Option<&str>,
    ) -> Result<ChromeActionReceipt> {
        if (text.is_empty() && !clear) || text.len() > MAX_TYPE_TEXT_LEN {
            return Err(Fault::new(
                Code::InvalidRequest,
                "chrome_invalid_text_length",
            ));
        }
        let text_owned = text.to_owned();
        self.execute_tab_mutation(
            chrome_id,
            expected_instance_id,
            tab_id,
            expected_document_epoch,
            lease_id,
            lease_generation,
            request_id,
            target,
            |tab_target, backend_node_id, fallback_point| async move {
                match tab_target {
                    TabTarget::Managed { cdp, native_id } => {
                        CdpDriver::new(cdp)
                            .type_text(
                                &native_id,
                                backend_node_id,
                                fallback_point,
                                &text_owned,
                                clear,
                                submit,
                            )
                            .await
                    }
                    TabTarget::External {
                        bridge, local_id, ..
                    } => map_ext_action(
                        bridge
                            .execute(ExternalTabCommand::Type {
                                local_id,
                                backend_node_id,
                                x: fallback_point.map(|p| p.0),
                                y: fallback_point.map(|p| p.1),
                                text: text_owned,
                                clear,
                                submit,
                            })
                            .await?,
                    ),
                }
            },
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn select_option(
        &self,
        chrome_id: &str,
        expected_instance_id: &str,
        tab_id: &str,
        expected_document_epoch: u64,
        lease_id: &str,
        lease_generation: u64,
        target: &ChromeActionTarget,
        value: Option<&str>,
        label: Option<&str>,
        index: Option<u32>,
        request_id: Option<&str>,
    ) -> Result<(ChromeActionReceipt, ChromeSelectedOption)> {
        let match_count = usize::from(value.is_some())
            + usize::from(label.is_some())
            + usize::from(index.is_some());
        if match_count == 0 {
            return Err(Fault::new(
                Code::InvalidRequest,
                "chrome_select_option_matcher_required",
            ));
        }
        if match_count > 1 {
            return Err(Fault::new(
                Code::InvalidRequest,
                "chrome_select_option_matcher_conflict",
            ));
        }
        if target.snapshot_id.is_none()
            || target.element_ref.is_none()
            || target.coordinate.is_some()
        {
            return Err(Fault::new(
                Code::InvalidRequest,
                "chrome_select_option_requires_element_ref",
            ));
        }

        let (tab_target, lock) = self
            .resolve_tab(chrome_id, expected_instance_id, tab_id, true)
            .await?;
        let _guard = lock.lock().await;
        let entry_ref = self.lookup(chrome_id).await?;
        let backend_node_id = {
            let mut entry = entry_ref.lock().await;
            entry.check(Some(expected_instance_id))?;
            let state = entry
                .control
                .tabs
                .get_mut(tab_id)
                .ok_or_else(|| Fault::new(Code::NotFound, "chrome_tab_not_found"))?;
            state.validate_lease(lease_id, lease_generation)?;
            if let Some((dup, saved_selected)) = state.begin_request_with_selection(request_id)? {
                let selected = saved_selected
                    .ok_or_else(|| Fault::new(Code::Conflict, "chrome_request_id_reused"))?;
                return Ok((dup, selected));
            }
            if expected_document_epoch != state.document_epoch {
                state.finish_request_failed(request_id);
                return Err(Fault::new(Code::Stale, "chrome_document_epoch_changed"));
            }
            match state.resolve_target(expected_document_epoch, target) {
                Ok((Some(bid), _)) => bid,
                Ok((None, _)) => {
                    state.finish_request_failed(request_id);
                    return Err(Fault::new(Code::Stale, "chrome_element_ref_stale"));
                }
                Err(err) => {
                    state.finish_request_failed(request_id);
                    return Err(err);
                }
            }
        };

        let expected_ext_target = match &tab_target {
            TabTarget::External {
                local_id,
                origin,
                ownership,
                ..
            } => Some((*local_id, origin.clone(), *ownership)),
            TabTarget::Managed { .. } => None,
        };

        let (matcher_kind, matcher_value) = if let Some(v) = value {
            ("value", json!(v))
        } else if let Some(l) = label {
            ("label", json!(l))
        } else {
            ("index", json!(index.unwrap_or(0)))
        };

        let exec_res = match tab_target {
            TabTarget::Managed { cdp, native_id } => {
                CdpDriver::new(cdp)
                    .select_option(&native_id, backend_node_id, matcher_kind, matcher_value)
                    .await
            }
            TabTarget::External {
                bridge, local_id, ..
            } => match bridge
                .execute(ExternalTabCommand::SelectOption {
                    local_id,
                    backend_node_id,
                    value: value.map(str::to_owned),
                    label: label.map(str::to_owned),
                    index,
                })
                .await
            {
                Ok(ExternalTabReply::SelectOption { outcome, selected }) => Ok((outcome, selected)),
                Ok(ExternalTabReply::Denied { code, message }) => {
                    Err(map_ext_denied_fault("select_option", code, &message))
                }
                Ok(_) => Err(Fault::new(Code::Unavailable, "chrome_extension_bad_reply")),
                Err(err) => Err(err),
            },
        };

        let (outcome, selected) = match exec_res {
            Ok(pair) => pair,
            Err(err) => {
                let mut entry = entry_ref.lock().await;
                if err.message == "chrome_domain_not_allowed" {
                    if let Some((local_id, _, ChromeTabOwnership::Owned)) = &expected_ext_target {
                        entry.tabs.remove(local_id);
                        entry.owned_expiries.remove(local_id);
                    }
                    if let Some(mut state) = entry.control.tabs.remove(tab_id) {
                        state.revoke_lease_and_stream("chrome_domain_not_allowed");
                        entry.control.native_to_opaque.remove(&state.native_id);
                    }
                    entry.control.push_event(
                        chrome_id,
                        expected_instance_id,
                        Some(tab_id.to_owned()),
                        ChromeEventKind::AccessRevoked,
                        None,
                        Some("chrome_domain_not_allowed".into()),
                    );
                    return Err(err);
                }
                if let Some(state) = entry.control.tabs.get_mut(tab_id) {
                    if err.message == "chrome_extension_command_timeout" {
                        state.finish_request_indeterminate(request_id);
                    } else {
                        state.finish_request_failed(request_id);
                    }
                }
                return Err(err);
            }
        };

        let mut entry = entry_ref.lock().await;
        entry.check(Some(expected_instance_id))?;
        if let Some((local_id, allowed, ownership)) = expected_ext_target {
            if ownership == ChromeTabOwnership::Owned {
                if let Err(err) = entry.external_caps.check_url_allowed(&outcome.url) {
                    entry.tabs.remove(&local_id);
                    entry.owned_expiries.remove(&local_id);
                    if let Some(mut state) = entry.control.tabs.remove(tab_id) {
                        state.revoke_lease_and_stream(err.message);
                        entry.control.native_to_opaque.remove(&state.native_id);
                    }
                    entry.control.push_event(
                        chrome_id,
                        expected_instance_id,
                        Some(tab_id.to_owned()),
                        ChromeEventKind::AccessRevoked,
                        None,
                        Some(err.message.into()),
                    );
                    return Err(err);
                }
                if let Some(shared) = entry.tabs.get_mut(&local_id) {
                    shared.origin = outcome.origin.clone();
                }
            } else if outcome.origin != allowed {
                let state = entry
                    .control
                    .tabs
                    .get_mut(tab_id)
                    .ok_or_else(|| Fault::new(Code::NotFound, "chrome_tab_not_found"))?;
                if outcome.navigated || state.url != outcome.url || state.origin != outcome.origin {
                    state.bump_document_epoch(outcome.url.clone(), outcome.origin.clone());
                }
                state.revoke_lease_and_stream("origin_changed_outside_scope");
                state.finish_request_failed(request_id);
                let epoch = state.document_epoch;
                entry.control.push_event(
                    chrome_id,
                    expected_instance_id,
                    Some(tab_id.to_owned()),
                    ChromeEventKind::AccessRevoked,
                    Some(epoch),
                    Some("origin_changed_outside_scope".into()),
                );
                return Err(Fault::new(
                    Code::PermissionDenied,
                    "chrome_origin_changed_outside_scope",
                ));
            }
        }
        let state = entry
            .control
            .tabs
            .get_mut(tab_id)
            .ok_or_else(|| Fault::new(Code::NotFound, "chrome_tab_not_found"))?;
        if outcome.navigated || state.url != outcome.url || state.origin != outcome.origin {
            state.bump_document_epoch(outcome.url.clone(), outcome.origin.clone());
        }
        let epoch = state.document_epoch;
        let receipt = ChromeActionReceipt {
            handle: ChromeTabHandle {
                chrome_id: chrome_id.to_owned(),
                instance_id: expected_instance_id.to_owned(),
                tab_id: tab_id.to_owned(),
            },
            document_epoch: epoch,
            url: outcome.url,
            origin: outcome.origin,
            deduplicated: false,
        };
        state.finish_request_ok_with_selection(request_id, &receipt, Some(selected.clone()));
        entry.control.push_event(
            chrome_id,
            expected_instance_id,
            Some(tab_id.to_owned()),
            ChromeEventKind::TabUpdated,
            Some(epoch),
            None,
        );
        Ok((receipt, selected))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn press(
        &self,
        chrome_id: &str,
        expected_instance_id: &str,
        tab_id: &str,
        expected_document_epoch: u64,
        lease_id: &str,
        lease_generation: u64,
        key: &str,
        modifiers: &[String],
        request_id: Option<&str>,
    ) -> Result<ChromeActionReceipt> {
        if key.is_empty() || key.len() > MAX_KEY_LEN || key.chars().any(char::is_control) {
            return Err(Fault::new(Code::InvalidRequest, "chrome_invalid_key"));
        }
        let key_owned = key.to_owned();
        let mods_owned = modifiers.to_vec();
        self.execute_tab_mutation(
            chrome_id,
            expected_instance_id,
            tab_id,
            expected_document_epoch,
            lease_id,
            lease_generation,
            request_id,
            None,
            |tab_target, _, _| async move {
                match tab_target {
                    TabTarget::Managed { cdp, native_id } => {
                        CdpDriver::new(cdp)
                            .press(&native_id, &key_owned, &mods_owned)
                            .await
                    }
                    TabTarget::External {
                        bridge, local_id, ..
                    } => map_ext_action(
                        bridge
                            .execute(ExternalTabCommand::Press {
                                local_id,
                                key: key_owned,
                                modifiers: mods_owned,
                            })
                            .await?,
                    ),
                }
            },
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn scroll(
        &self,
        chrome_id: &str,
        expected_instance_id: &str,
        tab_id: &str,
        expected_document_epoch: u64,
        lease_id: &str,
        lease_generation: u64,
        delta_x: f64,
        delta_y: f64,
        x: Option<f64>,
        y: Option<f64>,
        request_id: Option<&str>,
    ) -> Result<ChromeActionReceipt> {
        if !delta_x.is_finite() || !delta_y.is_finite() {
            return Err(Fault::new(
                Code::InvalidRequest,
                "chrome_invalid_scroll_delta",
            ));
        }
        let sx = x.unwrap_or(100.0);
        let sy = y.unwrap_or(100.0);
        if !sx.is_finite() || !sy.is_finite() || sx < 0.0 || sy < 0.0 {
            return Err(Fault::new(
                Code::InvalidRequest,
                "chrome_invalid_scroll_point",
            ));
        }
        self.execute_tab_mutation(
            chrome_id,
            expected_instance_id,
            tab_id,
            expected_document_epoch,
            lease_id,
            lease_generation,
            request_id,
            None,
            |tab_target, _, _| async move {
                match tab_target {
                    TabTarget::Managed { cdp, native_id } => {
                        CdpDriver::new(cdp)
                            .scroll(&native_id, sx, sy, delta_x, delta_y)
                            .await
                    }
                    TabTarget::External {
                        bridge, local_id, ..
                    } => map_ext_action(
                        bridge
                            .execute(ExternalTabCommand::Scroll {
                                local_id,
                                x: sx,
                                y: sy,
                                delta_x,
                                delta_y,
                            })
                            .await?,
                    ),
                }
            },
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn lease_acquire(
        &self,
        chrome_id: &str,
        expected_instance_id: &str,
        tab_id: &str,
        holder_id: &str,
        holder_kind: ChromeLeaseHolderKind,
        ttl_ms: Option<u64>,
        takeover: bool,
    ) -> std::result::Result<ChromeLeaseView, (Fault, Option<ChromeLeaseView>)> {
        let (_target, _) = self
            .resolve_tab(chrome_id, expected_instance_id, tab_id, true)
            .await
            .map_err(|f| (f, None))?;
        let entry_ref = self.lookup(chrome_id).await.map_err(|f| (f, None))?;
        let mut entry = entry_ref.lock().await;
        entry
            .check(Some(expected_instance_id))
            .map_err(|f| (f, None))?;
        let state = entry
            .control
            .tabs
            .get_mut(tab_id)
            .ok_or_else(|| (Fault::new(Code::NotFound, "chrome_tab_not_found"), None))?;
        let lease = state.acquire_lease(holder_id, holder_kind, ttl_ms, takeover)?;
        let epoch = state.document_epoch;
        entry.control.push_event(
            chrome_id,
            expected_instance_id,
            Some(tab_id.to_owned()),
            ChromeEventKind::LeaseChanged,
            Some(epoch),
            Some(format!("acquired:{}", lease.holder_id)),
        );
        Ok(lease)
    }

    pub async fn lease_release(
        &self,
        chrome_id: &str,
        expected_instance_id: &str,
        tab_id: &str,
        lease_id: &str,
        lease_generation: u64,
    ) -> Result<bool> {
        let entry_ref = self.lookup(chrome_id).await?;
        let mut entry = entry_ref.lock().await;
        self.refresh(&mut entry)?;
        entry.check(Some(expected_instance_id))?;
        let state = entry
            .control
            .tabs
            .get_mut(tab_id)
            .ok_or_else(|| Fault::new(Code::NotFound, "chrome_tab_not_found"))?;
        state.release_lease(lease_id, lease_generation)?;
        let epoch = state.document_epoch;
        entry.control.push_event(
            chrome_id,
            expected_instance_id,
            Some(tab_id.to_owned()),
            ChromeEventKind::LeaseChanged,
            Some(epoch),
            Some("released".into()),
        );
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn view_subscribe(
        self: &Arc<Self>,
        chrome_id: &str,
        expected_instance_id: &str,
        tab_id: &str,
        max_width: Option<u32>,
        max_height: Option<u32>,
        quality: Option<u8>,
    ) -> Result<(
        String,
        ChromeViewStreamMode,
        u64,
        Option<ChromeViewportMetrics>,
        Option<ChromeViewFrame>,
    )> {
        let (target, _) = self
            .resolve_tab(chrome_id, expected_instance_id, tab_id, false)
            .await?;
        let mode = match &target {
            TabTarget::Managed { .. } => ChromeViewStreamMode::Screencast,
            TabTarget::External { .. } => ChromeViewStreamMode::ScreenshotRefresh,
        };
        let entry_ref = self.lookup(chrome_id).await?;
        let (sub_id, started_producer, doc_epoch, viewport, existing_frame) = {
            let mut entry = entry_ref.lock().await;
            entry.check(Some(expected_instance_id))?;
            // Only the active subscribed target streams; tear down other tab streams.
            entry.control.active_tab_id = Some(tab_id.to_owned());
            entry
                .control
                .stop_other_tab_streams(tab_id, chrome_id, expected_instance_id);
            let state = entry
                .control
                .tabs
                .get_mut(tab_id)
                .ok_or_else(|| Fault::new(Code::NotFound, "chrome_tab_not_found"))?;
            let (sub_id, started, _) = state.subscribe_view(mode)?;
            let frame = state.stream.as_ref().and_then(|s| {
                s.latest_frame.clone().map(|mut f| {
                    f.subscription_id = sub_id.clone();
                    f
                })
            });
            (sub_id, started, state.document_epoch, state.viewport, frame)
        };

        if started_producer {
            let mgr = Arc::downgrade(self);
            let cid = chrome_id.to_owned();
            let iid = expected_instance_id.to_owned();
            let tid = tab_id.to_owned();
            let q = quality.unwrap_or(75).clamp(20, 95);
            let mw = max_width.unwrap_or(1280).clamp(160, 1920);
            let mh = max_height.unwrap_or(800).clamp(120, 1200);
            let task = match target {
                TabTarget::Managed { cdp, native_id } => tokio::spawn(async move {
                    run_cdp_screencast_producer(mgr, cdp, cid, iid, tid, native_id, mw, mh, q)
                        .await;
                }),
                TabTarget::External {
                    bridge, local_id, ..
                } => tokio::spawn(async move {
                    run_extension_refresh_producer(mgr, bridge, cid, iid, tid, local_id).await;
                }),
            };
            let mut entry = entry_ref.lock().await;
            if let Some(state) = entry.control.tabs.get_mut(tab_id) {
                if let Some(stream) = &mut state.stream {
                    stream.set_producer(task);
                } else {
                    task.abort();
                }
            } else {
                task.abort();
            }
        }

        Ok((sub_id, mode, doc_epoch, viewport, existing_frame))
    }

    pub async fn view_unsubscribe(
        &self,
        chrome_id: &str,
        expected_instance_id: &str,
        tab_id: &str,
        subscription_id: &str,
    ) -> Result<bool> {
        let entry_ref = self.lookup(chrome_id).await?;
        let mut entry = entry_ref.lock().await;
        self.refresh(&mut entry)?;
        entry.check(Some(expected_instance_id))?;
        let state = entry
            .control
            .tabs
            .get_mut(tab_id)
            .ok_or_else(|| Fault::new(Code::NotFound, "chrome_tab_not_found"))?;
        let stopped = state.unsubscribe_view(subscription_id)?;
        if stopped {
            entry.control.push_event(
                chrome_id,
                expected_instance_id,
                Some(tab_id.to_owned()),
                ChromeEventKind::StreamStopped,
                None,
                Some("last_subscriber_left".into()),
            );
        }
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn view_frame(
        &self,
        chrome_id: &str,
        expected_instance_id: &str,
        tab_id: &str,
        subscription_id: &str,
        after_frame_seq: Option<u64>,
        ack_frame_seq: Option<u64>,
        wait_ms: Option<u32>,
    ) -> Result<(bool, u64, Option<ChromeViewFrame>, Option<String>)> {
        let wait = Duration::from_millis(wait_ms.unwrap_or(0).min(MAX_VIEW_WAIT_MS) as u64);
        let deadline = tokio::time::Instant::now() + wait;
        let entry_ref = self.lookup(chrome_id).await?;
        loop {
            let notify = {
                let mut entry = entry_ref.lock().await;
                self.refresh(&mut entry)?;
                entry.check(Some(expected_instance_id))?;
                let state = entry
                    .control
                    .tabs
                    .get_mut(tab_id)
                    .ok_or_else(|| Fault::new(Code::NotFound, "chrome_tab_not_found"))?;
                let (active, dropped, frame, ended_reason, notify) =
                    state.read_view_frame(subscription_id, after_frame_seq, ack_frame_seq)?;
                if frame.is_some() || !active || tokio::time::Instant::now() >= deadline {
                    return Ok((active, dropped, frame, ended_reason));
                }
                notify
            };
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            let _ = tokio::time::timeout(remaining, notify.notified()).await;
        }
    }

    pub async fn events(
        &self,
        chrome_id: &str,
        expected_instance_id: &str,
        after_seq: Option<u64>,
        limit: Option<u32>,
    ) -> Result<(u64, Vec<ChromeEvent>)> {
        let entry_ref = self.lookup(chrome_id).await?;
        let mut entry = entry_ref.lock().await;
        self.refresh(&mut entry)?;
        entry.check(Some(expected_instance_id))?;
        Ok(entry
            .control
            .read_events(after_seq.unwrap_or(0), limit.unwrap_or(64) as usize))
    }
}

fn map_ext_denied_message(message: &str) -> &'static str {
    match message {
        "chrome_tab_not_found" => "chrome_tab_not_found",
        "chrome_tab_origin_changed" => "chrome_tab_origin_changed",
        "chrome_forbidden_url_scheme" => "chrome_forbidden_url_scheme",
        "chrome_url_userinfo_forbidden" => "chrome_url_userinfo_forbidden",
        "chrome_domain_not_allowed" => "chrome_domain_not_allowed",
        "chrome_remote_control_disabled" => "chrome_remote_control_disabled",
        "chrome_remote_opt_in_required" => "chrome_remote_opt_in_required",
        "local_setup_required" => "local_setup_required",
        "chrome_owned_tab_background_only" => "chrome_owned_tab_background_only",
        "chrome_tab_limit_reached" => "chrome_tab_limit_reached",
        "chrome_tab_read_only" => "chrome_tab_read_only",
        "chrome_history_boundary" => "chrome_history_boundary",
        "chrome_screenshot_too_large" => "chrome_screenshot_too_large",
        "chrome_element_ref_stale" => "chrome_element_ref_stale",
        "chrome_element_not_visible" => "chrome_element_not_visible",
        "chrome_element_bounds_missing" => "chrome_element_bounds_missing",
        "chrome_element_not_select" => "chrome_element_not_select",
        "chrome_element_disabled" => "chrome_element_disabled",
        "chrome_element_not_editable" => "chrome_element_not_editable",
        "chrome_clear_no_focused_element" => "chrome_clear_no_focused_element",
        "chrome_select_option_matcher_required" => "chrome_select_option_matcher_required",
        "chrome_select_option_matcher_conflict" => "chrome_select_option_matcher_conflict",
        "chrome_select_option_not_found" => "chrome_select_option_not_found",
        "chrome_select_option_disabled" => "chrome_select_option_disabled",
        "chrome_tab_not_authorized" => "chrome_tab_not_authorized",
        "chrome_invalid_tab_id" => "chrome_invalid_tab_id",
        "chrome_manual_tab_close_forbidden" => "chrome_manual_tab_close_forbidden",
        "chrome_generation_changed" => "chrome_generation_changed",
        "chrome_cross_origin_approval_required" | "chrome_extension_upgrade_required" => {
            "chrome_extension_upgrade_required"
        }
        _ => "chrome_extension_denied",
    }
}

fn sanitize_ext_denial_code(raw: &str) -> String {
    if (1..=64).contains(&raw.len())
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        raw.to_owned()
    } else {
        format!("<non_identifier_redacted len={}>", raw.len())
    }
}

fn map_ext_denied_fault(op: &'static str, code: Code, raw_message: &str) -> Fault {
    let mapped = map_ext_denied_message(raw_message);
    let effective_code = if mapped == "chrome_extension_upgrade_required" {
        Code::Unsupported
    } else {
        code
    };
    let sanitized = sanitize_ext_denial_code(raw_message);
    tracing::warn!(
        op,
        raw_outcome_code = ?code,
        effective_outcome_code = ?effective_code,
        ext_denial_code = %sanitized,
        mapped_error = mapped,
        "external Chrome extension denied operation"
    );
    Fault::new(effective_code, mapped)
}

fn map_ext_action(reply: ExternalTabReply) -> Result<AdapterActionOutcome> {
    match reply {
        ExternalTabReply::Action(outcome) => Ok(outcome),
        ExternalTabReply::Denied { code, message } => {
            Err(map_ext_denied_fault("action", code, &message))
        }
        _ => Err(Fault::new(Code::Unavailable, "chrome_extension_bad_reply")),
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_cdp_screencast_producer(
    manager: Weak<ChromeManager>,
    cdp: CdpHandle,
    chrome_id: String,
    instance_id: String,
    tab_id: String,
    native_id: String,
    max_width: u32,
    max_height: u32,
    quality: u8,
) {
    let driver = CdpDriver::new(cdp.clone());
    let Ok(sid) = driver.attach(&native_id).await else {
        return;
    };
    let _ = cdp.call("Page.enable", json!({}), Some(&sid)).await;
    let mut events = cdp.subscribe_events();
    let started = cdp
        .call(
            "Page.startScreencast",
            json!({
                "format": "jpeg",
                "quality": quality,
                "maxWidth": max_width,
                "maxHeight": max_height,
                "everyNthFrame": 1
            }),
            Some(&sid),
        )
        .await;
    if started.is_err() {
        let _ = driver.detach(&sid).await;
        return;
    }

    // Also emit an immediate initial frame via screenshot so subscribers get
    // a frame even on a static page before the next paint event.
    if let Ok(shot) = driver.screenshot(&native_id, false).await {
        let Some(mgr) = manager.upgrade() else {
            let _ = cdp.call("Page.stopScreencast", json!({}), Some(&sid)).await;
            let _ = driver.detach(&sid).await;
            return;
        };
        let keep_going = publish_stream_frame(
            &mgr,
            &chrome_id,
            &instance_id,
            &tab_id,
            ChromeViewStreamMode::Screencast,
            shot.mime_type,
            shot.width_px,
            shot.height_px,
            shot.byte_length,
            shot.viewport.unwrap_or(ChromeViewportMetrics {
                width: shot.width_px as f64,
                height: shot.height_px as f64,
                scroll_x: 0.0,
                scroll_y: 0.0,
                device_scale_factor: 1.0,
            }),
            shot.image_b64,
        )
        .await;
        if !keep_going {
            let _ = cdp.call("Page.stopScreencast", json!({}), Some(&sid)).await;
            let _ = driver.detach(&sid).await;
            return;
        }
    }

    loop {
        match events.recv().await {
            Ok(ev)
                if ev.session_id.as_deref() == Some(sid.as_str())
                    && ev.method == "Page.screencastFrame" =>
            {
                let frame_session_id = ev
                    .params
                    .get("sessionId")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                // Always ACK immediately so Chrome never stalls frame delivery.
                let _ = cdp
                    .send_only(
                        "Page.screencastFrameAck",
                        json!({ "sessionId": frame_session_id }),
                        Some(&sid),
                    )
                    .await;
                if let Some(data) = ev.params.get("data").and_then(Value::as_str) {
                    if let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(data) {
                        if decoded.len() <= MAX_SCREENSHOT_BYTES {
                            let meta = ev.params.get("metadata");
                            let width = meta
                                .and_then(|m| m.get("deviceWidth"))
                                .and_then(Value::as_f64)
                                .unwrap_or(max_width as f64);
                            let height = meta
                                .and_then(|m| m.get("deviceHeight"))
                                .and_then(Value::as_f64)
                                .unwrap_or(max_height as f64);
                            let scroll_x = meta
                                .and_then(|m| m.get("scrollOffsetX"))
                                .and_then(Value::as_f64)
                                .unwrap_or(0.0);
                            let scroll_y = meta
                                .and_then(|m| m.get("scrollOffsetY"))
                                .and_then(Value::as_f64)
                                .unwrap_or(0.0);
                            let scale = meta
                                .and_then(|m| m.get("pageScaleFactor"))
                                .and_then(Value::as_f64)
                                .filter(|s| *s > 0.0)
                                .unwrap_or(1.0);
                            let width_px = if width.is_finite() && width >= 0.0 {
                                format!("{width:.0}").parse::<u32>().unwrap_or(0)
                            } else {
                                0
                            };
                            let height_px = if height.is_finite() && height >= 0.0 {
                                format!("{height:.0}").parse::<u32>().unwrap_or(0)
                            } else {
                                0
                            };
                            let Some(mgr) = manager.upgrade() else {
                                break;
                            };
                            let keep_going = publish_stream_frame(
                                &mgr,
                                &chrome_id,
                                &instance_id,
                                &tab_id,
                                ChromeViewStreamMode::Screencast,
                                "image/jpeg".into(),
                                width_px,
                                height_px,
                                decoded.len() as u64,
                                ChromeViewportMetrics {
                                    width,
                                    height,
                                    scroll_x,
                                    scroll_y,
                                    device_scale_factor: scale,
                                },
                                data.to_owned(),
                            )
                            .await;
                            if !keep_going {
                                break;
                            }
                        }
                    }
                }
            }
            Ok(ev)
                if ev.session_id.as_deref() == Some(sid.as_str())
                    && ev.method == "Page.frameNavigated" =>
            {
                if let Some(url) = ev.params.pointer("/frame/url").and_then(Value::as_str) {
                    let Some(mgr) = manager.upgrade() else {
                        break;
                    };
                    let origin = origin_from_url(url);
                    if let Ok(entry_ref) = mgr.lookup(&chrome_id).await {
                        let mut entry = entry_ref.lock().await;
                        if let Some(state) = entry.control.tabs.get_mut(&tab_id) {
                            if state.url != url || state.origin != origin {
                                state.bump_document_epoch(url.to_owned(), origin);
                            }
                        }
                    }
                }
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            _ => {}
        }
    }
    let _ = cdp.call("Page.stopScreencast", json!({}), Some(&sid)).await;
    let _ = driver.detach(&sid).await;
}

async fn run_extension_refresh_producer(
    manager: Weak<ChromeManager>,
    bridge: Arc<dyn ExternalCommandBridge>,
    chrome_id: String,
    instance_id: String,
    tab_id: String,
    local_id: Uuid,
) {
    let mut ticker = tokio::time::interval(EXTENSION_REFRESH_INTERVAL);
    loop {
        ticker.tick().await;
        if manager.strong_count() == 0 {
            break;
        }
        match bridge
            .execute(ExternalTabCommand::Screenshot {
                local_id,
                full_page: false,
            })
            .await
        {
            Ok(ExternalTabReply::Screenshot(shot)) => {
                let Some(mgr) = manager.upgrade() else {
                    break;
                };
                let keep_going = publish_stream_frame(
                    &mgr,
                    &chrome_id,
                    &instance_id,
                    &tab_id,
                    ChromeViewStreamMode::ScreenshotRefresh,
                    shot.mime_type,
                    shot.width_px,
                    shot.height_px,
                    shot.byte_length,
                    shot.viewport.unwrap_or(ChromeViewportMetrics {
                        width: shot.width_px as f64,
                        height: shot.height_px as f64,
                        scroll_x: 0.0,
                        scroll_y: 0.0,
                        device_scale_factor: 1.0,
                    }),
                    shot.image_b64,
                )
                .await;
                if !keep_going {
                    break;
                }
            }
            _ => break,
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn publish_stream_frame(
    manager: &Arc<ChromeManager>,
    chrome_id: &str,
    instance_id: &str,
    tab_id: &str,
    mode: ChromeViewStreamMode,
    mime_type: String,
    width_px: u32,
    height_px: u32,
    byte_length: u64,
    viewport: ChromeViewportMetrics,
    image_b64: String,
) -> bool {
    let Ok(entry_ref) = manager.lookup(chrome_id).await else {
        return false;
    };
    let mut entry = entry_ref.lock().await;
    if entry.check(Some(instance_id)).is_err() {
        return false;
    }
    let Some(state) = entry.control.tabs.get_mut(tab_id) else {
        return false;
    };
    state.viewport = Some(viewport);
    let doc_epoch = state.document_epoch;
    let Some(stream) = &mut state.stream else {
        return false;
    };
    stream.publish_frame(ChromeViewFrame {
        handle: ChromeTabHandle {
            chrome_id: chrome_id.to_owned(),
            instance_id: instance_id.to_owned(),
            tab_id: tab_id.to_owned(),
        },
        subscription_id: String::new(),
        mode,
        document_epoch: doc_epoch,
        frame_seq: 0,
        timestamp_ms: Utc::now().timestamp_millis(),
        mime_type,
        width_px,
        height_px,
        byte_length,
        viewport,
        image_b64,
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_ext_denied_maps_deprecated_protocol_error_and_sanitizes_logs_5818() {
        assert_eq!(
            map_ext_denied_message("chrome_cross_origin_approval_required"),
            "chrome_extension_upgrade_required"
        );
        assert_eq!(
            map_ext_denied_message("chrome_extension_upgrade_required"),
            "chrome_extension_upgrade_required"
        );
        assert_eq!(
            map_ext_denied_message("chrome_manual_tab_close_forbidden"),
            "chrome_manual_tab_close_forbidden"
        );
        assert_eq!(
            map_ext_denied_message("chrome_generation_changed"),
            "chrome_generation_changed"
        );
        assert_eq!(
            map_ext_denied_message("unknown_ext_error"),
            "chrome_extension_denied"
        );

        let fault = map_ext_denied_fault(
            "tab_open",
            Code::PermissionDenied,
            "chrome_cross_origin_approval_required",
        );
        assert_eq!(fault.code, Code::Unsupported);
        assert_eq!(fault.message, "chrome_extension_upgrade_required");

        let other = map_ext_denied_fault(
            "snapshot",
            Code::PermissionDenied,
            "https://secret.example/token=abc123",
        );
        assert_eq!(other.code, Code::PermissionDenied);
        assert_eq!(other.message, "chrome_extension_denied");

        assert_eq!(
            sanitize_ext_denial_code("chrome_cross_origin_approval_required"),
            "chrome_cross_origin_approval_required"
        );
        assert!(
            sanitize_ext_denial_code("https://secret.example/cookie=xyz")
                .starts_with("<non_identifier_redacted len=")
        );
        assert!(sanitize_ext_denial_code("bad\ncode").starts_with("<non_identifier_redacted len="));
        assert!(sanitize_ext_denial_code("").starts_with("<non_identifier_redacted len="));
    }
}
