//! Agent-side `nession-agy` Extension dispatcher (#4873 P0/P1).
//!
//! Serves all eight read-only P1 Protocol Units:
//! - `agy.status`
//! - `agy.conversations`
//! - `agy.messages`
//! - `agy.transcripts`
//! - `agy.transcript-records`
//! - `agy.transcript-record`
//! - `agy.artifacts`
//! - `agy.artifact-read`
//!
//! Never launches ACP, never probes or reads credentials, and never falls back
//! to Agent daemon `PATH`/`HOME`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use nession_common::extension::{
    AgentExtension, ExtensionContext, ExtensionEnvSensitivity, ExtensionEnvValueType,
    ExtensionNativeEnvDefault, ExtensionSessionEnvContribution, ExtensionUserEnvConfig,
    SessionEnvPrepareOutcome, SessionEnvPrepareRequest,
};
use nession_protocol::{IdentityError, ProtocolDescriptor};
use serde_json::Value;

use crate::account_manager::{
    AgyAccountManager, IdentityResolver, RuntimeUsageSnapshot, UnavailableIdentityResolver,
};
use crate::accounts::{
    detect_vendor_auth_conflict, validate_account_alias, AccountStoreError, AgyAccountStore,
    IsolationProbeCache, NativeIsolationSupport,
};
use crate::artifacts::{list_artifacts, read_artifact_chunk, resolve_artifact_root};
use crate::binding::{resolve_binding_and_activity, AgyBindingState};
use crate::compat::{find_agy_in_path, probe_session_runtime, AvailabilityState};
use crate::conversations::{
    list_conversations_via_cli, read_auxiliary_history_jsonl, IndexCompleteness,
    DEFAULT_CONVERSATION_LIMIT,
};
use crate::host_account::HostAgyAccountManager;
use crate::managed_login::AgyManagedLoginCoordinator;
use crate::process::{filter_session_agy_processes, AgyRuntimeSummary};
use crate::projection::{
    project_conversation_page, select_preferred_transcript, ConversationProjectionRead,
};
use crate::protocol::accounts::v1::{
    AgyAccountsActionV1, AgyAccountsRequestV1, AgyAccountsResponseV1, AgyAccountsStateV1,
};
use crate::protocol::artifact_read::v1::{
    AgyArtifactReadRequestV1, AgyArtifactReadResponseV1, AgyArtifactReadStateV1,
};
use crate::protocol::artifacts::v1::{
    AgyArtifactsRequestV1, AgyArtifactsResponseV1, AgyArtifactsStateV1,
};
use crate::protocol::conversations::v1::{
    AgyConversationsRequestV1, AgyConversationsResponseV1, AgyConversationsStateV1,
};
use crate::protocol::messages::v1::{
    AgyMessagesRequestV1, AgyMessagesResponseV1, AgyMessagesStateV1,
};
use crate::protocol::status::v1::{AgyStatusRequestV1, AgyStatusResponseV1, AgyStatusStateV1};
use crate::protocol::transcript_record::v1::{
    AgyTranscriptRecordRequestV1, AgyTranscriptRecordResponseV1, AgyTranscriptRecordStateV1,
};
use crate::protocol::transcript_records::v1::{
    AgyTranscriptRecordsRequestV1, AgyTranscriptRecordsResponseV1, AgyTranscriptRecordsStateV1,
};
use crate::protocol::transcripts::v1::{
    AgyTranscriptsRequestV1, AgyTranscriptsResponseV1, AgyTranscriptsStateV1,
};
use crate::protocol::{
    accounts, artifact_read, artifacts, conversations, messages, status, transcript_record,
    transcript_records, transcripts,
};
use crate::security::{agy_app_data_root, is_full_conversation_id, sanitize_error_message};
use crate::session_context::{AgySessionContext, AgySessionSnapshot};
use crate::transcript::{
    discover_transcripts, read_transcript_page, read_transcript_record_chunk,
    resolve_transcript_by_id, AgyCompleteness, TranscriptPageRead, TranscriptRecordChunkRead,
};

/// Stable uppercase ENV config namespace owned by the AGY extension (#5238).
pub const AGY_CONFIG_NAMESPACE: &str = "AGY";
/// Non-secret opaque account selector variable owned by the AGY extension (#5238/#5239).
pub const AGY_ACCOUNT_ENV_KEY: &str = "NESSION_AGY_ACCOUNT";
/// Native Antigravity CLI variable enabling file-backed OAuth token storage (#5238/#5239).
pub const AGY_FORCE_FILE_TOKEN_STORAGE_ENV_KEY: &str = "AGY_CLI_FORCE_FILE_TOKEN_STORAGE";
/// Default value contributed by the AGY extension for new Sessions.
pub const AGY_FORCE_FILE_TOKEN_STORAGE_DEFAULT: &str = "1";

/// The native Antigravity CLI (`agy`) Agent extension.
pub struct AgyAgentExtension {
    context: Arc<dyn AgySessionContext>,
    extension_context: Option<ExtensionContext>,
    authorized_default_root: Option<std::path::PathBuf>,
    identity_resolver: Arc<dyn IdentityResolver>,
    isolation_probe_cache: IsolationProbeCache,
    selected_sessions: Mutex<BTreeMap<String, String>>,
    managed_login: Arc<AgyManagedLoginCoordinator>,
    host_account: Option<Arc<HostAgyAccountManager>>,
}

impl AgyAgentExtension {
    pub fn new(context: Arc<dyn AgySessionContext>) -> Self {
        Self {
            context,
            extension_context: None,
            authorized_default_root: None,
            identity_resolver: Arc::new(UnavailableIdentityResolver),
            isolation_probe_cache: IsolationProbeCache::default(),
            selected_sessions: Mutex::new(BTreeMap::new()),
            managed_login: Arc::new(AgyManagedLoginCoordinator::new()),
            host_account: None,
        }
    }

