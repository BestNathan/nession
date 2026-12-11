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

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use nession_common::extension::{
    AgentExtension, ExtensionContext, ExtensionEnvSensitivity, ExtensionEnvValueType,
    ExtensionNativeEnvDefault, ExtensionSessionEnvContribution, ExtensionUserEnvConfig,
};
use nession_protocol::{IdentityError, ProtocolDescriptor};
use serde_json::Value;

use crate::artifacts::{list_artifacts, read_artifact_chunk, resolve_artifact_root};
use crate::binding::{resolve_binding_and_activity, AgyBindingState};
use crate::compat::{find_agy_in_path, probe_session_runtime, AvailabilityState};
use crate::conversations::{
    list_conversations_via_cli, read_auxiliary_history_jsonl, IndexCompleteness,
    DEFAULT_CONVERSATION_LIMIT,
};
use crate::process::{filter_session_agy_processes, AgyRuntimeSummary};
use crate::projection::{
    project_conversation_page, select_preferred_transcript, ConversationProjectionRead,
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
    artifact_read, artifacts, conversations, messages, status, transcript_record,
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
}

impl AgyAgentExtension {
    pub fn new(context: Arc<dyn AgySessionContext>) -> Self {
        Self {
            context,
            extension_context: None,
        }
    }

    /// Construct the AGY extension with its host-injected durable data root
    /// (`$NESSION_HOME/agent/plugins/agy/`) (#5238).
    pub fn with_extension_context(
        context: Arc<dyn AgySessionContext>,
        extension_context: ExtensionContext,
    ) -> Self {
        Self {
            context,
            extension_context: Some(extension_context),
        }
    }

    /// Host-injected durable extension context, when composed by the Agent host.
    pub fn extension_context(&self) -> Option<&ExtensionContext> {
        self.extension_context.as_ref()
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
            user_configs: vec![ExtensionUserEnvConfig {
                key: AGY_ACCOUNT_ENV_KEY.to_string(),
                value_type: ExtensionEnvValueType::OpaqueString,
                sensitivity: ExtensionEnvSensitivity::NonSecret,
                description: "Non-secret opaque AGY account alias/id selected for this Session"
                    .to_string(),
            }],
        }
    }

    async fn handle_command(&self, command: &str, payload: Value) -> anyhow::Result<Value> {
        match command {
            status::v1::WIRE => self.handle_status(payload).await,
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