    /// Construct the AGY extension with its host-injected durable data root
    /// (`$NESSION_HOME/agent/plugins/agy/`) (#5238).
    pub fn with_extension_context(
        context: Arc<dyn AgySessionContext>,
        extension_context: ExtensionContext,
    ) -> Self {
        let host_home = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from);
        let host_account = host_home.map(|home| {
            Arc::new(HostAgyAccountManager::new(
                extension_context.data_dir().to_path_buf(),
                home,
                Arc::clone(&context),
            ))
        });
        Self {
            context,
            extension_context: Some(extension_context),
            authorized_default_root: None,
            identity_resolver: Arc::new(UnavailableIdentityResolver),
            isolation_probe_cache: IsolationProbeCache::default(),
            selected_sessions: Mutex::new(BTreeMap::new()),
            managed_login: Arc::new(AgyManagedLoginCoordinator::new()),
            host_account,
        }
    }

    /// Override the managed login coordinator and host account manager (for tests).
    pub fn with_server_account_managers(
        mut self,
        managed_login: Arc<AgyManagedLoginCoordinator>,
        host_account: Arc<HostAgyAccountManager>,
    ) -> Self {
        self.managed_login = managed_login;
        self.host_account = Some(host_account);
        self
    }

    /// Shared managed `agy login --no-browser` coordinator (#5835).
    pub fn managed_login(&self) -> Arc<AgyManagedLoginCoordinator> {
        Arc::clone(&self.managed_login)
    }

    /// Shared host-local active account manager (#5835).
    pub fn host_account(&self) -> Option<Arc<HostAgyAccountManager>> {
        self.host_account.as_ref().map(Arc::clone)
    }

    /// Configure an explicitly authorized default native root and identity
    /// resolver for discovery-first account management (#5624).
    pub fn with_account_discovery(
        mut self,
        authorized_default_root: Option<std::path::PathBuf>,
        identity_resolver: Arc<dyn IdentityResolver>,
    ) -> Self {
        self.authorized_default_root = authorized_default_root;
        self.identity_resolver = identity_resolver;
        self
    }

    /// Host-injected durable extension context, when composed by the Agent host.
    pub fn extension_context(&self) -> Option<&ExtensionContext> {
        self.extension_context.as_ref()
    }

    /// Open the plugin-owned AGY account store under the host-injected
    /// `ExtensionContext.data_dir` (#5239).
    pub fn account_store(&self) -> Result<AgyAccountStore, AccountStoreError> {
        let Some(ctx) = self.extension_context.as_ref() else {
            return Err(AccountStoreError::StorageError(
                "extension_data_root_unavailable".to_string(),
            ));
        };
        AgyAccountStore::new(ctx.data_dir().to_path_buf())
    }

    /// Open the discovery-first AGY Account Manager under the host-injected
    /// `ExtensionContext.data_dir` (#5624).
    pub fn account_manager(&self) -> Result<AgyAccountManager, AccountStoreError> {
        let Some(ctx) = self.extension_context.as_ref() else {
            return Err(AccountStoreError::StorageError(
                "extension_data_root_unavailable".to_string(),
            ));
        };
        AgyAccountManager::new(
            ctx.data_dir().to_path_buf(),
            self.authorized_default_root.clone(),
            Arc::clone(&self.identity_resolver),
        )
    }

    /// Record a Session instance as actively using `alias` (also populated
    /// automatically by `prepare_session_env`).
    pub fn mark_session_account_in_use(
        &self,
        session_instance_id: impl Into<String>,
        alias: impl Into<String>,
    ) {
        if let Ok(mut guard) = self.selected_sessions.lock() {
            guard.insert(session_instance_id.into(), alias.into());
        }
    }

    /// Clear a Session instance's in-use account tracking when the Session
    /// terminates.
    pub fn release_session_account(&self, session_instance_id: &str) {
        if let Ok(mut guard) = self.selected_sessions.lock() {
            guard.remove(session_instance_id);
        }
    }

    async fn active_selected_aliases(&self) -> BTreeSet<String> {
        let mut active = self.context.active_selected_agy_accounts().await;
        if let Ok(guard) = self.selected_sessions.lock() {
            for alias in guard.values() {
                active.insert(alias.clone());
            }
        }
        active
    }

    async fn handle_accounts(&self, payload: Value) -> anyhow::Result<Value> {
        let empty_resp = |state: AgyAccountsStateV1, error: Option<String>| AgyAccountsResponseV1 {
            state,
            accounts: Vec::new(),
            account: None,
            error,
            total: None,
            truncated: None,
            next_cursor: None,
            discovered_count: None,
            verified_count: None,
            usable_count: None,
            last_reconciled_at: None,
        };

        let req: AgyAccountsRequestV1 = match serde_json::from_value(payload) {
            Ok(r) => r,
            Err(e) => {
                return Ok(serde_json::to_value(empty_resp(
                    AgyAccountsStateV1::Error,
                    Some(format!("bad_request: {e}")),
                ))?);
            }
        };

        let manager = match self.account_manager() {
            Ok(m) => m,
            Err(e) => {
                return Ok(serde_json::to_value(empty_resp(
                    AgyAccountsStateV1::Unavailable,
                    Some(e.to_string()),
                ))?);
            }
        };

        let active_aliases = self.active_selected_aliases().await;
        let usage = RuntimeUsageSnapshot {
            active_aliases,
            active_account_ids: BTreeSet::new(),
            usage_ambiguous: false,
        };
        let map_err = |e: AccountStoreError| -> AgyAccountsResponseV1 {
            let state = match e {
                AccountStoreError::NotFound => AgyAccountsStateV1::NotFound,
                AccountStoreError::AccountInUse
                | AccountStoreError::SymlinkDenied
                | AccountStoreError::OwnerMismatch
                | AccountStoreError::PermissionDenied
                | AccountStoreError::ConflictingIdentity
                | AccountStoreError::AccountRevoked
                | AccountStoreError::ImportConsentRequired
                | AccountStoreError::LiveSwitchDenied => AgyAccountsStateV1::Denied,
                _ => AgyAccountsStateV1::Error,
            };
            empty_resp(state, Some(e.to_string()))
        };

        let limit = req.limit.map(|v| v as usize);
        let resp = match req.action {
            AgyAccountsActionV1::List => {
                match manager.list_inventory(&usage, false, limit, req.cursor.as_deref()) {
                    Ok(page) => AgyAccountsResponseV1 {
                        state: AgyAccountsStateV1::Ready,
                        accounts: page.accounts,
                        account: None,
                        error: None,
                        total: Some(u32::try_from(page.total).unwrap_or(u32::MAX)),
                        truncated: Some(page.truncated),
                        next_cursor: page.next_cursor,
                        discovered_count: Some(
                            u32::try_from(page.discovered_count).unwrap_or(u32::MAX),
                        ),
                        verified_count: Some(
                            u32::try_from(page.verified_count).unwrap_or(u32::MAX),
                        ),
                        usable_count: Some(u32::try_from(page.usable_count).unwrap_or(u32::MAX)),
                        last_reconciled_at: Some(page.last_reconciled_at),
                    },
                    Err(e) => map_err(e),
                }
            }
            AgyAccountsActionV1::Reconcile => match manager.reconcile_all(&usage, false) {
                Ok(page) => AgyAccountsResponseV1 {
                    state: AgyAccountsStateV1::Ready,
                    accounts: page.accounts,
                    account: None,
                    error: None,
                    total: Some(u32::try_from(page.total).unwrap_or(u32::MAX)),
                    truncated: Some(page.truncated),
                    next_cursor: page.next_cursor,
                    discovered_count: Some(
                        u32::try_from(page.discovered_count).unwrap_or(u32::MAX),
                    ),
                    verified_count: Some(u32::try_from(page.verified_count).unwrap_or(u32::MAX)),
                    usable_count: Some(u32::try_from(page.usable_count).unwrap_or(u32::MAX)),
                    last_reconciled_at: Some(page.last_reconciled_at),
                },
                Err(e) => map_err(e),
            },
            AgyAccountsActionV1::Enroll => {
                let Some(alias) = req.alias.as_deref() else {
                    return Ok(serde_json::to_value(empty_resp(
                        AgyAccountsStateV1::Error,
                        Some("bad_request: alias is required for enroll".to_string()),
                    ))?);
                };
                match manager.enroll_alias(
                    alias,
                    req.display_identity.as_deref(),
                    req.observed_cli_version.as_deref(),
                    &usage,
                    false,
                ) {
                    Ok(summary) => AgyAccountsResponseV1 {
                        state: AgyAccountsStateV1::Ready,
                        accounts: Vec::new(),
                        account: Some(summary),
                        error: None,
                        total: None,
                        truncated: None,
                        next_cursor: None,
                        discovered_count: None,
                        verified_count: None,
                        usable_count: None,
                        last_reconciled_at: None,
                    },
                    Err(e) => map_err(e),
                }
            }
            AgyAccountsActionV1::Import => {
                let Some(account_id) = req.account_id.as_deref() else {
                    return Ok(serde_json::to_value(empty_resp(
                        AgyAccountsStateV1::Error,
                        Some("bad_request: account_id is required for import".to_string()),
                    ))?);
                };
                let Some(alias) = req.alias.as_deref() else {
                    return Ok(serde_json::to_value(empty_resp(
                        AgyAccountsStateV1::Error,
                        Some("bad_request: alias is required for import".to_string()),
                    ))?);
                };
                let consent = req.explicit_import_consent.unwrap_or(false);
                match manager.import_discovered_account(account_id, alias, consent, &usage, false) {
                    Ok(summary) => AgyAccountsResponseV1 {
                        state: AgyAccountsStateV1::Ready,
                        accounts: Vec::new(),
                        account: Some(summary),
                        error: None,
                        total: None,
                        truncated: None,
                        next_cursor: None,
                        discovered_count: None,
                        verified_count: None,
                        usable_count: None,
                        last_reconciled_at: None,
                    },
                    Err(e) => map_err(e),
                }
            }
            AgyAccountsActionV1::AssociateAlias => {
                let Some(account_id) = req.account_id.as_deref() else {
                    return Ok(serde_json::to_value(empty_resp(
                        AgyAccountsStateV1::Error,
                        Some("bad_request: account_id is required for associate_alias".to_string()),
                    ))?);
                };
                let Some(alias) = req.alias.as_deref() else {
                    return Ok(serde_json::to_value(empty_resp(
                        AgyAccountsStateV1::Error,
                        Some("bad_request: alias is required for associate_alias".to_string()),
                    ))?);
                };
                match manager.associate_alias(account_id, alias, &usage, false) {
                    Ok(summary) => AgyAccountsResponseV1 {
                        state: AgyAccountsStateV1::Ready,
                        accounts: Vec::new(),
                        account: Some(summary),
                        error: None,
                        total: None,
                        truncated: None,
                        next_cursor: None,
                        discovered_count: None,
                        verified_count: None,
                        usable_count: None,
                        last_reconciled_at: None,
                    },
                    Err(e) => map_err(e),
                }
            }
            AgyAccountsActionV1::Remove => {
                let Some(target) = req.account_id.as_deref().or(req.alias.as_deref()) else {
                    return Ok(serde_json::to_value(empty_resp(
                        AgyAccountsStateV1::Error,
                        Some("bad_request: account_id or alias is required for remove".to_string()),
                    ))?);
                };
                match manager.remove_account(target, &usage) {
                    Ok(()) => empty_resp(AgyAccountsStateV1::Ready, None),
                    Err(e) => map_err(e),
                }
            }
        };

        Ok(serde_json::to_value(resp)?)
    }

    fn hook_paths_for_conversation(
        snapshot: &AgySessionSnapshot,
        conversation_id: &str,
    ) -> (Option<std::path::PathBuf>, Option<std::path::PathBuf>) {
        let agy_root = snapshot
            .execution
            .effective_home
            .as_deref()
            .map(agy_app_data_root);
        let live_procs = filter_session_agy_processes(
            &snapshot.observed_processes,
            snapshot.execution.effective_os_user.as_deref(),
        );
        let (binding_state, _) = resolve_binding_and_activity(
            &snapshot.instance_id,
            &live_procs,
            &snapshot.hook_events,
            agy_root.as_deref(),
        );
        if let AgyBindingState::Bound { binding } = binding_state {
            if binding.conversation_id == conversation_id {
                return (
                    binding.verified_transcript_path,
                    binding.verified_artifact_dir,
                );
            }
        }
        (None, None)
    }

    async fn handle_status(&self, payload: Value) -> anyhow::Result<Value> {
        let req: AgyStatusRequestV1 = match serde_json::from_value(payload) {
            Ok(r) => r,
            Err(e) => {
                return Ok(serde_json::to_value(AgyStatusResponseV1 {
                    state: AgyStatusStateV1::Error,
                    session_instance_id: None,
                    runtime: None,
                    compatibility: None,
                    binding: None,
                    error: Some(format!("bad_request: {e}")),
                })?);
            }
        };

        let Some(snapshot) = self.context.session_snapshot(&req.session_id).await else {
            return Ok(serde_json::to_value(AgyStatusResponseV1 {
                state: AgyStatusStateV1::Unavailable,
                session_instance_id: None,
                runtime: None,
                compatibility: None,
                binding: None,
                error: Some("session_unobservable".to_string()),
            })?);
        };

        let compat = probe_session_runtime(&snapshot.execution).await;
        let live_procs = filter_session_agy_processes(
            &snapshot.observed_processes,
            snapshot.execution.effective_os_user.as_deref(),
        );
        let agy_root = snapshot
            .execution
            .effective_home
            .as_deref()
            .map(agy_app_data_root);
        let (binding, activity) = resolve_binding_and_activity(
            &snapshot.instance_id,
            &live_procs,
            &snapshot.hook_events,
            agy_root.as_deref(),
        );

        let process_live = !live_procs.is_empty();
        let active = live_procs.iter().any(|p| p.is_foreground);
        let conversation_bound = matches!(binding, AgyBindingState::Bound { .. });
        let has_brain_dir = agy_root
            .as_deref()
            .is_some_and(|r| r.join("brain").is_dir());
        let relevant = process_live || conversation_bound || has_brain_dir;

        let runtime = AgyRuntimeSummary {
            installed: compat.availability,
            available: compat.availability,
            relevant,
            active,
            process_live,
            live_process_count: u32::try_from(live_procs.len()).unwrap_or(u32::MAX),
            conversation_bound,
            activity,
        };

        Ok(serde_json::to_value(AgyStatusResponseV1 {
            state: AgyStatusStateV1::Ready,
            session_instance_id: Some(snapshot.instance_id),
            runtime: Some(runtime),
            compatibility: Some(compat),
            binding: Some(binding),
            error: None,
        })?)
    }

    async fn handle_conversations(&self, payload: Value) -> anyhow::Result<Value> {
        let req: AgyConversationsRequestV1 = match serde_json::from_value(payload) {
            Ok(r) => r,
            Err(e) => {
                return Ok(serde_json::to_value(AgyConversationsResponseV1 {
                    state: AgyConversationsStateV1::Error,
                    completeness: IndexCompleteness::Unknown,
                    reported_total: None,
                    binding: None,
                    items: Vec::new(),
                    warnings: Vec::new(),
                    error: Some(format!("bad_request: {e}")),
                })?);
            }
        };

        let Some(snapshot) = self.context.session_snapshot(&req.session_id).await else {
            return Ok(serde_json::to_value(AgyConversationsResponseV1 {
                state: AgyConversationsStateV1::Unavailable,
                completeness: IndexCompleteness::Unknown,
                reported_total: None,
                binding: None,
                items: Vec::new(),
                warnings: Vec::new(),
                error: Some("session_unobservable".to_string()),
            })?);
        };

        let live_procs = filter_session_agy_processes(
            &snapshot.observed_processes,
            snapshot.execution.effective_os_user.as_deref(),
        );
        let agy_root = snapshot
            .execution
            .effective_home
            .as_deref()
            .map(agy_app_data_root);
        let (binding, _) = resolve_binding_and_activity(
            &snapshot.instance_id,
            &live_procs,
            &snapshot.hook_events,
            agy_root.as_deref(),
        );

        let limit = req.limit.unwrap_or(DEFAULT_CONVERSATION_LIMIT);
        let compat = probe_session_runtime(&snapshot.execution).await;

        if compat.availability == AvailabilityState::Available
            && compat.capabilities.conversations_list == AvailabilityState::Available
        {
            if let Some(binary) = snapshot
                .execution
                .effective_path
                .as_deref()
                .and_then(find_agy_in_path)
            {
                let limit_zero = compat.capabilities.conversations_list_limit_zero
                    == AvailabilityState::Available;
                match list_conversations_via_cli(&binary, &snapshot.execution, limit, limit_zero)
                    .await
                {
                    Ok(parsed) => {
                        let state = if parsed.completeness == IndexCompleteness::Unsupported {
                            AgyConversationsStateV1::Unsupported
                        } else {
                            AgyConversationsStateV1::Ready
                        };
                        return Ok(serde_json::to_value(AgyConversationsResponseV1 {
                            state,
                            completeness: parsed.completeness,
                            reported_total: parsed.reported_total,
                            binding: Some(binding),
                            items: parsed.items,
                            warnings: parsed.warnings,
                            error: None,
                        })?);
                    }
                    Err(e) => {
                        return Ok(serde_json::to_value(AgyConversationsResponseV1 {
                            state: AgyConversationsStateV1::Error,
                            completeness: IndexCompleteness::Unknown,
                            reported_total: None,
                            binding: Some(binding),
                            items: Vec::new(),
                            warnings: Vec::new(),
                            error: Some(sanitize_error_message(&e)),
                        })?);
                    }
                }
            }
        }

        // Auxiliary read-only fallback when CLI list is unavailable/absent:
        // strictly tagged as AuxiliaryHistoryJsonl and Partial/Unknown completeness.
        if let Some(root) = agy_root.as_deref() {
            let aux = read_auxiliary_history_jsonl(root, limit as usize);
            if !aux.is_empty() {
                return Ok(serde_json::to_value(AgyConversationsResponseV1 {
                    state: AgyConversationsStateV1::Ready,
                    completeness: IndexCompleteness::Partial,
                    reported_total: None,
                    binding: Some(binding),
                    items: aux,
                    warnings: vec![
                        "populated from auxiliary history.jsonl; CLI list unavailable".to_string(),
                    ],
                    error: None,
                })?);
            }
        }

        let state = match compat.availability {
            AvailabilityState::Absent | AvailabilityState::Unobservable => {
                AgyConversationsStateV1::Unavailable
            }
            AvailabilityState::Unsupported | AvailabilityState::Available => {
                AgyConversationsStateV1::Unsupported
            }
        };

        Ok(serde_json::to_value(AgyConversationsResponseV1 {
            state,
            completeness: IndexCompleteness::Unsupported,
            reported_total: None,
            binding: Some(binding),
            items: Vec::new(),
            warnings: compat.limitations,
            error: compat.safe_error,
        })?)
    }

    async fn handle_transcripts(&self, payload: Value) -> anyhow::Result<Value> {
        let req: AgyTranscriptsRequestV1 = match serde_json::from_value(payload) {
            Ok(r) => r,
            Err(e) => {
                return Ok(serde_json::to_value(AgyTranscriptsResponseV1 {
                    state: AgyTranscriptsStateV1::Error,
                    items: Vec::new(),
                    error: Some(format!("bad_request: {e}")),
                })?);
            }
        };

        if !is_full_conversation_id(&req.conversation_id) {
            return Ok(serde_json::to_value(AgyTranscriptsResponseV1 {
                state: AgyTranscriptsStateV1::Error,
                items: Vec::new(),
                error: Some("invalid_conversation_id".to_string()),
            })?);
        }

        let Some(snapshot) = self.context.session_snapshot(&req.session_id).await else {
            return Ok(serde_json::to_value(AgyTranscriptsResponseV1 {
                state: AgyTranscriptsStateV1::Unavailable,
                items: Vec::new(),
                error: Some("session_unobservable".to_string()),
            })?);
        };

        let Some(home) = snapshot.execution.effective_home.as_deref() else {
            return Ok(serde_json::to_value(AgyTranscriptsResponseV1 {
                state: AgyTranscriptsStateV1::Unavailable,
                items: Vec::new(),
                error: Some("session_home_unobservable".to_string()),
            })?);
        };

        let (hook_transcript, _) =
            Self::hook_paths_for_conversation(&snapshot, &req.conversation_id);
        match discover_transcripts(home, &req.conversation_id, hook_transcript.as_deref()) {
            Ok(list) if list.is_empty() => Ok(serde_json::to_value(AgyTranscriptsResponseV1 {
                state: AgyTranscriptsStateV1::NotFound,
                items: Vec::new(),
                error: None,
            })?),
            Ok(list) => Ok(serde_json::to_value(AgyTranscriptsResponseV1 {
                state: AgyTranscriptsStateV1::Ready,
                items: list.into_iter().map(|t| t.meta).collect(),
                error: None,
            })?),
            Err(e) => Ok(serde_json::to_value(AgyTranscriptsResponseV1 {
                state: AgyTranscriptsStateV1::Error,
                items: Vec::new(),
                error: Some(sanitize_error_message(&e)),
            })?),
        }
    }

    async fn handle_messages(&self, payload: Value) -> anyhow::Result<Value> {
        let req: AgyMessagesRequestV1 = match serde_json::from_value(payload) {
            Ok(r) => r,
            Err(e) => {
                return Ok(serde_json::to_value(AgyMessagesResponseV1 {
                    state: AgyMessagesStateV1::Error,
                    reload_required: false,
                    completeness: AgyCompleteness::Unknown,
                    source_transcript: None,
                    items: Vec::new(),
                    next_cursor: None,
                    has_more: false,
                    partial_tail: false,
                    error: Some(format!("bad_request: {e}")),
                })?);
            }
        };

        if !is_full_conversation_id(&req.conversation_id) {
            return Ok(serde_json::to_value(AgyMessagesResponseV1 {
                state: AgyMessagesStateV1::Error,
                reload_required: false,
                completeness: AgyCompleteness::Unknown,
                source_transcript: None,
                items: Vec::new(),
                next_cursor: None,
                has_more: false,
                partial_tail: false,
                error: Some("invalid_conversation_id".to_string()),
            })?);
        }

        let Some(snapshot) = self.context.session_snapshot(&req.session_id).await else {
            return Ok(serde_json::to_value(AgyMessagesResponseV1 {
                state: AgyMessagesStateV1::Unavailable,
                reload_required: false,
                completeness: AgyCompleteness::Unknown,
                source_transcript: None,
                items: Vec::new(),
                next_cursor: None,
                has_more: false,
                partial_tail: false,
                error: Some("session_unobservable".to_string()),
            })?);
        };

        let Some(home) = snapshot.execution.effective_home.as_deref() else {
            return Ok(serde_json::to_value(AgyMessagesResponseV1 {
                state: AgyMessagesStateV1::Unavailable,
                reload_required: false,
                completeness: AgyCompleteness::Unknown,
                source_transcript: None,
                items: Vec::new(),
                next_cursor: None,
                has_more: false,
                partial_tail: false,
                error: Some("session_home_unobservable".to_string()),
            })?);
        };

        let (hook_transcript, _) =
            Self::hook_paths_for_conversation(&snapshot, &req.conversation_id);
        let transcripts =
            match discover_transcripts(home, &req.conversation_id, hook_transcript.as_deref()) {
                Ok(t) => t,
                Err(e) => {
                    return Ok(serde_json::to_value(AgyMessagesResponseV1 {
                        state: AgyMessagesStateV1::Error,
                        reload_required: false,
                        completeness: AgyCompleteness::Unknown,
                        source_transcript: None,
                        items: Vec::new(),
                        next_cursor: None,
                        has_more: false,
                        partial_tail: false,
                        error: Some(sanitize_error_message(&e)),
                    })?);
                }
            };

        let Some(preferred) = select_preferred_transcript(&transcripts) else {
            return Ok(serde_json::to_value(AgyMessagesResponseV1 {
                state: AgyMessagesStateV1::NotFound,
                reload_required: false,
                completeness: AgyCompleteness::Unknown,
                source_transcript: None,
                items: Vec::new(),
                next_cursor: None,
                has_more: false,
                partial_tail: false,
                error: None,
            })?);
        };

        let resp = match project_conversation_page(preferred, req.cursor.as_deref(), req.limit) {
            ConversationProjectionRead::Ready {
                source_transcript,
                messages,
                next_cursor,
                has_more,
                partial_tail,
                completeness,
            } => AgyMessagesResponseV1 {
                state: AgyMessagesStateV1::Ready,
                reload_required: false,
                completeness,
                source_transcript: Some(source_transcript),
                items: messages,
                next_cursor,
                has_more,
                partial_tail,
                error: None,
            },
            ConversationProjectionRead::StaleCursor {
                source_transcript,
                reason,
            } => AgyMessagesResponseV1 {
                state: AgyMessagesStateV1::StaleCursor,
                reload_required: true,
                completeness: source_transcript.completeness,
                source_transcript: Some(source_transcript),
                items: Vec::new(),
                next_cursor: None,
                has_more: false,
                partial_tail: false,
                error: Some(reason),
            },
            ConversationProjectionRead::Error(e) => AgyMessagesResponseV1 {
                state: AgyMessagesStateV1::Error,
                reload_required: false,
                completeness: AgyCompleteness::Unknown,
                source_transcript: None,
                items: Vec::new(),
                next_cursor: None,
                has_more: false,
                partial_tail: false,
                error: Some(sanitize_error_message(&e)),
            },
        };

        Ok(serde_json::to_value(resp)?)
    }

    async fn handle_transcript_records(&self, payload: Value) -> anyhow::Result<Value> {
        let req: AgyTranscriptRecordsRequestV1 = match serde_json::from_value(payload) {
            Ok(r) => r,
            Err(e) => {
                return Ok(serde_json::to_value(AgyTranscriptRecordsResponseV1 {
                    state: AgyTranscriptRecordsStateV1::Error,
                    reload_required: false,
                    transcript: None,
                    records: Vec::new(),
                    next_cursor: None,
                    has_more: false,
                    partial_tail: false,
                    error: Some(format!("bad_request: {e}")),
                })?);
            }
        };

        let Some(snapshot) = self.context.session_snapshot(&req.session_id).await else {
            return Ok(serde_json::to_value(AgyTranscriptRecordsResponseV1 {
                state: AgyTranscriptRecordsStateV1::Unavailable,
                reload_required: false,
                transcript: None,
                records: Vec::new(),
                next_cursor: None,
                has_more: false,
                partial_tail: false,
                error: Some("session_unobservable".to_string()),
            })?);
        };

        let Some(home) = snapshot.execution.effective_home.as_deref() else {
            return Ok(serde_json::to_value(AgyTranscriptRecordsResponseV1 {
                state: AgyTranscriptRecordsStateV1::Unavailable,
                reload_required: false,
                transcript: None,
                records: Vec::new(),
                next_cursor: None,
                has_more: false,
                partial_tail: false,
                error: Some("session_home_unobservable".to_string()),
            })?);
        };

        let (hook_transcript, _) =
            Self::hook_paths_for_conversation(&snapshot, &req.conversation_id);
        let resolved = match resolve_transcript_by_id(
            home,
            &req.conversation_id,
            &req.resource_id,
            hook_transcript.as_deref(),
        ) {
            Ok(r) => r,
            Err(e) if e == "resource_not_found" => {
                return Ok(serde_json::to_value(AgyTranscriptRecordsResponseV1 {
                    state: AgyTranscriptRecordsStateV1::NotFound,
                    reload_required: false,
                    transcript: None,
                    records: Vec::new(),
                    next_cursor: None,
                    has_more: false,
                    partial_tail: false,
                    error: None,
                })?);
            }
            Err(e) => {
                return Ok(serde_json::to_value(AgyTranscriptRecordsResponseV1 {
                    state: AgyTranscriptRecordsStateV1::Error,
                    reload_required: false,
                    transcript: None,
                    records: Vec::new(),
                    next_cursor: None,
                    has_more: false,
                    partial_tail: false,
                    error: Some(sanitize_error_message(&e)),
                })?);
            }
        };

        let resp = match read_transcript_page(&resolved, req.cursor.as_deref(), req.limit) {
            TranscriptPageRead::Ready {
                transcript,
                records,
                next_cursor,
                has_more,
                partial_tail,
            } => AgyTranscriptRecordsResponseV1 {
                state: AgyTranscriptRecordsStateV1::Ready,
                reload_required: false,
                transcript: Some(transcript),
                records,
                next_cursor,
                has_more,
                partial_tail,
                error: None,
            },
            TranscriptPageRead::StaleCursor { transcript, reason } => {
                AgyTranscriptRecordsResponseV1 {
                    state: AgyTranscriptRecordsStateV1::StaleCursor,
                    reload_required: true,
                    transcript: Some(transcript),
                    records: Vec::new(),
                    next_cursor: None,
                    has_more: false,
                    partial_tail: false,
                    error: Some(reason),
                }
            }
            TranscriptPageRead::Error(e) => AgyTranscriptRecordsResponseV1 {
                state: AgyTranscriptRecordsStateV1::Error,
                reload_required: false,
                transcript: None,
                records: Vec::new(),
                next_cursor: None,
                has_more: false,
                partial_tail: false,
                error: Some(sanitize_error_message(&e)),
            },
        };

        Ok(serde_json::to_value(resp)?)
    }

    async fn handle_transcript_record(&self, payload: Value) -> anyhow::Result<Value> {
        let req: AgyTranscriptRecordRequestV1 = match serde_json::from_value(payload) {
            Ok(r) => r,
            Err(e) => {
                return Ok(serde_json::to_value(AgyTranscriptRecordResponseV1 {
                    state: AgyTranscriptRecordStateV1::Error,
                    reload_required: false,
                    record_ref: None,
                    generation: None,
                    total_bytes: None,
                    byte_offset: None,
                    chunk: None,
                    has_more: false,
                    next_byte_offset: None,
                    parse_diagnostic: None,
                    error: Some(format!("bad_request: {e}")),
                })?);
            }
        };

        let Some(snapshot) = self.context.session_snapshot(&req.session_id).await else {
            return Ok(serde_json::to_value(AgyTranscriptRecordResponseV1 {
                state: AgyTranscriptRecordStateV1::Unavailable,
                reload_required: false,
                record_ref: None,
                generation: None,
                total_bytes: None,
                byte_offset: None,
                chunk: None,
                has_more: false,
                next_byte_offset: None,
                parse_diagnostic: None,
                error: Some("session_unobservable".to_string()),
            })?);
        };

        let Some(home) = snapshot.execution.effective_home.as_deref() else {
            return Ok(serde_json::to_value(AgyTranscriptRecordResponseV1 {
                state: AgyTranscriptRecordStateV1::Unavailable,
                reload_required: false,
                record_ref: None,
                generation: None,
                total_bytes: None,
                byte_offset: None,
                chunk: None,
                has_more: false,
                next_byte_offset: None,
                parse_diagnostic: None,
                error: Some("session_home_unobservable".to_string()),
            })?);
        };

        let (hook_transcript, _) =
            Self::hook_paths_for_conversation(&snapshot, &req.conversation_id);
        let resolved = match resolve_transcript_by_id(
            home,
            &req.conversation_id,
            &req.resource_id,
            hook_transcript.as_deref(),
        ) {
            Ok(r) => r,
            Err(e) if e == "resource_not_found" => {
                return Ok(serde_json::to_value(AgyTranscriptRecordResponseV1 {
                    state: AgyTranscriptRecordStateV1::NotFound,
                    reload_required: false,
                    record_ref: None,
                    generation: None,
                    total_bytes: None,
                    byte_offset: None,
                    chunk: None,
                    has_more: false,
                    next_byte_offset: None,
                    parse_diagnostic: None,
                    error: None,
                })?);
            }
            Err(e) => {
                return Ok(serde_json::to_value(AgyTranscriptRecordResponseV1 {
                    state: AgyTranscriptRecordStateV1::Error,
                    reload_required: false,
                    record_ref: None,
                    generation: None,
                    total_bytes: None,
                    byte_offset: None,
                    chunk: None,
                    has_more: false,
                    next_byte_offset: None,
                    parse_diagnostic: None,
                    error: Some(sanitize_error_message(&e)),
                })?);
            }
        };

        let resp = match read_transcript_record_chunk(
            &resolved,
            &req.record_ref,
            req.byte_offset,
            req.max_bytes,
        ) {
            TranscriptRecordChunkRead::Ready {
                record_ref,
                generation,
                total_bytes,
                byte_offset,
                chunk,
                has_more,
                next_byte_offset,
                parse_diagnostic,
            } => AgyTranscriptRecordResponseV1 {
                state: AgyTranscriptRecordStateV1::Ready,
                reload_required: false,
                record_ref: Some(record_ref),
                generation: Some(generation),
                total_bytes: Some(total_bytes),
                byte_offset: Some(byte_offset),
                chunk: Some(chunk),
                has_more,
                next_byte_offset,
                parse_diagnostic,
                error: None,
            },
            TranscriptRecordChunkRead::StaleRecordRef { reason } => AgyTranscriptRecordResponseV1 {
                state: AgyTranscriptRecordStateV1::StaleRecordRef,
                reload_required: true,
                record_ref: Some(req.record_ref),
                generation: None,
                total_bytes: None,
                byte_offset: None,
                chunk: None,
                has_more: false,
                next_byte_offset: None,
                parse_diagnostic: None,
                error: Some(reason),
            },
            TranscriptRecordChunkRead::Error(e) => AgyTranscriptRecordResponseV1 {
                state: AgyTranscriptRecordStateV1::Error,
                reload_required: false,
                record_ref: None,
                generation: None,
                total_bytes: None,
                byte_offset: None,
                chunk: None,
                has_more: false,
                next_byte_offset: None,
                parse_diagnostic: None,
                error: Some(sanitize_error_message(&e)),
            },
        };

        Ok(serde_json::to_value(resp)?)
    }

    async fn handle_artifacts(&self, payload: Value) -> anyhow::Result<Value> {
        let req: AgyArtifactsRequestV1 = match serde_json::from_value(payload) {
            Ok(r) => r,
            Err(e) => {
                return Ok(serde_json::to_value(AgyArtifactsResponseV1 {
                    state: AgyArtifactsStateV1::Error,
                    items: Vec::new(),
                    truncated: false,
                    error: Some(format!("bad_request: {e}")),
                })?);
            }
        };

        let Some(snapshot) = self.context.session_snapshot(&req.session_id).await else {
            return Ok(serde_json::to_value(AgyArtifactsResponseV1 {
                state: AgyArtifactsStateV1::Unavailable,
                items: Vec::new(),
                truncated: false,
                error: Some("session_unobservable".to_string()),
            })?);
        };

        let Some(home) = snapshot.execution.effective_home.as_deref() else {
            return Ok(serde_json::to_value(AgyArtifactsResponseV1 {
                state: AgyArtifactsStateV1::Unavailable,
                items: Vec::new(),
                truncated: false,
                error: Some("session_home_unobservable".to_string()),
            })?);
        };

        let (_, hook_artifact_dir) =
            Self::hook_paths_for_conversation(&snapshot, &req.conversation_id);
        let root =
            match resolve_artifact_root(home, &req.conversation_id, hook_artifact_dir.as_deref()) {
                Ok(r) => r,
                Err(e) if e == "artifact_root_not_found" => {
                    return Ok(serde_json::to_value(AgyArtifactsResponseV1 {
                        state: AgyArtifactsStateV1::NotFound,
                        items: Vec::new(),
                        truncated: false,
                        error: None,
                    })?);
                }
                Err(e) => {
                    return Ok(serde_json::to_value(AgyArtifactsResponseV1 {
                        state: AgyArtifactsStateV1::Error,
                        items: Vec::new(),
                        truncated: false,
                        error: Some(sanitize_error_message(&e)),
                    })?);
                }
            };

        match list_artifacts(&root, &req.conversation_id, req.limit) {
            Ok((items, truncated)) => Ok(serde_json::to_value(AgyArtifactsResponseV1 {
                state: AgyArtifactsStateV1::Ready,
                items,
                truncated,
                error: None,
            })?),
            Err(e) => Ok(serde_json::to_value(AgyArtifactsResponseV1 {
                state: AgyArtifactsStateV1::Error,
                items: Vec::new(),
                truncated: false,
                error: Some(sanitize_error_message(&e)),
            })?),
        }
    }

    async fn handle_artifact_read(&self, payload: Value) -> anyhow::Result<Value> {
        let req: AgyArtifactReadRequestV1 = match serde_json::from_value(payload) {
            Ok(r) => r,
            Err(e) => {
                return Ok(serde_json::to_value(AgyArtifactReadResponseV1 {
                    state: AgyArtifactReadStateV1::Error,
                    artifact_id: None,
                    display_name: None,
                    content_kind: None,
                    total_bytes: None,
                    byte_offset: None,
                    is_binary: false,
                    text_chunk: None,
                    has_more: false,
                    next_byte_offset: None,
                    error: Some(format!("bad_request: {e}")),
                })?);
            }
        };

        let Some(snapshot) = self.context.session_snapshot(&req.session_id).await else {
            return Ok(serde_json::to_value(AgyArtifactReadResponseV1 {
                state: AgyArtifactReadStateV1::Unavailable,
                artifact_id: None,
                display_name: None,
                content_kind: None,
                total_bytes: None,
                byte_offset: None,
                is_binary: false,
                text_chunk: None,
                has_more: false,
                next_byte_offset: None,
                error: Some("session_unobservable".to_string()),
            })?);
        };

        let Some(home) = snapshot.execution.effective_home.as_deref() else {
            return Ok(serde_json::to_value(AgyArtifactReadResponseV1 {
                state: AgyArtifactReadStateV1::Unavailable,
                artifact_id: None,
                display_name: None,
                content_kind: None,
                total_bytes: None,
                byte_offset: None,
                is_binary: false,
                text_chunk: None,
                has_more: false,
                next_byte_offset: None,
                error: Some("session_home_unobservable".to_string()),
            })?);
        };

        let (_, hook_artifact_dir) =
            Self::hook_paths_for_conversation(&snapshot, &req.conversation_id);
        let root =
            match resolve_artifact_root(home, &req.conversation_id, hook_artifact_dir.as_deref()) {
                Ok(r) => r,
                Err(e) if e == "artifact_root_not_found" => {
                    return Ok(serde_json::to_value(AgyArtifactReadResponseV1 {
                        state: AgyArtifactReadStateV1::NotFound,
                        artifact_id: None,
                        display_name: None,
                        content_kind: None,
                        total_bytes: None,
                        byte_offset: None,
                        is_binary: false,
                        text_chunk: None,
                        has_more: false,
                        next_byte_offset: None,
                        error: None,
                    })?);
                }
                Err(e) => {
                    return Ok(serde_json::to_value(AgyArtifactReadResponseV1 {
                        state: AgyArtifactReadStateV1::Error,
                        artifact_id: None,
                        display_name: None,
                        content_kind: None,
                        total_bytes: None,
                        byte_offset: None,
                        is_binary: false,
                        text_chunk: None,
                        has_more: false,
                        next_byte_offset: None,
                        error: Some(sanitize_error_message(&e)),
                    })?);
                }
            };

        match read_artifact_chunk(
            Path::new(&root),
            &req.conversation_id,
            &req.artifact_id,
            req.byte_offset,
            req.max_bytes,
        ) {
            Ok(chunk) => Ok(serde_json::to_value(AgyArtifactReadResponseV1 {
                state: AgyArtifactReadStateV1::Ready,
                artifact_id: Some(chunk.artifact_id),
                display_name: Some(chunk.display_name),
                content_kind: Some(chunk.content_kind),
                total_bytes: Some(chunk.total_bytes),
                byte_offset: Some(chunk.byte_offset),
                is_binary: chunk.is_binary,
                text_chunk: chunk.text_chunk,
                has_more: chunk.has_more,
                next_byte_offset: chunk.next_byte_offset,
                error: None,
            })?),
            Err(e) if e.ends_with("_denied") => {
                Ok(serde_json::to_value(AgyArtifactReadResponseV1 {
                    state: AgyArtifactReadStateV1::Denied,
                    artifact_id: None,
                    display_name: None,
                    content_kind: None,
                    total_bytes: None,
                    byte_offset: None,
                    is_binary: false,
                    text_chunk: None,
                    has_more: false,
                    next_byte_offset: None,
                    error: Some(e),
                })?)
            }
            Err(e) if e == "resource_not_found" => {
                Ok(serde_json::to_value(AgyArtifactReadResponseV1 {
                    state: AgyArtifactReadStateV1::NotFound,
                    artifact_id: None,
                    display_name: None,
                    content_kind: None,
                    total_bytes: None,
                    byte_offset: None,
                    is_binary: false,
                    text_chunk: None,
                    has_more: false,
                    next_byte_offset: None,
                    error: None,
                })?)
            }
            Err(e) => Ok(serde_json::to_value(AgyArtifactReadResponseV1 {
                state: AgyArtifactReadStateV1::Error,
                artifact_id: None,
                display_name: None,
                content_kind: None,
                total_bytes: None,
                byte_offset: None,
                is_binary: false,
                text_chunk: None,
                has_more: false,
                next_byte_offset: None,
                error: Some(sanitize_error_message(&e)),
            })?),
        }
    }
}

#[async_trait]
impl AgentExtension for AgyAgentExtension {
    fn name(&self) -> &'static str {
        "agy"
    }

    fn descriptors(&self) -> Result<Vec<ProtocolDescriptor>, IdentityError> {
        crate::protocol::descriptors()
    }

    fn session_env_contribution(&self) -> ExtensionSessionEnvContribution {
        ExtensionSessionEnvContribution {
            config_namespace: Some(AGY_CONFIG_NAMESPACE.to_string()),
            native_defaults: vec![ExtensionNativeEnvDefault {
                key: AGY_FORCE_FILE_TOKEN_STORAGE_ENV_KEY.to_string(),
                value: AGY_FORCE_FILE_TOKEN_STORAGE_DEFAULT.to_string(),
                description:
                    "Enable Antigravity CLI file-backed OAuth token storage for Nession Sessions"
                        .to_string(),
                required_prestart: true,
            }],
            user_configs: vec![
                ExtensionUserEnvConfig {
                    key: AGY_ACCOUNT_ENV_KEY.to_string(),
                    value_type: ExtensionEnvValueType::OpaqueString,
                    sensitivity: ExtensionEnvSensitivity::NonSecret,
                    description:
                        "Non-secret opaque AGY account alias/id selected for this Session"
                            .to_string(),
                },
                ExtensionUserEnvConfig {
                    key: crate::provider::AGY_CONTROL_MODE_ENV_KEY.to_string(),
                    value_type: ExtensionEnvValueType::OpaqueString,
                    sensitivity: ExtensionEnvSensitivity::NonSecret,
                    description:
                        "Deprecated and ignored; native AGY Coding Agent enter always uses Nession-managed ACP (manual TUI remains observation-only)"
                            .to_string(),
                },
            ],
        }
    }

    fn prepare_session_env(
        &self,
        request: &SessionEnvPrepareRequest,
    ) -> anyhow::Result<SessionEnvPrepareOutcome> {
        let Some(raw_alias) = request.effective_env.get(AGY_ACCOUNT_ENV_KEY) else {
            return Ok(SessionEnvPrepareOutcome::default());
        };

        let alias = validate_account_alias(raw_alias.trim()).map_err(|e| anyhow::anyhow!("{e}"))?;

        detect_vendor_auth_conflict(&request.effective_env, &request.user_overlay_keys)
            .map_err(|e| anyhow::anyhow!("{e}"))?;

        if request.is_sandbox {
            // Do not invent a new Sandbox subsystem: fail closed if a sandboxed
            // Session requests a host-only plugin account root.
            return Err(anyhow::anyhow!("{}", AccountStoreError::SandboxUnavailable));
        }

        // #5835: Server-managed single-active-account host materialization.
        // Preserves host HOME so ~/.gemini/config and ~/.agents/skills stay shared
        // and fails closed with `agy_account_host_conflict` if a different account
        // is already materialized and active on this host.
        if let Some(host_mgr) = self.host_account.as_ref() {
            if let Some(active) = host_mgr.read_active_record() {
                if active.alias.eq_ignore_ascii_case(&alias) {
                    self.mark_session_account_in_use(request.session_instance_id.clone(), alias);
                    return Ok(SessionEnvPrepareOutcome::default());
                }
                return Err(anyhow::anyhow!(
                    "{}",
                    AccountStoreError::HostConflict(format!(
                        "requested `{alias}`, but host Agent currently has `{}` materialized; activate `{alias}` before starting the Session",
                        active.alias
                    ))
                ));
            }
        }

        let store = self.account_store().map_err(|e| anyhow::anyhow!("{e}"))?;

        let native_dir = store
            .account_native_dir(&alias)
            .map_err(|e| anyhow::anyhow!("{e}"))?;

        let Some(path_env) = request.effective_env.get("PATH").map(String::as_str) else {
            return Err(anyhow::anyhow!(
                "{}",
                AccountStoreError::IsolationUnsupported(
                    "session PATH is unavailable; cannot verify native AGY directory isolation"
                        .to_string()
                )
            ));
        };

        let Some(binary_path) = find_agy_in_path(path_env) else {
            return Err(anyhow::anyhow!(
                "{}",
                AccountStoreError::IsolationUnsupported(
                    "agy binary not found in Session PATH; cannot verify native directory isolation"
                        .to_string()
                )
            ));
        };

        match self.isolation_probe_cache.probe(&binary_path) {
            NativeIsolationSupport::Supported { env_var, .. } => {
                self.mark_session_account_in_use(request.session_instance_id.clone(), alias);
                let dir_str = native_dir.to_string_lossy().to_string();
                Ok(SessionEnvPrepareOutcome {
                    derived_env: vec![(env_var.to_string(), dir_str)],
                    required_keys: vec![env_var.to_string()],
                })
            }
            NativeIsolationSupport::Unsupported { version, reason } => {
                let ver_label = version.as_deref().unwrap_or("unknown");
                Err(anyhow::anyhow!(
                    "{}",
                    AccountStoreError::IsolationUnsupported(format!(
                        "agy version {ver_label} does not prove native directory ENV isolation ({reason}); refusing shared-home fallback"
                    ))
                ))
            }
        }
    }

    async fn handle_command(&self, command: &str, payload: Value) -> anyhow::Result<Value> {
        match command {
            status::v1::WIRE => self.handle_status(payload).await,
            accounts::v1::WIRE => self.handle_accounts(payload).await,
            conversations::v1::WIRE => self.handle_conversations(payload).await,
            messages::v1::WIRE => self.handle_messages(payload).await,
            transcripts::v1::WIRE => self.handle_transcripts(payload).await,
            transcript_records::v1::WIRE => self.handle_transcript_records(payload).await,
            transcript_record::v1::WIRE => self.handle_transcript_record(payload).await,
            artifacts::v1::WIRE => self.handle_artifacts(payload).await,
            artifact_read::v1::WIRE => self.handle_artifact_read(payload).await,
            other => anyhow::bail!("unknown agy command: {other}"),
        }
    }
}
