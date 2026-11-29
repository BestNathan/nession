//! The Claude Code extension on the agent side: the erased dispatcher boundary
//! for this provider (`#678`).
//!
//! Handles `claude-code.list`, `claude-code.read`, `claude-code.conversations`,
//! `claude-code.messages`, `claude-code.transcripts`,
//! `claude-code.transcript-items` (legacy semantic projection),
//! `claude-code.transcript-records` and `claude-code.transcript-record`
//! (#3726 raw access), relayed from the server via CommandBroker.
//! Each operation decodes its typed request once and answers with the contract's
//! typed response, so `Value` lives only at the dispatcher edge — the same
//! shape `nession-git` uses, for the same reason.
//!
//! ## This provider's failure vocabulary is its own
//!
//! `nession-git` answers failures as `state: unavailable | not_a_repository |
//! error`; this one answers `{ error: "access_denied" }` and
//! `{ available: false }`. Two vocabularies for one concept is a real cost —
//! the Web client branches on both — but unifying them is a wire change that
//! needs a new contract version and a client update together, so this migration
//! types what ships rather than changing it in passing.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use nession_common::extension::AgentExtension;
use nession_protocol::{IdentityError, ProtocolDescriptor};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tracing::debug;

use crate::conversation;
use crate::conversation_reader::{
    ResourceConversationItem, ResourceConversationsRequest, ResourceConversationsResponse,
    ResourceMessagesRequest, ResourceMessagesResponse, ResourceReadState,
};
use crate::conversation_resource::{self, ListingError, ProviderRoots, ResolvedConversation};
use crate::mcp;
use crate::memory;
use crate::messages;
use crate::protocol::conversations::v1::{
    ConversationActivityV1, ConversationBindingV1, ConversationItemV1, ConversationsRequestV1,
    ConversationsResponseV1, ConversationsStateV1,
};
use crate::protocol::list::{ListRequestV1, ListResponseV1};
use crate::protocol::mcp_connect::v1::McpConnectRequestV1;
use crate::protocol::mcp_mutate::v1::McpMutateRequestV1;
use crate::protocol::mcp_server::v1::McpServerRequestV1;
use crate::protocol::mcp_servers::v1::McpServersRequestV1;
use crate::protocol::memory::v1::{MemoryRequestV1, MemoryResponseV1, MemoryStateV1};
use crate::protocol::memory_read::v1::MemoryReadRequestV1;
use crate::protocol::messages::v1::{MessagesRequestV1, MessagesResponseV1, MessagesStateV1};
use crate::protocol::read::{ReadFailureV1, ReadOkV1, ReadRequestV1, ReadResponseV1, Scope};
use crate::protocol::transcript_items::v1::{
    TranscriptItemsRequestV1, TranscriptItemsResponseV1, TranscriptItemsStateV1,
    TranscriptParseStatsV1,
};
use crate::protocol::transcript_record::v1::{
    TranscriptRecordRequestV1, TranscriptRecordResponseV1, TranscriptRecordStateV1,
};
use crate::protocol::transcript_records::v1::{
    TranscriptRecordV1, TranscriptRecordsRequestV1, TranscriptRecordsResponseV1,
    TranscriptRecordsStateV1,
};
use crate::protocol::transcripts::v1::{
    TranscriptBindingV1, TranscriptItemV1, TranscriptKindV1, TranscriptsRequestV1,
    TranscriptsResponseV1, TranscriptsStateV1,
};
use crate::protocol::{
    conversations, list, mcp_connect, mcp_mutate, mcp_server, mcp_servers,
    memory as memory_protocol, memory_read, messages as messages_protocol, read, transcript_items,
    transcript_record, transcript_records, transcripts,
};
use crate::records;
use crate::resolution;
use crate::scanner;
use crate::security;
use crate::session_context::SessionContext;
use crate::transcript;

/// The one place a `Value` becomes a contract.
///
/// A malformed payload is answered rather than propagated, so the caller's
/// correlation id stays alive — a request that never gets a reply reads to the
/// UI as a hang, not an error.
fn decode<T: DeserializeOwned>(payload: Value) -> Result<T, ReadFailureV1> {
    serde_json::from_value(payload).map_err(|e| ReadFailureV1::new(format!("bad_request: {e}")))
}

/// The Claude Code extension on the agent side.
pub struct ClaudeCodeAgentExtension {
    /// The host's session knowledge, injected at construction.
    ///
    /// Required rather than defaulted: a provider built without it cannot
    /// resolve any session, which is indistinguishable from one whose sessions
    /// have no conversations — and telling those two apart is the point of this
    /// capability (`#1005` constraint 1). A host that has to pass something
    /// cannot pass nothing by accident.
    context: Arc<dyn SessionContext>,
}

impl ClaudeCodeAgentExtension {
    pub fn new(context: Arc<dyn SessionContext>) -> Self {
        Self { context }
    }

    /// Resolve the `.claude/` directory a scope names.
    ///
    /// `None` is "there is no such directory", which both operations answer as
    /// a state rather than an error.
    async fn claude_root(&self, scope: Scope, session_id: Option<&str>) -> Option<PathBuf> {
        match scope {
            Scope::Global => security::claude_home_dir(),
            Scope::Project => self.resolve_project_claude_dir(session_id).await,
        }
    }

    async fn handle_list(&self, payload: Value) -> anyhow::Result<Value> {
        let request: ListRequestV1 = match decode(payload) {
            Ok(request) => request,
            Err(failure) => return Ok(serde_json::to_value(failure)?),
        };

        let Some(root) = self
            .claude_root(request.scope, request.session_id.as_deref())
            .await
            .filter(|dir| dir.exists())
        else {
            return Ok(serde_json::to_value(ListResponseV1::unavailable())?);
        };

        let mut categories = scanner::scan_claude_dir(&root);

        // History is only available at global scope: it lives under
        // `projects/*/`, which is a machine-wide record rather than a project's.
        if request.scope == Scope::Project {
            categories.retain(|c| c.name != "History");
        }

        Ok(serde_json::to_value(ListResponseV1::listing(categories))?)
    }

    async fn handle_read(&self, payload: Value) -> anyhow::Result<Value> {
        let request: ReadRequestV1 = match decode(payload) {
            Ok(request) => request,
            Err(failure) => return Ok(serde_json::to_value(failure)?),
        };

        Ok(serde_json::to_value(self.read(request).await)?)
    }

    /// The read itself, as a typed response.
    ///
    /// Split out from the handler so the security decisions and the pagination
    /// are readable in one place, and so the `?`-free path is obvious: every
    /// refusal here is a value the contract has a shape for.
    async fn read(&self, request: ReadRequestV1) -> ReadResponseV1 {
        if !security::is_path_allowed(&request.path) {
            return ReadResponseV1::Failed(ReadFailureV1::new("access_denied"));
        }

        let Some(root) = self
            .claude_root(request.scope, request.session_id.as_deref())
            .await
        else {
            return ReadResponseV1::Failed(ReadFailureV1::new("not_found"));
        };

        read_within(&root, &request.path, request.offset, request.limit)
    }

    /// Answer `claude-code.memory` (#2689).
    ///
    /// The repository is derived from the Session's own working directory. A
    /// Session that is not in a Git repository follows Claude Code's documented
    /// project-root fallback; there is no machine-wide scan and no project
    /// picker to fall back to.
    async fn handle_memory(&self, payload: Value) -> anyhow::Result<Value> {
        let request: MemoryRequestV1 = match decode(payload) {
            Ok(request) => request,
            Err(failure) => {
                return Ok(serde_json::to_value(MemoryResponseV1::with_error(
                    MemoryStateV1::Error,
                    format!("bad_request: {}", failure.error),
                ))?)
            }
        };

        Ok(serde_json::to_value(self.memory(request).await)?)
    }

    async fn memory(&self, request: MemoryRequestV1) -> MemoryResponseV1 {
        let Some(cwd) = self.context.session_cwd(&request.session_id).await else {
            return MemoryResponseV1::bare(MemoryStateV1::Unavailable);
        };
        let config = self
            .context
            .session_claude_config(&request.session_id)
            .await;

        match memory::resolve(&cwd, config.as_ref()) {
            memory::Resolution::Ready {
                repository,
                memory_directory,
            } => {
                let (root, kind) = repository.describe();
                let at = memory_directory.to_string_lossy().into_owned();
                match memory::scan(&memory_directory) {
                    memory::Scan::Missing => MemoryResponseV1::bare(MemoryStateV1::NoMemory)
                        .describing(root, kind)
                        .at(at),
                    memory::Scan::Error(error) => {
                        MemoryResponseV1::with_error(MemoryStateV1::Error, error)
                            .describing(root, kind)
                            .at(at)
                    }
                    memory::Scan::Files { files, truncated } => MemoryResponseV1 {
                        state: MemoryStateV1::Ready,
                        files,
                        truncated,
                        ..MemoryResponseV1::bare(MemoryStateV1::Ready)
                            .describing(root, kind)
                            .at(at)
                    },
                }
            }
            memory::Resolution::Unavailable => MemoryResponseV1::bare(MemoryStateV1::Unavailable),
            memory::Resolution::Disabled => MemoryResponseV1::bare(MemoryStateV1::Disabled),
            memory::Resolution::UnsupportedOverride(reason) => {
                MemoryResponseV1::with_error(MemoryStateV1::UnsupportedOverride, reason)
            }
            memory::Resolution::Error(reason) => {
                MemoryResponseV1::with_error(MemoryStateV1::Error, reason)
            }
        }
    }

    /// Answer `claude-code.memory-read` (#2689).
    ///
    /// The root is re-resolved from the Session on every call: a client may
    /// name a relative file path, never a directory. The rest of the read is
    /// [`read_within`], the same bounded, canonicalised path `claude-code.read`
    /// uses.
    async fn handle_memory_read(&self, payload: Value) -> anyhow::Result<Value> {
        let request: MemoryReadRequestV1 = match decode(payload) {
            Ok(request) => request,
            Err(failure) => return Ok(serde_json::to_value(failure)?),
        };

        Ok(serde_json::to_value(self.memory_read(request).await)?)
    }

    async fn memory_read(&self, request: MemoryReadRequestV1) -> ReadResponseV1 {
        if !security::is_memory_path_allowed(&request.path) {
            return ReadResponseV1::Failed(ReadFailureV1::new("access_denied"));
        }

        let Some(cwd) = self.context.session_cwd(&request.session_id).await else {
            return ReadResponseV1::Failed(ReadFailureV1::new("unavailable"));
        };
        let config = self
            .context
            .session_claude_config(&request.session_id)
            .await;

        match memory::resolve(&cwd, config.as_ref()) {
            memory::Resolution::Ready {
                memory_directory, ..
            } => {
                let resolved = memory_directory.to_string_lossy();
                if resolved != request.memory_directory {
                    // The Session's repository (or its effective Claude
                    // configuration) moved between the snapshot and this read.
                    // Opening the new directory under the old list would show
                    // another repository's memory; the caller re-lists instead.
                    return ReadResponseV1::Failed(ReadFailureV1::new("stale_memory"));
                }
                read_within(
                    &memory_directory,
                    &request.path,
                    request.offset,
                    request.limit,
                )
            }
            memory::Resolution::Unavailable => {
                ReadResponseV1::Failed(ReadFailureV1::new("unavailable"))
            }
            memory::Resolution::Disabled => ReadResponseV1::Failed(ReadFailureV1::new("disabled")),
            memory::Resolution::UnsupportedOverride(_) => {
                ReadResponseV1::Failed(ReadFailureV1::new("unsupported_override"))
            }
            memory::Resolution::Error(_) => {
                ReadResponseV1::Failed(ReadFailureV1::new("resolution_error"))
            }
        }
    }

    /// Resolve the project-level `.claude/` directory from a session_id.
    ///
    /// This used to answer `None` unconditionally, with a comment saying a
    /// session's working directory was not available. **That had stopped being
    /// true**: the agent asks tmux for `#{pane_current_path}` and has for a
    /// while, which `#1005`'s background notes. The limitation was in this
    /// provider's reach, not in the host — so project scope answers `not_found`
    /// now only when the host genuinely cannot name a directory.
    async fn resolve_project_claude_dir(&self, session_id: Option<&str>) -> Option<PathBuf> {
        let cwd = self.context.session_cwd(session_id?).await?;
        Some(PathBuf::from(cwd).join(".claude"))
    }

    /// Answer `claude-code.conversations` (#1222).
    ///
    /// **The list is the answer.** The retired unit resolved one conversation —
    /// the caller's pick, or the binding, or nothing with an `ambiguous` state —
    /// and that unit's whole failure mode was the resolving. This one reports:
    /// the Session's conversations — strict-cwd candidates plus the
    /// conversations its own reports name (#4664 D4) — and the current binding
    /// when reported evidence resolves to one. What gets opened, and whether,
    /// is the caller's decision, made through `claude-code.messages`.
    async fn handle_conversations(&self, payload: Value) -> anyhow::Result<Value> {
        let request: ConversationsRequestV1 = match serde_json::from_value(payload) {
            Ok(request) => request,
            // Answered rather than propagated, like every other decode here: a
            // request that never gets a reply reads as a hang.
            Err(e) => {
                return Ok(serde_json::to_value(ConversationsResponseV1::error(
                    format!("bad_request: {e}"),
                ))?)
            }
        };

        // No host answer means cannot-say, never a guess. `Unavailable` rather
        // than an empty list: nothing is wrong with the directory, the scope
        // itself is out of reach — and an empty list is a claim about the cwd.
        let Some(resolved) = resolution::resolve(self.context.as_ref(), &request.session_id).await
        else {
            return Ok(serde_json::to_value(ConversationsResponseV1::bare(
                ConversationsStateV1::Unavailable,
            ))?);
        };
        let cwd = resolved.cwd.clone();
        let found = resolved.conversations;

        // The binding is the current reported conversation (#4664 D2): the
        // freshest evidence — the live verified observation, then the latest
        // lifecycle report — resolved by identity rather than filtered against
        // the cwd candidates. A report that resolves to no transcript is
        // absent; one that resolves is always among `found`, because the union
        // is structural in the resolution owner.
        let binding = match resolved.current {
            Some(bound) => Some(ConversationBindingV1 {
                conversation_id: bound.claude_session_id.clone(),
                activity: activity_of(
                    self.context
                        .session_claude_active(&request.session_id)
                        .await,
                    true,
                ),
            }),
            None => None,
        };

        // A continuation belongs to this exact directory snapshot. An offset
        // by itself is unsafe because updated_at is mutable: a conversation can
        // move across an already-consumed boundary between two page requests.
        // The revision makes that movement detectable rather than silently
        // losing the row (#1363 round 7).
        let revision = conversation_listing_revision(&found, binding.as_ref());
        let start = match &request.cursor {
            Some(raw) => match raw.rsplit_once(':') {
                Some((cursor_revision, _)) if cursor_revision != revision => {
                    return Ok(serde_json::to_value(ConversationsResponseV1::error(
                        "listing_changed",
                    ))?)
                }
                Some((_, raw_index)) => match raw_index.parse::<usize>() {
                    Ok(index) if index <= found.len() => index,
                    _ => {
                        return Ok(serde_json::to_value(ConversationsResponseV1::error(
                            "cursor is not a position in this list",
                        ))?)
                    }
                },
                None => {
                    return Ok(serde_json::to_value(ConversationsResponseV1::error(
                        "cursor is not a position in this list",
                    ))?)
                }
            },
            None => 0,
        };

        let limit = ConversationsResponseV1::page_limit(request.limit) as usize;
        let items: Vec<ConversationItemV1> = found
            .iter()
            .skip(start)
            .take(limit)
            .map(conversation_item)
            .collect();
        let end = start + items.len();
        let has_more = end < found.len();

        Ok(serde_json::to_value(ConversationsResponseV1 {
            state: ConversationsStateV1::Ready,
            cwd: Some(cwd),
            items,
            binding,
            next_cursor: has_more.then(|| format!("{revision}:{end}")),
            has_more,
            error: None,
        })?)
    }

    /// Answer `claude-code.transcripts` (#1234).
    ///
    /// The conversation unit's sibling, and the same shape of answer for the
    /// same reason: **the list is the answer**. What differs is *what* is
    /// listed — [`conversation::transcripts_at`] includes the subagents a
    /// session spawned, which the conversation list deliberately does not. That
    /// is the same cwd-scoped candidate list over a wider set of files, not a
    /// second selection mechanism.
    async fn handle_transcripts(&self, payload: Value) -> anyhow::Result<Value> {
        let request: TranscriptsRequestV1 = match serde_json::from_value(payload) {
            Ok(request) => request,
            // Answered rather than propagated, like every other decode here: a
            // request that never gets a reply reads as a hang.
            Err(e) => {
                return Ok(serde_json::to_value(TranscriptsResponseV1::error(
                    format!("bad_request: {e}"),
                ))?)
            }
        };

        // No host answer means cannot-say, never a guess. `Unavailable` rather
        // than an empty list: an empty list is a claim about the cwd.
        let Some(resolved) = resolution::resolve(self.context.as_ref(), &request.session_id).await
        else {
            return Ok(serde_json::to_value(TranscriptsResponseV1::bare(
                TranscriptsStateV1::Unavailable,
            ))?);
        };
        let cwd = resolved.cwd.clone();
        let found = resolved.transcripts();

        // The current reported transcript, exactly as the conversation unit
        // reports it (#4664 D2): resolved by identity, a member of `found`.
        let binding = match resolved.current {
            Some(bound) => Some(TranscriptBindingV1 {
                transcript_id: bound.claude_session_id.clone(),
                activity: activity_of(
                    self.context
                        .session_claude_active(&request.session_id)
                        .await,
                    true,
                ),
            }),
            None => None,
        };

        let start = match &request.cursor {
            Some(raw) => match raw.parse::<usize>() {
                Ok(index) if index <= found.len() => index,
                _ => {
                    return Ok(serde_json::to_value(TranscriptsResponseV1::error(
                        "cursor is not a position in this list",
                    ))?)
                }
            },
            None => 0,
        };

        let limit = TranscriptsResponseV1::page_limit(request.limit) as usize;
        let items: Vec<TranscriptItemV1> = found
            .iter()
            .skip(start)
            .take(limit)
            .map(transcript_item)
            .collect();
        let end = start + items.len();
        let has_more = end < found.len();

        Ok(serde_json::to_value(TranscriptsResponseV1 {
            state: TranscriptsStateV1::Ready,
            cwd: Some(cwd),
            items,
            binding,
            next_cursor: has_more.then(|| end.to_string()),
            has_more,
            error: None,
        })?)
    }

    /// Answer `claude-code.transcript-items` (#1234).
    ///
    /// One explicitly named transcript, or `not_found` — the same ban on
    /// substitution the message unit applies, and for the same reason: the
    /// caller named one, and handing them the binding's, the newest, or the only
    /// transcript answers a question they did not ask, with no way to notice.
    ///
    /// The id is looked up among `transcripts_at`, so a subagent's transcript is
    /// readable by its own id and not only through its session.
    async fn handle_transcript_items(&self, payload: Value) -> anyhow::Result<Value> {
        let request: TranscriptItemsRequestV1 = match serde_json::from_value(payload) {
            Ok(request) => request,
            Err(e) => {
                return Ok(serde_json::to_value(TranscriptItemsResponseV1::error(
                    format!("bad_request: {e}"),
                ))?)
            }
        };

        let Some(resolved) = resolution::resolve(self.context.as_ref(), &request.session_id).await
        else {
            return Ok(serde_json::to_value(TranscriptItemsResponseV1::bare(
                TranscriptItemsStateV1::Unavailable,
            ))?);
        };

        let found = resolved.transcripts();
        let Some(chosen) = found
            .iter()
            .find(|t| t.claude_session_id == request.transcript_id)
            .cloned()
        else {
            // Not an error: the transcript can have been deleted, or it can
            // belong to a directory this session has no report for. It is
            // simply not here, and nothing else stands in for it.
            return Ok(serde_json::to_value(TranscriptItemsResponseV1::bare(
                TranscriptItemsStateV1::NotFound,
            ))?);
        };

        let offset = match &request.cursor {
            Some(raw) => match raw.parse::<u64>() {
                Ok(offset) => offset,
                Err(_) => {
                    return Ok(serde_json::to_value(TranscriptItemsResponseV1::error(
                        "cursor is not a position in this transcript",
                    ))?)
                }
            },
            // `u64::MAX` is "the end of the file", which the reader clamps.
            None => u64::MAX,
        };

        let limit = TranscriptItemsResponseV1::page_limit(request.limit);
        let page = match read_transcript_page_blocking(chosen.clone(), offset, limit).await {
            Ok(page) => page,
            Err(ReadFailure::Read(e)) => {
                debug!("claude-code transcript read failed: {e}");
                return Ok(serde_json::to_value(TranscriptItemsResponseV1::error(
                    "the transcript could not be read",
                ))?);
            }
            Err(ReadFailure::Task(e)) => {
                debug!("claude-code transcript read task failed: {e}");
                return Ok(serde_json::to_value(TranscriptItemsResponseV1::error(
                    "the transcript read did not complete",
                ))?);
            }
        };

        // Live only while the Session's current reported conversation is *this*
        // transcript, exactly as the message unit reports it (#4664 D2).
        let is_bound = resolved
            .current
            .as_ref()
            .is_some_and(|b| b.claude_session_id == chosen.claude_session_id);
        let activity = activity_of(
            self.context
                .session_claude_active(&request.session_id)
                .await,
            is_bound,
        );

        Ok(serde_json::to_value(TranscriptItemsResponseV1 {
            state: TranscriptItemsStateV1::Ready,
            transcript: Some(transcript_item(&chosen)),
            activity: Some(activity),
            items: page.items,
            next_cursor: page.next_offset.map(|offset| offset.to_string()),
            has_more: page.has_more,
            partial_tail: page.partial_tail,
            stats: Some(TranscriptParseStatsV1 {
                raw_records: page.stats.raw_records,
                recognized_records: page.stats.recognized_records,
                metadata_absorbed: page.stats.metadata_absorbed,
                unknown_records: page.stats.unknown_records,
                invalid_records: page.stats.invalid_records,
            }),
            error: None,
        })?)
    }

    /// Answer `claude-code.transcript-records` (#3726).
    ///
    /// One explicitly named transcript, one page of **raw JSONL lines**. The
    /// provider reads the lines and nothing else: it does not classify them,
    /// parse nested content or pair tool calls with results. Those are frontend
    /// rendering decisions, and keeping them there is what makes every physical
    /// record visible regardless of what this version understands.
    ///
    /// A cursor names both the transcript and the byte range of the page it
    /// was issued with. A cursor from another transcript, or one whose page
    /// was rewritten, is `stale_cursor` and carries no records, so stale
    /// offsets are never applied to different bytes.
    async fn handle_transcript_records(&self, payload: Value) -> anyhow::Result<Value> {
        let request: TranscriptRecordsRequestV1 = match serde_json::from_value(payload) {
            Ok(request) => request,
            Err(e) => {
                return Ok(serde_json::to_value(TranscriptRecordsResponseV1::error(
                    format!("bad_request: {e}"),
                ))?)
            }
        };

        let Some(resolved) = resolution::resolve(self.context.as_ref(), &request.session_id).await
        else {
            return Ok(serde_json::to_value(TranscriptRecordsResponseV1::bare(
                TranscriptRecordsStateV1::Unavailable,
            ))?);
        };

        let found = resolved.transcripts();
        let Some(chosen) = found
            .iter()
            .find(|t| t.claude_session_id == request.transcript_id)
            .cloned()
        else {
            return Ok(serde_json::to_value(TranscriptRecordsResponseV1::bare(
                TranscriptRecordsStateV1::NotFound,
            ))?);
        };

        let cursor = match &request.cursor {
            None => None,
            Some(raw) => match records::decode_ref(raw) {
                Some(records::Reference::Cursor(cursor))
                    if cursor.transcript_id == request.transcript_id =>
                {
                    Some(cursor)
                }
                // A cursor this provider did not issue, or one issued for a
                // different transcript, names no page here. Fail closed rather
                // than reading whichever transcript happens to be selected.
                _ => {
                    return Ok(serde_json::to_value(TranscriptRecordsResponseV1::bare(
                        TranscriptRecordsStateV1::StaleCursor,
                    ))?)
                }
            },
        };

        let limit = TranscriptRecordsResponseV1::page_limit(request.limit);
        let has_cursor = request.cursor.is_some();
        let page = match read_raw_page_blocking(chosen.clone(), cursor, limit).await {
            Ok(page) => page,
            // The reader reports every unusable cursor as `InvalidInput`; the
            // caller asked to continue from a boundary this file no longer has.
            Err(ReadFailure::Read(e))
                if has_cursor && e.kind() == std::io::ErrorKind::InvalidInput =>
            {
                return Ok(serde_json::to_value(TranscriptRecordsResponseV1::bare(
                    TranscriptRecordsStateV1::StaleCursor,
                ))?);
            }
            Err(ReadFailure::Read(e)) => {
                debug!("claude-code raw transcript read failed: {e}");
                return Ok(serde_json::to_value(TranscriptRecordsResponseV1::error(
                    "the transcript could not be read",
                ))?);
            }
            Err(ReadFailure::Task(e)) => {
                debug!("claude-code raw transcript read task failed: {e}");
                return Ok(serde_json::to_value(TranscriptRecordsResponseV1::error(
                    "the transcript read did not complete",
                ))?);
            }
        };

        let is_bound = resolved
            .current
            .as_ref()
            .is_some_and(|b| b.claude_session_id == chosen.claude_session_id);
        let activity = activity_of(
            self.context
                .session_claude_active(&request.session_id)
                .await,
            is_bound,
        );

        let records: Vec<TranscriptRecordV1> = page
            .records
            .into_iter()
            .map(|record| TranscriptRecordV1 {
                record_ref: records::encode_record_ref(
                    &chosen.claude_session_id,
                    record.offset,
                    record.fingerprint,
                ),
                offset: record.offset,
                size_bytes: record.size_bytes,
                raw: record.raw,
            })
            .collect();

        Ok(serde_json::to_value(TranscriptRecordsResponseV1 {
            state: TranscriptRecordsStateV1::Ready,
            transcript: Some(transcript_item(&chosen)),
            activity: Some(activity),
            records,
            next_cursor: page.next_cursor.as_ref().map(records::encode_cursor),
            has_more: page.has_more,
            partial_tail: page.partial_tail,
            error: None,
        })?)
    }

    /// Answer `claude-code.transcript-record` (#3726).
    ///
    /// The bounded full-record read for a page placeholder. The opaque
    /// reference carries the transcript identity, byte offset and a
    /// fingerprint of the line's bytes; the identity is resolved against the
    /// Session's authorized transcripts before anything is opened, and the
    /// fingerprint is re-checked before any bytes are returned.
    async fn handle_transcript_record(&self, payload: Value) -> anyhow::Result<Value> {
        let request: TranscriptRecordRequestV1 = match serde_json::from_value(payload) {
            Ok(request) => request,
            Err(e) => {
                return Ok(serde_json::to_value(TranscriptRecordResponseV1::error(
                    format!("bad_request: {e}"),
                ))?)
            }
        };

        let Some(records::Reference::Record(decoded)) = records::decode_ref(&request.record_ref)
        else {
            return Ok(serde_json::to_value(TranscriptRecordResponseV1::bare(
                TranscriptRecordStateV1::NotFound,
            ))?);
        };

        let Some(resolved) = resolution::resolve(self.context.as_ref(), &request.session_id).await
        else {
            return Ok(serde_json::to_value(TranscriptRecordResponseV1::bare(
                TranscriptRecordStateV1::Unavailable,
            ))?);
        };

        let found = resolved.transcripts();
        let Some(chosen) = found
            .iter()
            .find(|t| t.claude_session_id == decoded.transcript_id)
            .cloned()
        else {
            // The reference does not name a transcript visible to this Session.
            // Never fall back to the transcript that happens to be bound.
            return Ok(serde_json::to_value(TranscriptRecordResponseV1::bare(
                TranscriptRecordStateV1::NotFound,
            ))?);
        };

        let limit = TranscriptRecordResponseV1::chunk_limit(request.limit);
        let chunk = match read_record_blocking(
            chosen,
            decoded.fingerprint,
            decoded.offset,
            request.offset.unwrap_or(0),
            limit,
        )
        .await
        {
            Ok(chunk) => chunk,
            Err(ReadFailure::Read(e)) => {
                debug!("claude-code raw record read failed: {e}");
                return Ok(serde_json::to_value(TranscriptRecordResponseV1::error(
                    "the record could not be read",
                ))?);
            }
            Err(ReadFailure::Task(e)) => {
                debug!("claude-code raw record read task failed: {e}");
                return Ok(serde_json::to_value(TranscriptRecordResponseV1::error(
                    "the record read did not complete",
                ))?);
            }
        };

        match chunk {
            records::RecordRead::Ready {
                raw,
                offset,
                size_bytes,
                has_more,
                next_offset,
            } => Ok(serde_json::to_value(TranscriptRecordResponseV1 {
                state: TranscriptRecordStateV1::Ready,
                record_ref: Some(request.record_ref),
                raw: Some(raw),
                offset: Some(offset),
                size_bytes: Some(size_bytes),
                has_more: Some(has_more),
                next_offset: Some(next_offset),
                error: None,
            })?),
            records::RecordRead::StaleGeneration => Ok(serde_json::to_value(
                TranscriptRecordResponseV1::bare(TranscriptRecordStateV1::StaleGeneration),
            )?),
            records::RecordRead::NotFound => Ok(serde_json::to_value(
                TranscriptRecordResponseV1::bare(TranscriptRecordStateV1::NotFound),
            )?),
        }
    }

    /// Answer `claude-code.messages` (#1222).
    ///
    /// One explicitly named conversation, or `not_found`. **Never a
    /// substitute**: the caller named one conversation, and handing them the
    /// binding's, the newest, or the only one answers a question they did not
    /// ask — with no way for them to notice (`#1005` decision 3, made
    /// structural by `#1222`).
    async fn handle_messages(&self, payload: Value) -> anyhow::Result<Value> {
        let request: MessagesRequestV1 = match serde_json::from_value(payload) {
            Ok(request) => request,
            Err(e) => {
                return Ok(serde_json::to_value(MessagesResponseV1::error(format!(
                    "bad_request: {e}"
                )))?)
            }
        };

        let Some(resolved) = resolution::resolve(self.context.as_ref(), &request.session_id).await
        else {
            return Ok(serde_json::to_value(MessagesResponseV1::bare(
                MessagesStateV1::Unavailable,
            ))?);
        };

        // The named id resolves among the Session's conversations — strict-cwd
        // candidates plus its own reports (#4664 D7) — so a reported
        // conversation whose cwd drifted stays readable. An id this session
        // has no evidence for is still not here, and nothing stands in for it.
        let found = resolved.conversations;
        let Some(chosen) = found
            .iter()
            .find(|c| c.claude_session_id == request.conversation_id)
            .cloned()
        else {
            // An unknown id is not an error: the conversation can have been
            // deleted, or it can belong to a directory this session has no
            // report for. It is simply not here, and nothing else stands
            // in for it.
            return Ok(serde_json::to_value(MessagesResponseV1::bare(
                MessagesStateV1::NotFound,
            ))?);
        };

        let offset = match &request.cursor {
            Some(raw) => match raw.parse::<u64>() {
                Ok(offset) => offset,
                Err(_) => {
                    return Ok(serde_json::to_value(MessagesResponseV1::error(
                        "cursor is not a position in this conversation",
                    ))?)
                }
            },
            // `u64::MAX` is "the end of the file", which `read_page` clamps —
            // how "no cursor" is expressed without a second field that could
            // disagree with the first.
            None => u64::MAX,
        };

        let limit = MessagesResponseV1::page_limit(request.limit);
        let page = match read_page_blocking(chosen.clone(), offset, limit).await {
            Ok(page) => page,
            Err(ReadFailure::Read(e)) => {
                debug!("claude-code messages read failed: {e}");
                return Ok(serde_json::to_value(MessagesResponseV1::error(
                    "the transcript could not be read",
                ))?);
            }
            Err(ReadFailure::Task(e)) => {
                debug!("claude-code messages read task failed: {e}");
                return Ok(serde_json::to_value(MessagesResponseV1::error(
                    "the transcript read did not complete",
                ))?);
            }
        };

        // Activity is a fact about this conversation relative to the Session:
        // it is live only while the Session is bound to *it* — reading the
        // conversation the binding does not name is reading a finished one,
        // whatever Claude is doing elsewhere.
        let is_bound = resolved
            .current
            .as_ref()
            .is_some_and(|b| b.claude_session_id == chosen.claude_session_id);
        let activity = activity_of(
            self.context
                .session_claude_active(&request.session_id)
                .await,
            is_bound,
        );

        Ok(serde_json::to_value(MessagesResponseV1 {
            state: MessagesStateV1::Ready,
            conversation: Some(conversation_item(&chosen)),
            activity: Some(activity),
            items: page.items,
            next_cursor: page.next_offset.map(|offset| offset.to_string()),
            has_more: page.has_more,
            partial_tail: page.partial_tail,
            skipped: page.skipped,
            error: None,
        })?)
    }

    /// Read one exact conversation id without a Session/cwd/binding gate
    /// (#4767).
    ///
    /// The resolver owns the authorized provider roots and identity check; this
    /// method only turns its outcome into the reader answer and reuses the same
    /// canonical page reader as `claude-code.messages`. A missing transcript is
    /// `not_found` here; the MCP Session selector upgrades that to `pending`
    /// when status named it as the current conversation, and never falls back.
    pub async fn read_resource_messages(
        &self,
        request: ResourceMessagesRequest,
    ) -> ResourceMessagesResponse {
        let config = match request.session_hint.as_deref() {
            Some(session) => self.context.session_claude_config(session).await,
            None => None,
        };
        // Root canonicalization and exact-id discovery are blocking filesystem
        // work. They run on the blocking pool so the per-Agent fan-out timeout
        // and the MCP tool deadline remain observable at an await boundary
        // instead of being blocked behind a synchronous scan.
        let roots = ProviderRoots::effective(config.as_ref());
        let conversation_id = request.conversation_id.clone();
        let resolved = match tokio::task::spawn_blocking(move || {
            conversation_resource::resolve_conversation_id(&conversation_id, &roots)
        })
        .await
        {
            Ok(resolved) => resolved,
            Err(error) => {
                return ResourceMessagesResponse::with_detail(
                    ResourceReadState::Unavailable,
                    format!("the resource lookup did not complete: {error}"),
                )
            }
        };
        let chosen = match resolved {
            ResolvedConversation::Found(chosen) => *chosen,
            ResolvedConversation::NotFound => {
                return ResourceMessagesResponse::bare(ResourceReadState::NotFound)
            }
            ResolvedConversation::Ambiguous { matches } => {
                return ResourceMessagesResponse::with_detail(
                    ResourceReadState::Ambiguous,
                    format!(
                        "conversation id is recorded by {matches} authorized Claude provider \
                         roots; it is not first-match selected"
                    ),
                )
            }
            ResolvedConversation::Unavailable { detail } => {
                return ResourceMessagesResponse::with_detail(
                    ResourceReadState::Unavailable,
                    detail,
                )
            }
        };

        let offset = match request.cursor.as_deref() {
            Some(raw) => match raw.parse::<u64>() {
                Ok(offset) => offset,
                Err(_) => {
                    return ResourceMessagesResponse::with_detail(
                        ResourceReadState::Error,
                        "cursor is not a position in this conversation",
                    )
                }
            },
            None => u64::MAX,
        };
        let limit = MessagesResponseV1::page_limit(request.limit);
        let page = match read_page_blocking(chosen.clone(), offset, limit).await {
            Ok(page) => page,
            Err(ReadFailure::Read(e)) => {
                debug!("claude-code resource read failed: {e}");
                return ResourceMessagesResponse::with_detail(
                    ResourceReadState::Error,
                    "the transcript could not be read",
                );
            }
            Err(ReadFailure::Task(e)) => {
                debug!("claude-code resource read task failed: {e}");
                return ResourceMessagesResponse::with_detail(
                    ResourceReadState::Error,
                    "the transcript read did not complete",
                );
            }
        };

        // Activity is display metadata, not resource visibility. The Activity
        // adapter's verified identity names the Session's current conversation;
        // a resource-first read never depends on that cache to find the file.
        let activity = match request.session_hint.as_deref() {
            Some(session) => {
                let verified = self
                    .context
                    .session_claude_verified_conversation(session)
                    .await;
                let is_bound = verified.as_deref() == Some(request.conversation_id.as_str());
                Some(activity_of(
                    self.context.session_claude_active(session).await,
                    is_bound,
                ))
            }
            None => None,
        };

        let item = conversation_item(&chosen);
        ResourceMessagesResponse {
            state: ResourceReadState::Ready,
            conversation: Some(ResourceConversationItem {
                id: item.id,
                cwd: item.cwd,
                updated_at: item.updated_at,
                title: item.title,
                preview: item.preview,
            }),
            activity,
            items: page.items,
            next_cursor: page.next_offset.map(|offset| offset.to_string()),
            has_more: page.has_more,
            partial_tail: page.partial_tail,
            skipped: page.skipped,
            detail: None,
        }
    }

    /// List authorized provider conversations (#4767).
    ///
    /// With no Session hint this is a resource listing over the effective
    /// provider roots; `cwd` is only an explicit filter. With a Session hint it
    /// is the documented Session-context compatibility view over the existing
    /// resolution owner — a filter, never the resource access gate.
    pub async fn read_resource_conversations(
        &self,
        request: ResourceConversationsRequest,
    ) -> ResourceConversationsResponse {
        let Some(session) = request.session_hint.as_deref() else {
            // The resource listing enumerates and head/tail-reads every
            // transcript in the authorized roots. Keep that blocking work off
            // the async worker so a large tree cannot defeat the fan-out/MCP
            // deadlines.
            let roots = ProviderRoots::effective(None);
            let cwd = request.cwd.clone();
            let cursor = request.cursor.clone();
            let limit = request.limit;
            let listing = tokio::task::spawn_blocking(move || {
                conversation_resource::list_conversations(
                    &roots,
                    cwd.as_deref(),
                    cursor.as_deref(),
                    limit,
                )
            })
            .await;
            return match listing {
                Ok(Ok(listing)) => {
                    let unreadable = listing.unreadable_locations;
                    let empty = listing.items.is_empty();
                    let state = if empty && unreadable > 0 {
                        ResourceReadState::Unavailable
                    } else {
                        ResourceReadState::Ready
                    };
                    let detail = (unreadable > 0).then(|| {
                        if empty {
                            format!(
                                "{unreadable} authorized provider location(s) could not be read"
                            )
                        } else {
                            format!(
                                "partial listing: {unreadable} provider location(s) could not be \
                                 read"
                            )
                        }
                    });
                    ResourceConversationsResponse {
                        state,
                        cwd: None,
                        binding: None,
                        items: listing.items.iter().map(resource_item).collect(),
                        next_cursor: listing.next_cursor,
                        has_more: listing.has_more,
                        revision: Some(listing.revision),
                        detail,
                    }
                }
                Ok(Err(ListingError::ListingChanged)) => ResourceConversationsResponse {
                    detail: Some("listing_changed".to_string()),
                    ..ResourceConversationsResponse::bare(ResourceReadState::Error)
                },
                Ok(Err(ListingError::InvalidCursor)) => ResourceConversationsResponse {
                    detail: Some("cursor is not a position in this listing".to_string()),
                    ..ResourceConversationsResponse::bare(ResourceReadState::Error)
                },
                Err(error) => ResourceConversationsResponse {
                    detail: Some(format!("the resource listing did not complete: {error}")),
                    ..ResourceConversationsResponse::bare(ResourceReadState::Unavailable)
                },
            };
        };

        let Some(resolved) = resolution::resolve(self.context.as_ref(), session).await else {
            return ResourceConversationsResponse::bare(ResourceReadState::Unavailable);
        };
        let mut found = resolved.conversations;
        if let Some(cwd) = request.cwd.as_deref() {
            found.retain(|conversation| conversation.cwd == cwd);
        }
        // The binding is a fact about the Session, so it stays beside the
        // items; a filter that removed it from this view also removes it here
        // rather than reporting an id the page does not carry.
        let active = self.context.session_claude_active(session).await;
        let binding = resolved.current.and_then(|bound| {
            found
                .iter()
                .any(|conversation| conversation.claude_session_id == bound.claude_session_id)
                .then(|| ConversationBindingV1 {
                    conversation_id: bound.claude_session_id.clone(),
                    activity: activity_of(active, true),
                })
        });
        let revision = conversation_listing_revision(&found, binding.as_ref());
        let start = match request.cursor.as_deref() {
            Some(raw) => match raw.rsplit_once(':') {
                Some((cursor_revision, _)) if cursor_revision != revision => {
                    return ResourceConversationsResponse {
                        detail: Some("listing_changed".to_string()),
                        ..ResourceConversationsResponse::bare(ResourceReadState::Error)
                    }
                }
                Some((_, raw_index)) => match raw_index.parse::<usize>() {
                    Ok(index) if index <= found.len() => index,
                    _ => {
                        return ResourceConversationsResponse {
                            detail: Some("cursor is not a position in this listing".to_string()),
                            ..ResourceConversationsResponse::bare(ResourceReadState::Error)
                        }
                    }
                },
                None => {
                    return ResourceConversationsResponse {
                        detail: Some("cursor is not a position in this listing".to_string()),
                        ..ResourceConversationsResponse::bare(ResourceReadState::Error)
                    }
                }
            },
            None => 0,
        };
        let limit = ConversationsResponseV1::page_limit(request.limit) as usize;
        let items: Vec<ResourceConversationItem> = found
            .iter()
            .skip(start)
            .take(limit)
            .map(resource_item)
            .collect();
        let end = start + items.len();
        let has_more = end < found.len();
        ResourceConversationsResponse {
            state: ResourceReadState::Ready,
            cwd: Some(resolved.cwd),
            binding,
            items,
            next_cursor: has_more.then(|| format!("{revision}:{end}")),
            has_more,
            revision: Some(revision),
            detail: None,
        }
    }

    /// Answer `claude-code.mcp-servers` (#3600).
    async fn handle_mcp_servers(&self, payload: Value) -> anyhow::Result<Value> {
        let request: McpServersRequestV1 = match serde_json::from_value(payload) {
            Ok(request) => request,
            Err(error) => {
                return Ok(serde_json::to_value(
                    crate::protocol::mcp_servers::v1::McpServersResponseV1::with_error(
                        crate::protocol::mcp_servers::v1::McpInventoryStateV1::Error,
                        format!("bad_request: {error}"),
                    ),
                )?)
            }
        };
        Ok(serde_json::to_value(
            mcp::servers(self.context.as_ref(), &request.session_id).await,
        )?)
    }

    /// Answer `claude-code.mcp-server` (#3600).
    async fn handle_mcp_server(&self, payload: Value) -> anyhow::Result<Value> {
        let request: McpServerRequestV1 = match serde_json::from_value(payload) {
            Ok(request) => request,
            Err(error) => {
                return Ok(serde_json::to_value(
                    crate::protocol::mcp_server::v1::McpServerResponseV1::with_error(
                        crate::protocol::mcp_server::v1::McpServerStateV1::Error,
                        format!("bad_request: {error}"),
                    ),
                )?)
            }
        };
        let session_id = request.session_id.clone();
        Ok(serde_json::to_value(
            mcp::server(self.context.as_ref(), &session_id, request).await,
        )?)
    }

    /// Answer `claude-code.mcp-mutate` (#3600).
    async fn handle_mcp_mutate(&self, payload: Value) -> anyhow::Result<Value> {
        let request: McpMutateRequestV1 = match serde_json::from_value(payload) {
            Ok(request) => request,
            Err(error) => {
                return Ok(serde_json::to_value(
                    crate::protocol::mcp_mutate::v1::McpMutateResponseV1::with_error(
                        crate::protocol::mcp_mutate::v1::McpMutationStateV1::Invalid,
                        crate::protocol::mcp_mutate::v1::McpWriteScopeV1::Local,
                        format!("bad_request: {error}"),
                    ),
                )?)
            }
        };
        let session_id = request.session_id.clone();
        Ok(serde_json::to_value(
            mcp::mutate(self.context.as_ref(), &session_id, request).await,
        )?)
    }

    /// Answer `claude-code.mcp-connect` (#3600).
    async fn handle_mcp_connect(&self, payload: Value) -> anyhow::Result<Value> {
        let request: McpConnectRequestV1 = match serde_json::from_value(payload) {
            Ok(request) => request,
            Err(error) => {
                return Ok(serde_json::to_value(
                    crate::protocol::mcp_connect::v1::McpConnectResponseV1::with_error(
                        crate::protocol::mcp_connect::v1::McpConnectStateV1::Error,
                        crate::protocol::mcp_connect::v1::McpConnectPreflightV1::bare(
                            crate::protocol::mcp_connect::v1::McpHostingModeV1::Agent,
                        ),
                        format!("bad_request: {error}"),
                    ),
                )?)
            }
        };
        let session_id = request.session_id.clone();
        Ok(serde_json::to_value(
            mcp::connect(self.context.as_ref(), &session_id, request).await,
        )?)
    }
}

/// Why a page could not be read.
///
/// Two arms because the two failures are different sentences to a reader: the
/// file was unreadable, or the blocking task that reads it did not complete.
enum ReadFailure {
    Read(std::io::Error),
    Task(tokio::task::JoinError),
}

/// Read a page off the async worker.
///
/// Driving the reader is synchronous file I/O, and this is how every blocking
/// read in this crate is kept off the async worker. `offset` is the end of the
/// page; `u64::MAX` means "the end of the file", which `read_page` clamps.
async fn read_page_blocking(
    conversation: conversation::Discovered,
    offset: u64,
    limit: u32,
) -> Result<messages::MessagesPage, ReadFailure> {
    tokio::task::spawn_blocking(move || {
        messages::read_page(&conversation, Some(offset), limit as usize)
    })
    .await
    .map_err(ReadFailure::Task)?
    .map_err(ReadFailure::Read)
}

/// Identity of one coherent conversation-directory snapshot.
///
/// The cursor carries this value together with its offset. Recomputing the
/// directory on every request is acceptable only because a continuation whose
/// facts/order changed is rejected and restarted by the shared runtime instead
/// of applying the old offset to a new sort order.
fn conversation_listing_revision(
    found: &[conversation::Discovered],
    binding: Option<&ConversationBindingV1>,
) -> String {
    let mut hasher = DefaultHasher::new();
    found.len().hash(&mut hasher);
    for item in found {
        item.claude_session_id.hash(&mut hasher);
        item.cwd.hash(&mut hasher);
        item.updated_at.hash(&mut hasher);
        item.title.hash(&mut hasher);
        item.preview.hash(&mut hasher);
    }
    binding.map(|item| &item.conversation_id).hash(&mut hasher);
    if let Some(binding) = binding {
        match binding.activity {
            ConversationActivityV1::Active => 1_u8,
            ConversationActivityV1::Inactive => 2_u8,
            ConversationActivityV1::Unknown => 3_u8,
        }
        .hash(&mut hasher);
    }
    format!("{:016x}", hasher.finish())
}

/// A discovered conversation as the wire item. The provider-internal
/// `claude_session_id` is the item's `id`: inside this provider's namespace the
/// longer name says nothing the shorter one does not.
fn resource_item(c: &conversation::Discovered) -> ResourceConversationItem {
    ResourceConversationItem {
        id: c.claude_session_id.clone(),
        cwd: c.cwd.clone(),
        updated_at: c.updated_at.clone(),
        title: c.title.clone(),
        preview: c.preview.clone(),
    }
}

fn conversation_item(c: &conversation::Discovered) -> ConversationItemV1 {
    ConversationItemV1 {
        id: c.claude_session_id.clone(),
        cwd: c.cwd.clone(),
        updated_at: c.updated_at.clone(),
        title: c.title.clone(),
        preview: c.preview.clone(),
    }
}

/// Read a transcript page off the async worker.
///
/// The sibling of `read_page_blocking`, and separate for the same reason the two
/// projections are: same I/O discipline, different answer.
async fn read_transcript_page_blocking(
    conversation: conversation::Discovered,
    offset: u64,
    limit: u32,
) -> Result<transcript::TranscriptPage, ReadFailure> {
    tokio::task::spawn_blocking(move || {
        transcript::read_page(&conversation, Some(offset), limit as usize)
    })
    .await
    .map_err(ReadFailure::Task)?
    .map_err(ReadFailure::Read)
}

/// Read a raw record page off the async worker.
async fn read_raw_page_blocking(
    conversation: conversation::Discovered,
    cursor: Option<records::Cursor>,
    limit: u32,
) -> Result<records::RawPage, ReadFailure> {
    tokio::task::spawn_blocking(move || {
        records::read_page(&conversation, cursor.as_ref(), limit as usize)
    })
    .await
    .map_err(ReadFailure::Task)?
    .map_err(ReadFailure::Read)
}

/// Read one raw record chunk off the async worker.
async fn read_record_blocking(
    conversation: conversation::Discovered,
    fingerprint: u64,
    line_offset: u64,
    chunk_offset: u64,
    chunk_limit: u32,
) -> Result<records::RecordRead, ReadFailure> {
    tokio::task::spawn_blocking(move || {
        records::read_record(
            &conversation,
            fingerprint,
            line_offset,
            chunk_offset,
            chunk_limit,
        )
    })
    .await
    .map_err(ReadFailure::Task)?
    .map_err(ReadFailure::Read)
}

/// A discovered transcript as the wire item. The provider-internal id is the
/// item's `id` for the same reason `conversation_item` does it: inside this
/// provider's namespace the longer name says nothing the shorter one does not.
fn transcript_item(t: &conversation::Discovered) -> TranscriptItemV1 {
    TranscriptItemV1 {
        id: t.claude_session_id.clone(),
        cwd: t.cwd.clone(),
        kind: match t.kind {
            conversation::TranscriptKind::Primary => TranscriptKindV1::Primary,
            conversation::TranscriptKind::Sidechain => TranscriptKindV1::Sidechain,
        },
        parent_id: t.parent_id.clone(),
        agent_id: t.agent_id.clone(),
        title: t.title.clone(),
        preview: t.preview.clone(),
        created_at: t.created_at.clone(),
        updated_at: t.updated_at.clone(),
    }
}

/// Whether a conversation is live, from the host's activity answer and whether
/// the Session is bound to it.
///
/// `active: None` is "the host cannot say", and it is reported as `Unknown`
/// rather than collapsed into either claim — presenting "we do not know" as
/// "finished" is exactly what the closed enum exists to prevent.
fn activity_of(active: Option<bool>, is_bound: bool) -> ConversationActivityV1 {
    match (active, is_bound) {
        (None, _) => ConversationActivityV1::Unknown,
        (Some(true), true) => ConversationActivityV1::Active,
        _ => ConversationActivityV1::Inactive,
    }
}

fn content_type_for(path: &str) -> &'static str {
    if path.ends_with(".json") {
        "json"
    } else if path.ends_with(".jsonl") {
        "jsonl"
    } else if path.ends_with(".md") {
        "markdown"
    } else {
        "text"
    }
}

/// Read one file under `root`, with the caller's path already allow-listed.
///
/// This is the single bounded read both `claude-code.read` and
/// `claude-code.memory-read` use. The security decisions are the important
/// part and must not be duplicated per unit:
///
/// - the joined path is canonicalised **before** the containment check, so a
///   symlink that leaves the tree is refused;
/// - the canonical root is what it is compared against, for the same reason;
/// - the file ceiling is checked before anything is read into memory;
/// - the byte range comes from [`read::chunk`], which clamps and saturates.
fn read_within(
    root: &std::path::Path,
    relative: &str,
    offset: u64,
    limit: Option<u64>,
) -> ReadResponseV1 {
    let Ok(full_path) = root.join(relative).canonicalize() else {
        return ReadResponseV1::Failed(ReadFailureV1::new("not_found"));
    };

    let Ok(canonical_root) = root.canonicalize() else {
        return ReadResponseV1::Failed(ReadFailureV1::new("not_found"));
    };
    if !full_path.starts_with(&canonical_root) {
        return ReadResponseV1::Failed(ReadFailureV1::new("access_denied"));
    }

    let Ok(metadata) = std::fs::metadata(&full_path) else {
        return ReadResponseV1::Failed(ReadFailureV1::new("not_found"));
    };

    let total_size = usize::try_from(metadata.len()).unwrap_or(usize::MAX);
    if total_size > security::MAX_FILE_SIZE {
        return ReadResponseV1::Failed(ReadFailureV1::file_too_large(total_size));
    }

    let Ok(content) = std::fs::read_to_string(&full_path) else {
        return ReadResponseV1::Failed(ReadFailureV1::new("binary_or_unreadable"));
    };

    // The bounds come from `chunk`, which clamps and saturates. The version
    // this replaced did `min(offset + limit, len)` on two client-supplied
    // numbers, which overflowed — see that function for what a
    // `limit: u64::MAX` used to do.
    let (start, end, has_more) = read::chunk(content.len(), offset, limit);

    ReadResponseV1::Ok(ReadOkV1 {
        // `get` rather than `[start..end]`: the range is proven ordered by
        // `chunk`, and stating it as a lookup keeps this free of the one
        // panic path a later edit could reintroduce.
        content: content.get(start..end).unwrap_or_default().to_string(),
        content_type: content_type_for(relative).to_string(),
        total_size,
        offset: start,
        has_more,
    })
}

#[async_trait]
impl AgentExtension for ClaudeCodeAgentExtension {
    fn name(&self) -> &'static str {
        "claude_code"
    }

    /// The contracts this provider offers, from the module that owns them.
    ///
    /// The registry derives its routing table from these, so there is no second
    /// list to drift: the advertised set and the routed set are the same set.
    fn descriptors(&self) -> Result<Vec<ProtocolDescriptor>, IdentityError> {
        crate::protocol::descriptors()
    }

    /// Dispatch on the **wire type**, which for this provider *is* the protocol
    /// id.
    ///
    /// The registry passes `msg_type` through verbatim — there is no namespace
    /// left to strip — so `command` here is exactly what the peer sent and
    /// exactly what the descriptor advertises. The two used to differ, as
    /// `extension.claude_code.read` against `claude-code.read`; the parent
    /// module records why the wire took the dash rather than the id taking an
    /// underscore.
    async fn handle_command(&self, command: &str, payload: Value) -> anyhow::Result<Value> {
        match command {
            list::COMMAND => self.handle_list(payload).await,
            read::COMMAND => self.handle_read(payload).await,
            conversations::COMMAND => self.handle_conversations(payload).await,
            messages_protocol::COMMAND => self.handle_messages(payload).await,
            transcripts::COMMAND => self.handle_transcripts(payload).await,
            transcript_items::COMMAND => self.handle_transcript_items(payload).await,
            transcript_records::COMMAND => self.handle_transcript_records(payload).await,
            transcript_record::COMMAND => self.handle_transcript_record(payload).await,
            memory_protocol::COMMAND => self.handle_memory(payload).await,
            memory_read::COMMAND => self.handle_memory_read(payload).await,
            mcp_servers::COMMAND => self.handle_mcp_servers(payload).await,
            mcp_server::COMMAND => self.handle_mcp_server(payload).await,
            mcp_mutate::COMMAND => self.handle_mcp_mutate(payload).await,
            mcp_connect::COMMAND => self.handle_mcp_connect(payload).await,
            other => anyhow::bail!("unknown claude_code command: {other}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::binding::Binding;
    use crate::security::MAX_CHUNK_SIZE;
    use crate::session_context::{NoSessionContext, SessionClaudeConfig};

    #[test]
    fn the_command_the_wire_and_the_id_are_one_string() {
        // Three names that used to differ, and both differences are gone. The
        // wire carried an `extension.` namespace the registry stripped before
        // dispatching; the id spelled `claude-code` where the wire spelled
        // `claude_code`, because `ProtocolId` refuses underscores.
        //
        // So there is nothing left to translate. This provider compares.
        for (wire, command, id) in [
            (list::v1::WIRE, list::COMMAND, list::ID),
            (read::v1::WIRE, read::COMMAND, read::ID),
            (
                conversations::v1::WIRE,
                conversations::COMMAND,
                conversations::ID,
            ),
            (
                messages_protocol::v1::WIRE,
                messages_protocol::COMMAND,
                messages_protocol::ID,
            ),
            (
                transcript_records::v1::WIRE,
                transcript_records::COMMAND,
                transcript_records::ID,
            ),
            (
                transcript_record::v1::WIRE,
                transcript_record::COMMAND,
                transcript_record::ID,
            ),
            (
                memory_protocol::v1::WIRE,
                memory_protocol::COMMAND,
                memory_protocol::ID,
            ),
            (memory_read::v1::WIRE, memory_read::COMMAND, memory_read::ID),
            (mcp_servers::v1::WIRE, mcp_servers::COMMAND, mcp_servers::ID),
            (mcp_server::v1::WIRE, mcp_server::COMMAND, mcp_server::ID),
            (mcp_mutate::v1::WIRE, mcp_mutate::COMMAND, mcp_mutate::ID),
            (mcp_connect::v1::WIRE, mcp_connect::COMMAND, mcp_connect::ID),
        ] {
            assert_eq!(wire, command, "the dispatch key is the wire");
            assert_eq!(wire, id, "and the wire is the protocol id");
        }
    }

    #[test]
    fn the_advertised_wire_types_are_the_contracts_own() {
        // "Advertised" and "routed" are one set now — the registry derives its
        // table from these — so this asserts the set is what the contracts name.
        let advertised: Vec<String> = ClaudeCodeAgentExtension::new(Arc::new(NoSessionContext))
            .descriptors()
            .unwrap()
            .into_iter()
            .flat_map(|d| d.contracts.into_iter().flat_map(|c| c.wire))
            .collect();
        assert_eq!(
            advertised,
            vec![
                list::v1::WIRE.to_string(),
                read::v1::WIRE.to_string(),
                conversations::v1::WIRE.to_string(),
                messages_protocol::v1::WIRE.to_string(),
                transcripts::v1::WIRE.to_string(),
                transcript_items::v1::WIRE.to_string(),
                transcript_records::v1::WIRE.to_string(),
                transcript_record::v1::WIRE.to_string(),
                memory_protocol::v1::WIRE.to_string(),
                memory_read::v1::WIRE.to_string(),
                mcp_servers::v1::WIRE.to_string(),
                mcp_server::v1::WIRE.to_string(),
                mcp_mutate::v1::WIRE.to_string(),
                mcp_connect::v1::WIRE.to_string(),
            ]
        );
    }

    #[test]
    fn the_protocol_ids_are_the_canonical_spelling_not_the_wire_one() {
        // `claude_code.read` is what travels; `claude-code.read` is what the
        // protocol is. Both are asserted so neither can drift into the other.
        assert_eq!(list::ID, "claude-code.list");
        assert_eq!(read::ID, "claude-code.read");
        assert_eq!(list::COMMAND, "claude-code.list");
        assert_eq!(read::COMMAND, "claude-code.read");
        assert_eq!(conversations::ID, "claude-code.conversations");
        assert_eq!(messages_protocol::ID, "claude-code.messages");
        assert_eq!(memory_protocol::ID, "claude-code.memory");
        assert_eq!(memory_read::ID, "claude-code.memory-read");
        assert_eq!(mcp_servers::ID, "claude-code.mcp-servers");
        assert_eq!(mcp_server::ID, "claude-code.mcp-server");
        assert_eq!(mcp_mutate::ID, "claude-code.mcp-mutate");
        assert_eq!(mcp_connect::ID, "claude-code.mcp-connect");
    }

    #[test]
    fn a_malformed_payload_is_answered_rather_than_propagated() {
        let failure = decode::<ReadRequestV1>(serde_json::json!({"scope": "globel"})).unwrap_err();
        let value = serde_json::to_value(ReadResponseV1::Failed(failure)).unwrap();
        assert!(
            value["error"]
                .as_str()
                .unwrap_or("")
                .starts_with("bad_request"),
            "got {value}"
        );
    }

    #[test]
    fn the_chunk_ceiling_is_what_the_bound_actually_uses() {
        // Pinned so the constant and the clamp cannot drift apart: the read path
        // calls `chunk`, which clamps to this.
        assert_eq!(read::CHUNK_CEILING, MAX_CHUNK_SIZE);
        assert_eq!(
            read::chunk(MAX_CHUNK_SIZE * 4, 0, Some(u64::MAX)).1,
            MAX_CHUNK_SIZE
        );
    }

    #[test]
    fn content_type_follows_the_extension() {
        assert_eq!(content_type_for("settings.json"), "json");
        assert_eq!(content_type_for("history.jsonl"), "jsonl");
        assert_eq!(content_type_for("CLAUDE.md"), "markdown");
        assert_eq!(content_type_for("notes.txt"), "text");
    }

    /// A host that answers from a fixed table.
    struct FixedContext {
        cwd: Option<String>,
        config: Option<SessionClaudeConfig>,
        active: Option<bool>,
        binding: Option<Binding>,
        history: Option<Vec<Binding>>,
        verified: Option<String>,
    }

    impl FixedContext {
        /// A host that knows the cwd and nothing else — the common case here,
        /// and the one every pre-binding test wanted.
        fn at(cwd: Option<&str>) -> Self {
            Self {
                cwd: cwd.map(str::to_string),
                config: None,
                active: None,
                binding: None,
                history: None,
                verified: None,
            }
        }

        /// The same host, with an observed Claude Code environment.
        fn with_config(mut self, config: SessionClaudeConfig) -> Self {
            self.config = Some(config);
            self
        }

        /// The same host, with Claude having reported a binding to `transcript`.
        ///
        /// The cwd comes from the context rather than a constant so the two
        /// cannot disagree: a fixture whose binding claimed a different
        /// directory than the host was asked about would make a later test that
        /// checks the binding's cwd fail for the wrong reason. The session id
        /// is the transcript's own identity (its filename stem), as Claude's
        /// hook reports it — a report naming a different identity than the file
        /// it points at is exactly the mismatch identity resolution rejects
        /// (#4664 D1).
        fn bound(mut self, transcript: &str) -> Self {
            let id = std::path::Path::new(transcript)
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("claude-abc");
            let payload = serde_json::json!({
                "session_id": id,
                "transcript_path": transcript,
                "cwd": self.cwd.clone().unwrap_or_default(),
                "hook_event_name": "SessionStart",
            })
            .to_string();
            self.binding =
                Some(crate::binding::parse(&payload).expect("the fixture payload binds"));
            self
        }

        /// The same host, answering the activity question with `active`.
        fn with_active(mut self, active: Option<bool>) -> Self {
            self.active = active;
            self
        }

        /// The same host, with an explicit lifecycle report — the drift
        /// fixtures need a binding whose cwd and claimed path differ from the
        /// pane's, which `bound` deliberately cannot express (#4664).
        fn bound_report(mut self, report: Binding) -> Self {
            self.binding = Some(report);
            self
        }

        /// The same host, with an appended lifecycle history (#4664 D5).
        fn with_history(mut self, history: Vec<Binding>) -> Self {
            self.history = Some(history);
            self
        }

        /// The same host, with a fresh verified observation naming `id`
        /// (#4664 D6 / SC-10).
        fn with_verified(mut self, id: &str) -> Self {
            self.verified = Some(id.to_string());
            self
        }
    }

    #[async_trait]
    impl SessionContext for FixedContext {
        async fn session_cwd(&self, _session_id: &str) -> Option<String> {
            self.cwd.clone()
        }
        async fn session_claude_config(&self, _session_id: &str) -> Option<SessionClaudeConfig> {
            self.config.clone()
        }
        async fn session_claude_active(&self, _session_id: &str) -> Option<bool> {
            self.active
        }
        async fn session_claude_binding(&self, _session_id: &str) -> Option<Binding> {
            self.binding.clone()
        }
        async fn session_claude_history(&self, _session_id: &str) -> Option<Vec<Binding>> {
            self.history.clone()
        }
        async fn session_claude_verified_conversation(&self, _session_id: &str) -> Option<String> {
            self.verified.clone()
        }
    }

    #[tokio::test]
    async fn project_scope_resolves_the_sessions_own_claude_directory() {
        // This asserted `None` unconditionally, with a comment explaining that a
        // session's working directory was unavailable. **That had stopped being
        // true** — the agent asks tmux for `#{pane_current_path}` — so the
        // assertion was pinning a limitation of this provider's reach, not a
        // decision. #1005 called it out and asks for the resolver to be reused.
        let extension =
            ClaudeCodeAgentExtension::new(Arc::new(FixedContext::at(Some("/work/project"))));
        assert_eq!(
            extension.resolve_project_claude_dir(Some("agent:s")).await,
            Some(PathBuf::from("/work/project/.claude"))
        );
    }

    #[tokio::test]
    async fn project_scope_says_nothing_when_the_host_cannot_name_a_directory() {
        // The remaining limitation, and it is the host's to answer: no session
        // id, or a host that does not know this session, resolves to nothing
        // rather than to some other tree.
        let extension = ClaudeCodeAgentExtension::new(Arc::new(NoSessionContext));
        assert_eq!(
            extension.resolve_project_claude_dir(Some("agent:s")).await,
            None
        );
        assert_eq!(extension.resolve_project_claude_dir(None).await, None);
    }

    // ---- the conversations handler -----------------------------------------

    /// A cwd no real transcript records, so the answer is about the cwd and not
    /// about whatever is on the machine running the tests.
    const CWD_WITH_NO_CONVERSATIONS: &str = "/nonexistent-cwd-for-this-test";

    fn extension_with(cwd: Option<&str>, active: Option<bool>) -> ClaudeCodeAgentExtension {
        ClaudeCodeAgentExtension::new(Arc::new(FixedContext {
            cwd: cwd.map(str::to_string),
            config: None,
            active,
            binding: None,
            history: None,
            verified: None,
        }))
    }

    #[tokio::test]
    async fn a_conversations_request_without_a_session_is_refused() {
        // `session_id` is a required field, so its absence is a malformed
        // request — answered rather than dropped, or the caller waits forever
        // on a correlation id that will never resolve.
        let extension = extension_with(Some("/work"), None);
        let value = extension
            .handle_conversations(serde_json::json!({}))
            .await
            .unwrap();
        assert_eq!(value["state"], "error");
        assert!(
            value["error"]
                .as_str()
                .unwrap_or_default()
                .contains("session_id"),
            "the refusal must name what was missing: {value}"
        );
    }

    #[tokio::test]
    async fn a_host_that_cannot_name_the_session_answers_unavailable_not_an_empty_list() {
        // The distinction matters: an empty list would say the cwd has no
        // conversations, which is a claim about the directory. Nothing is known
        // about it — the provider cannot reach the fact at all.
        let extension = ClaudeCodeAgentExtension::new(Arc::new(NoSessionContext));
        let value = extension
            .handle_conversations(serde_json::json!({"session_id": "agent:s"}))
            .await
            .unwrap();
        assert_eq!(value["state"], "unavailable");
    }

    #[tokio::test]
    async fn a_cwd_with_no_conversations_is_a_ready_empty_list_not_a_failure() {
        // "The provider answered and there were none" is a successful answer
        // with nothing in it — there is deliberately no `not_found` state on
        // this unit to collapse it into.
        let extension = extension_with(Some(CWD_WITH_NO_CONVERSATIONS), None);
        let value = extension
            .handle_conversations(serde_json::json!({"session_id": "agent:s"}))
            .await
            .unwrap();
        assert_eq!(value["state"], "ready", "{value}");
        assert!(
            value["items"]
                .as_array()
                .is_none_or(std::vec::Vec::is_empty),
            "nothing to choose from: {value}"
        );
        assert_eq!(value["has_more"], false);
        assert!(
            value["binding"].is_null(),
            "nothing to be bound to: {value}"
        );
    }

    // ---- the binding is reported, never resolved for the caller -------------

    /// The cwd every binding test's transcripts record.
    const BOUND_CWD: &str = "/work/bound";

    /// A temporary `~/.claude/projects` holding one project folder with the
    /// given transcripts, each `(session id, cwd, timestamp)`.
    ///
    /// Returns the tempdir so it outlives the test, and the guard that points
    /// discovery at it — dropping the guard restores the real root.
    fn projects(
        files: &[(&str, &str, &str)],
    ) -> (tempfile::TempDir, conversation::ProjectsRootForTest) {
        let root = tempfile::tempdir().expect("tempdir");
        let project = root.path().join("-work-bound");
        std::fs::create_dir_all(&project).expect("project directory");
        for (id, cwd, timestamp) in files {
            let record = serde_json::json!({
                "type": "user",
                "uuid": "u",
                "timestamp": timestamp,
                "cwd": cwd,
                "sessionId": id,
                "message": {"role": "user", "content": "hello"},
            });
            // A real transcript terminates every record with a newline; the
            // page reader treats a newline-less tail as still being written.
            std::fs::write(project.join(format!("{id}.jsonl")), format!("{record}\n"))
                .expect("write the transcript");
        }
        let guard = conversation::ProjectsRootForTest::set(root.path().to_path_buf());
        (root, guard)
    }

    /// Where a transcript named `id` lives inside a tree from [`projects`].
    fn transcript_path(root: &std::path::Path, id: &str) -> String {
        root.join("-work-bound")
            .join(format!("{id}.jsonl"))
            .to_string_lossy()
            .into_owned()
    }

    #[tokio::test]
    async fn a_bound_session_reports_the_binding_with_its_activity() {
        // The binding is *reported*, and the list is still the whole list —
        // this unit resolves nothing. `bbb` is newer, so this also pins that
        // the binding — not recency — is what gets named: #1005 decision 3
        // forbids the newest-wins heuristic, and a "helpful" fallback to it
        // would be invisible if the fixture agreed.
        let (root, _guard) = projects(&[
            ("aaa", BOUND_CWD, "2026-09-25T00:00:01Z"),
            ("bbb", BOUND_CWD, "2026-09-25T00:00:09Z"),
        ]);
        let extension = ClaudeCodeAgentExtension::new(Arc::new(
            FixedContext::at(Some(BOUND_CWD))
                .with_active(Some(true))
                .bound(&transcript_path(root.path(), "aaa")),
        ));

        let value = extension
            .handle_conversations(serde_json::json!({"session_id": "agent:s"}))
            .await
            .unwrap();

        assert_eq!(value["state"], "ready", "{value}");
        assert_eq!(
            value["binding"]["conversation_id"], "aaa",
            "the exact binding is reported: {value}"
        );
        assert_eq!(value["binding"]["activity"], "active", "{value}");
        assert!(
            value["items"].as_array().is_some_and(|c| c.len() == 2),
            "the other conversation is still listed: {value}"
        );
    }

    #[tokio::test]
    async fn an_activity_the_host_cannot_answer_is_unknown_not_a_claim() {
        // `None` from the host is "cannot say", and cannot be reported as
        // either live or finished — the closed enum exists so those never
        // collapse into each other.
        let (root, _guard) = projects(&[("aaa", BOUND_CWD, "2026-09-25T00:00:01Z")]);
        let extension = ClaudeCodeAgentExtension::new(Arc::new(
            FixedContext::at(Some(BOUND_CWD)).bound(&transcript_path(root.path(), "aaa")),
        ));

        let value = extension
            .handle_conversations(serde_json::json!({"session_id": "agent:s"}))
            .await
            .unwrap();

        assert_eq!(
            value["binding"]["activity"], "unknown",
            "cannot-say must not read as finished: {value}"
        );
    }

    #[tokio::test]
    async fn an_unresolvable_binding_is_omitted_from_the_report() {
        // A report that names no readable transcript is not a binding
        // (#4664 D3): the claimed file is gone and no transcript records the
        // reported identity. Reporting it would point the caller at a
        // conversation the provider cannot open. Cwd drift alone no longer
        // retires a binding — identity resolution does (the test below).
        let (root, _guard) = projects(&[("aaa", BOUND_CWD, "2026-09-25T00:00:01Z")]);
        let elsewhere = root.path().join("-gone").join("zzz.jsonl");
        let extension = ClaudeCodeAgentExtension::new(Arc::new(
            FixedContext::at(Some(BOUND_CWD)).bound(&elsewhere.to_string_lossy()),
        ));

        let value = extension
            .handle_conversations(serde_json::json!({"session_id": "agent:s"}))
            .await
            .unwrap();

        assert_eq!(value["state"], "ready", "{value}");
        assert!(
            value["binding"].is_null(),
            "an unresolvable report is no binding: {value}"
        );
        assert!(
            value["items"].as_array().is_some_and(|c| c.len() == 1),
            "the current cwd's conversation is still listed: {value}"
        );
    }

    // ---- reported identity survives cwd drift (#4664) -----------------------

    /// A lifecycle report in the measured resume shape: the transcript's
    /// recorded cwd drifted from the pane's, and the claimed path names a file
    /// that does not exist while the live file stays where it was created.
    fn resume_report(root: &std::path::Path, id: &str, drifted_cwd: &str) -> Binding {
        let claimed = root.join("-drifted").join(format!("{id}.jsonl"));
        crate::binding::parse(
            &serde_json::json!({
                "session_id": id,
                "transcript_path": claimed.to_string_lossy(),
                "cwd": drifted_cwd,
                "hook_event_name": "SessionStart",
                "source": "resume",
            })
            .to_string(),
        )
        .expect("the resume-shaped report parses")
    }

    #[tokio::test]
    async fn sc01_a_reported_drifted_conversation_is_listed_and_bound() {
        // SC-01: pane cwd BOUND_CWD, transcript head cwd /elsewhere, a
        // SessionStart resume report naming it. The list shows it with its own
        // recorded cwd, and the binding names it — active while Claude is the
        // foreground command.
        let (root, _guard) = projects(&[("drifted", "/elsewhere", "2026-11-17T00:00:09Z")]);
        let extension = ClaudeCodeAgentExtension::new(Arc::new(
            FixedContext::at(Some(BOUND_CWD))
                .with_active(Some(true))
                .bound_report(resume_report(root.path(), "drifted", "/elsewhere")),
        ));

        let value = extension
            .handle_conversations(serde_json::json!({"session_id": "agent:s"}))
            .await
            .unwrap();

        assert_eq!(value["state"], "ready", "{value}");
        assert_eq!(value["binding"]["conversation_id"], "drifted", "{value}");
        assert_eq!(value["binding"]["activity"], "active", "{value}");
        let items = value["items"].as_array().expect("items");
        assert_eq!(items.len(), 1, "{value}");
        assert_eq!(items[0]["id"], "drifted");
        assert_eq!(
            items[0]["cwd"], "/elsewhere",
            "the item carries the transcript's own recorded cwd: {value}"
        );

        // SC-01's negative half: the same transcript with no report is not
        // listed — the strict cwd rule still governs unreported candidates.
        let unreported = extension_with(Some(BOUND_CWD), Some(true));
        let value = unreported
            .handle_conversations(serde_json::json!({"session_id": "agent:s"}))
            .await
            .unwrap();
        assert!(
            value["items"].as_array().is_none_or(Vec::is_empty),
            "an unreported drifted transcript must not leak into the list: {value}"
        );
        assert!(value["binding"].is_null(), "{value}");
    }

    #[tokio::test]
    async fn sc02_a_reported_drifted_conversation_is_readable() {
        // SC-02: messages and transcript-items resolve the reported id even
        // though cwd discovery misses it; an unreported id stays not_found.
        let (root, _guard) = projects(&[
            ("drifted", "/elsewhere", "2026-11-17T00:00:09Z"),
            ("stranger", "/elsewhere", "2026-11-17T00:00:01Z"),
        ]);
        let extension = ClaudeCodeAgentExtension::new(Arc::new(
            FixedContext::at(Some(BOUND_CWD))
                .with_active(Some(true))
                .bound_report(resume_report(root.path(), "drifted", "/elsewhere")),
        ));

        let messages = extension
            .handle_messages(serde_json::json!({
                "session_id": "agent:s", "conversation_id": "drifted"
            }))
            .await
            .unwrap();
        assert_eq!(messages["state"], "ready", "{messages}");
        assert_eq!(messages["conversation"]["id"], "drifted");
        assert_eq!(messages["activity"], "active");
        assert!(
            messages["items"].as_array().is_some_and(|i| !i.is_empty()),
            "the real page is returned: {messages}"
        );

        let items = extension
            .handle_transcript_items(serde_json::json!({
                "session_id": "agent:s", "transcript_id": "drifted"
            }))
            .await
            .unwrap();
        assert_eq!(items["state"], "ready", "{items}");

        let records = extension
            .handle_transcript_records(serde_json::json!({
                "session_id": "agent:s", "transcript_id": "drifted"
            }))
            .await
            .unwrap();
        assert_eq!(records["state"], "ready", "{records}");
        let record_ref = records["records"][0]["record_ref"]
            .as_str()
            .expect("the page carries a record reference")
            .to_string();
        let record = extension
            .handle_transcript_record(serde_json::json!({
                "session_id": "agent:s", "record_ref": record_ref
            }))
            .await
            .unwrap();
        assert_eq!(record["state"], "ready", "{record}");

        // The negative half: an id this session has no report for, recorded
        // only at another cwd, is not readable through it.
        let stranger = extension
            .handle_messages(serde_json::json!({
                "session_id": "agent:s", "conversation_id": "stranger"
            }))
            .await
            .unwrap();
        assert_eq!(stranger["state"], "not_found", "{stranger}");
        let stranger_records = extension
            .handle_transcript_records(serde_json::json!({
                "session_id": "agent:s", "transcript_id": "stranger"
            }))
            .await
            .unwrap();
        assert_eq!(stranger_records["state"], "not_found", "{stranger_records}");
    }

    #[tokio::test]
    async fn sc04_history_keeps_earlier_reported_conversations_listed() {
        // SC-04: a prior SessionEnd conversation whose cwd drifted stays in
        // the list beside the current one; the binding names only the latest.
        let (root, _guard) = projects(&[
            ("earlier", "/gone", "2026-11-17T00:00:01Z"),
            ("latest", BOUND_CWD, "2026-11-17T00:00:09Z"),
        ]);
        let p = root.path().join("-work-bound");
        let earlier_report = crate::binding::parse(
            &serde_json::json!({
                "session_id": "earlier",
                "transcript_path": p.join("earlier.jsonl").to_string_lossy(),
                "cwd": "/gone",
                "hook_event_name": "SessionEnd",
            })
            .to_string(),
        )
        .expect("report");
        let extension = ClaudeCodeAgentExtension::new(Arc::new(
            FixedContext::at(Some(BOUND_CWD))
                .with_active(Some(true))
                .bound_report(resume_report(root.path(), "latest", BOUND_CWD))
                .with_history(vec![earlier_report]),
        ));

        let value = extension
            .handle_conversations(serde_json::json!({"session_id": "agent:s"}))
            .await
            .unwrap();

        let ids: Vec<&str> = value["items"]
            .as_array()
            .expect("items")
            .iter()
            .map(|i| i["id"].as_str().expect("id"))
            .collect();
        assert_eq!(ids, vec!["latest", "earlier"], "newest-first: {value}");
        assert_eq!(value["binding"]["conversation_id"], "latest", "{value}");
    }

    #[tokio::test]
    async fn sc08_two_sessions_in_one_directory_bind_only_their_own() {
        // SC-08: each session's binding names its own reported conversation;
        // the other's running conversation is at most a candidate row.
        let (root, _guard) = projects(&[
            ("aaa", BOUND_CWD, "2026-09-25T00:00:01Z"),
            ("bbb", BOUND_CWD, "2026-09-25T00:00:09Z"),
        ]);
        let session_a = ClaudeCodeAgentExtension::new(Arc::new(
            FixedContext::at(Some(BOUND_CWD))
                .with_active(Some(true))
                .bound(&transcript_path(root.path(), "aaa")),
        ));
        let session_b = ClaudeCodeAgentExtension::new(Arc::new(
            FixedContext::at(Some(BOUND_CWD))
                .with_active(Some(true))
                .bound(&transcript_path(root.path(), "bbb")),
        ));

        let a = session_a
            .handle_conversations(serde_json::json!({"session_id": "agent:a"}))
            .await
            .unwrap();
        let b = session_b
            .handle_conversations(serde_json::json!({"session_id": "agent:b"}))
            .await
            .unwrap();
        assert_eq!(a["binding"]["conversation_id"], "aaa", "{a}");
        assert_eq!(b["binding"]["conversation_id"], "bbb", "{b}");
        assert_eq!(a["binding"]["activity"], "active");
        assert_eq!(b["binding"]["activity"], "active");
    }

    #[tokio::test]
    async fn sc09_pagination_walks_the_union_exactly_once() {
        // SC-09: the cursor revision covers reported conversations too — a
        // page walk yields each row once, and a changed report between pages
        // is listing_changed, not a silent shift.
        let (root, _guard) = projects(&[
            ("aaa", BOUND_CWD, "2026-09-25T00:00:01Z"),
            ("bbb", BOUND_CWD, "2026-09-25T00:00:05Z"),
            ("drifted", "/elsewhere", "2026-09-25T00:00:09Z"),
        ]);
        let context = FixedContext::at(Some(BOUND_CWD)).bound_report(resume_report(
            root.path(),
            "drifted",
            "/elsewhere",
        ));
        let extension = ClaudeCodeAgentExtension::new(Arc::new(context));

        let first = extension
            .handle_conversations(serde_json::json!({"session_id": "agent:s", "limit": 2}))
            .await
            .unwrap();
        assert_eq!(first["has_more"], true, "{first}");
        let cursor = first["next_cursor"].as_str().expect("cursor").to_string();
        let second = extension
            .handle_conversations(serde_json::json!({
                "session_id": "agent:s", "limit": 2, "cursor": cursor
            }))
            .await
            .unwrap();
        let mut ids: Vec<String> = first["items"]
            .as_array()
            .expect("items")
            .iter()
            .chain(second["items"].as_array().expect("items").iter())
            .map(|i| i["id"].as_str().expect("id").to_string())
            .collect();
        ids.sort();
        assert_eq!(ids, vec!["aaa", "bbb", "drifted"], "each row exactly once");

        // A different reported current between pages invalidates the cursor.
        let changed = ClaudeCodeAgentExtension::new(Arc::new(
            FixedContext::at(Some(BOUND_CWD)).bound(&transcript_path(root.path(), "aaa")),
        ));
        let stale = changed
            .handle_conversations(serde_json::json!({
                "session_id": "agent:s", "limit": 2, "cursor": cursor
            }))
            .await
            .unwrap();
        assert_eq!(stale["state"], "error", "{stale}");
        assert_eq!(stale["error"], "listing_changed", "{stale}");
    }

    #[tokio::test]
    async fn sc10_a_verified_observation_is_listed_and_bound_even_without_a_hook() {
        // SC-10: the host's verified observation names a conversation the hook
        // never reported — the list includes it and reports it as current, so
        // status and conversations cannot diverge.
        let (_root, _guard) = projects(&[("verified", "/elsewhere", "2026-11-17T00:00:09Z")]);
        let extension = ClaudeCodeAgentExtension::new(Arc::new(
            FixedContext::at(Some(BOUND_CWD))
                .with_active(Some(true))
                .with_verified("verified"),
        ));
        let value = extension
            .handle_conversations(serde_json::json!({"session_id": "agent:s"}))
            .await
            .unwrap();
        assert_eq!(value["binding"]["conversation_id"], "verified", "{value}");
        assert!(
            value["items"]
                .as_array()
                .is_some_and(|i| i.iter().any(|c| c["id"] == "verified")),
            "{value}"
        );

        // And it outranks a lagging lifecycle report: the hook file still
        // names the previous conversation, the live self-report names the
        // current one.
        let (root2, _guard2) = projects(&[
            ("old", BOUND_CWD, "2026-11-17T00:00:01Z"),
            ("new", "/elsewhere", "2026-11-17T00:00:09Z"),
        ]);
        let lagging = ClaudeCodeAgentExtension::new(Arc::new(
            FixedContext::at(Some(BOUND_CWD))
                .with_active(Some(true))
                .bound(&transcript_path(root2.path(), "old"))
                .with_verified("new"),
        ));
        let value = lagging
            .handle_conversations(serde_json::json!({"session_id": "agent:s"}))
            .await
            .unwrap();
        assert_eq!(value["binding"]["conversation_id"], "new", "{value}");
    }

    #[tokio::test]
    async fn conversations_are_paginated_and_a_bad_cursor_is_an_error() {
        let (_root, _guard) = projects(&[
            ("aaa", BOUND_CWD, "2026-09-25T00:00:01Z"),
            ("bbb", BOUND_CWD, "2026-09-25T00:00:05Z"),
            ("ccc", BOUND_CWD, "2026-09-25T00:00:09Z"),
        ]);
        let extension = ClaudeCodeAgentExtension::new(Arc::new(FixedContext::at(Some(BOUND_CWD))));

        let first = extension
            .handle_conversations(serde_json::json!({"session_id": "agent:s", "limit": 2}))
            .await
            .unwrap();
        assert_eq!(first["items"].as_array().map(Vec::len), Some(2), "{first}");
        assert_eq!(first["has_more"], true);
        // Newest first — a listing order, not a selection.
        assert_eq!(first["items"][0]["id"], "ccc", "{first}");
        let cursor = first["next_cursor"]
            .as_str()
            .expect("a second page exists")
            .to_string();

        let second = extension
            .handle_conversations(
                serde_json::json!({"session_id": "agent:s", "limit": 2, "cursor": cursor}),
            )
            .await
            .unwrap();
        assert_eq!(
            second["items"].as_array().map(Vec::len),
            Some(1),
            "{second}"
        );
        assert_eq!(second["items"][0]["id"], "aaa", "{second}");
        assert_eq!(second["has_more"], false, "{second}");

        for bad in ["not-a-position", "9"] {
            let value = extension
                .handle_conversations(serde_json::json!({"session_id": "agent:s", "cursor": bad}))
                .await
                .unwrap();
            assert_eq!(value["state"], "error", "cursor {bad:?}: {value}");
        }
    }

    #[tokio::test]
    async fn a_conversation_cursor_rejects_a_resorted_directory() {
        use std::io::Write;

        let (root, _guard) = projects(&[
            ("aaa", BOUND_CWD, "2026-09-25T00:00:01Z"),
            ("bbb", BOUND_CWD, "2026-09-25T00:00:05Z"),
            ("ccc", BOUND_CWD, "2026-09-25T00:00:09Z"),
        ]);
        let extension = ClaudeCodeAgentExtension::new(Arc::new(FixedContext::at(Some(BOUND_CWD))));

        let first = extension
            .handle_conversations(serde_json::json!({"session_id": "agent:s", "limit": 2}))
            .await
            .unwrap();
        let cursor = first["next_cursor"]
            .as_str()
            .expect("a continuation exists")
            .to_string();

        // Move the old tail to the front after page one. A numeric offset would
        // now skip it entirely; the revisioned cursor must refuse that tear.
        let path = transcript_path(root.path(), "aaa");
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(path)
            .expect("open transcript");
        writeln!(
            file,
            "{}",
            serde_json::json!({
                "type": "system",
                "timestamp": "2026-09-25T00:00:20Z"
            })
        )
        .expect("append timestamp");

        let second = extension
            .handle_conversations(
                serde_json::json!({"session_id": "agent:s", "limit": 2, "cursor": cursor}),
            )
            .await
            .unwrap();

        assert_eq!(second["state"], "error", "{second}");
        assert_eq!(second["error"], "listing_changed", "{second}");
    }

    #[tokio::test]
    async fn the_binding_is_reported_even_when_it_lands_off_the_first_page() {
        // The binding is computed from the whole list, not the page: a caller
        // paging a long directory must not lose which conversation is live.
        let (root, _guard) = projects(&[
            ("aaa", BOUND_CWD, "2026-09-25T00:00:01Z"),
            ("bbb", BOUND_CWD, "2026-09-25T00:00:09Z"),
        ]);
        let extension = ClaudeCodeAgentExtension::new(Arc::new(
            FixedContext::at(Some(BOUND_CWD)).bound(&transcript_path(root.path(), "aaa")),
        ));

        let value = extension
            .handle_conversations(serde_json::json!({"session_id": "agent:s", "limit": 1}))
            .await
            .unwrap();

        assert_eq!(value["items"].as_array().map(Vec::len), Some(1), "{value}");
        assert_eq!(
            value["binding"]["conversation_id"], "aaa",
            "the binding survives pagination: {value}"
        );
    }

    #[tokio::test]
    async fn a_malformed_conversations_request_is_answered_rather_than_dropped() {
        let extension = extension_with(Some("/work"), None);
        let value = extension
            .handle_conversations(serde_json::json!({"session_id": "agent:s", "limit": "lots"}))
            .await
            .unwrap();
        assert_eq!(value["state"], "error");
        assert!(
            value["error"]
                .as_str()
                .unwrap_or_default()
                .contains("bad_request"),
            "the decode failure must say it was the request: {value}"
        );
    }

    // ---- the messages handler ------------------------------------------------

    /// A projects tree holding one transcript, written the way transcripts
    /// really are: one JSON object per line, every line newline-terminated.
    ///
    /// [`projects`] writes a single unterminated record, which is enough for
    /// discovery — that is all its callers ask about — but a reader treats an
    /// unterminated last line as a record still arriving and returns nothing for
    /// it. These tests are about what the reader *returns*, so they write the
    /// terminator.
    #[tokio::test]
    async fn a_subagents_transcript_is_readable_by_its_own_id() {
        // The capability the split exists for: before #1234 these transcripts
        // were not discoverable, so there was no id to ask for.
        let (_root, _guard) = project_with_subagents("aaa", &["one"]);
        let extension = ClaudeCodeAgentExtension::new(Arc::new(FixedContext::at(Some(BOUND_CWD))));

        let listed = extension
            .handle_transcripts(serde_json::json!({"session_id": "agent:s"}))
            .await
            .unwrap();
        let sidechain_id = listed["items"]
            .as_array()
            .and_then(|items| items.iter().find(|i| i["kind"] == "sidechain"))
            .and_then(|i| i["id"].as_str())
            .expect("a sidechain is listed")
            .to_string();

        let value = extension
            .handle_transcript_items(serde_json::json!({
                "session_id": "agent:s",
                "transcript_id": sidechain_id,
            }))
            .await
            .unwrap();

        assert_eq!(value["state"], "ready", "{value}");
        assert_eq!(value["transcript"]["kind"], "sidechain", "{value}");
        assert_eq!(value["transcript"]["parent_id"], "aaa", "{value}");
        assert!(
            value["items"].as_array().is_some_and(|i| !i.is_empty()),
            "the subagent's own turn was not read: {value}"
        );
    }

    #[tokio::test]
    async fn the_transcript_view_draws_what_the_conversation_hides() {
        // #1234's "reasoning hidden in Conversation but visible in Transcript",
        // asserted against one transcript through both handlers. This is the
        // whole reason there is one canonical reader and two projections rather
        // than two readers: same page, same classification, different policy.
        let thinking = serde_json::json!({
            "type": "assistant",
            "uuid": "a1",
            "timestamp": "2026-09-25T00:00:02Z",
            "cwd": BOUND_CWD,
            "sessionId": "aaa",
            "message": {"role": "assistant", "content": [
                {"type": "thinking", "thinking": "weighing the options"},
                {"type": "text", "text": "the answer"},
            ]},
        })
        .to_string();
        let attachment = serde_json::json!({
            "type": "attachment",
            "uuid": "att1",
            "timestamp": "2026-09-25T00:00:03Z",
            "cwd": BOUND_CWD,
            "sessionId": "aaa",
            "attachment": {"type": "hook_success"},
        })
        .to_string();
        let (_root, _guard) =
            projects_with_lines("aaa", &[spoken("u1", "user", "go"), thinking, attachment]);
        let extension = ClaudeCodeAgentExtension::new(Arc::new(FixedContext::at(Some(BOUND_CWD))));
        // The two units name the same thing differently on purpose — one speaks
        // of conversations, the other of transcripts — so the same id is asked
        // for under each unit's own field name.
        let conversation = extension
            .handle_messages(serde_json::json!({"session_id": "agent:s", "conversation_id": "aaa"}))
            .await
            .unwrap();
        let transcript = extension
            .handle_transcript_items(
                serde_json::json!({"session_id": "agent:s", "transcript_id": "aaa"}),
            )
            .await
            .unwrap();

        let conversation_kinds: Vec<&str> = conversation["items"]
            .as_array()
            .expect("items")
            .iter()
            .filter_map(|i| i["kind"].as_str())
            .collect();
        let transcript_kinds: Vec<&str> = transcript["items"]
            .as_array()
            .expect("items")
            .iter()
            .filter_map(|i| i["kind"].as_str())
            .collect();

        assert!(
            !conversation_kinds.contains(&"reasoning")
                && !conversation_kinds.contains(&"attachment"),
            "the conversation drew what it is supposed to hide: {conversation_kinds:?}"
        );
        assert!(
            transcript_kinds.contains(&"reasoning"),
            "reasoning was parsed and not drawn: {transcript_kinds:?}"
        );
        assert!(
            transcript_kinds.contains(&"attachment"),
            "the attachment was not drawn: {transcript_kinds:?}"
        );
    }

    #[tokio::test]
    async fn an_unknown_transcript_id_is_not_found_and_names_no_substitute() {
        // The substitution ban. A project with one visible transcript, asked for
        // a different id, must not answer with the one it has.
        let (_root, _guard) = project_with_subagents("aaa", &["one"]);
        let extension = ClaudeCodeAgentExtension::new(Arc::new(FixedContext::at(Some(BOUND_CWD))));

        let value = extension
            .handle_transcript_items(serde_json::json!({
                "session_id": "agent:s",
                "transcript_id": "not-a-transcript",
            }))
            .await
            .unwrap();

        assert_eq!(value["state"], "not_found", "{value}");
        assert!(
            !value
                .as_object()
                .is_some_and(|o| o.contains_key("transcript")),
            "an id that was not asked for was handed back: {value}"
        );
        assert!(
            !value.as_object().is_some_and(|o| o.contains_key("stats")),
            "a not_found claimed a parse result: {value}"
        );
    }

    #[tokio::test]
    async fn a_transcript_page_carries_its_parse_accounting() {
        // The transcript view's answer to "is this everything?", and the reason
        // it does not reuse the conversation's single `skipped` count.
        let unknown = r#"{"type":"quantum-entanglement-state","uuid":"q1"}"#.to_string();
        let (_root, _guard) = projects_with_lines("aaa", &[spoken("u1", "user", "go"), unknown]);
        let extension = ClaudeCodeAgentExtension::new(Arc::new(FixedContext::at(Some(BOUND_CWD))));

        let value = extension
            .handle_transcript_items(serde_json::json!({
                "session_id": "agent:s",
                "transcript_id": "aaa",
            }))
            .await
            .unwrap();

        assert_eq!(value["state"], "ready", "{value}");
        let stats = &value["stats"];
        assert_eq!(stats["raw_records"], 2, "{value}");
        assert_eq!(stats["recognized_records"], 1, "{value}");
        assert_eq!(
            stats["unknown_records"], 1,
            "a record this version cannot model was not accounted: {value}"
        );
        assert_eq!(
            value["items"].as_array().map(Vec::len),
            Some(2),
            "the unknown record is still drawn, with its upstream name: {value}"
        );
    }

    // ---- the raw transcript handlers (#3726) ------------------------------

    /// A page's `records` as the wire returns them.
    fn raw_records(value: &Value) -> &[Value] {
        value["records"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn a_raw_page_carries_every_line_in_source_order() {
        // The contract of the whole view: one page entry per physical line,
        // including a type this build does not model and a line that is not
        // JSON. Nothing is classified, paired away or dropped.
        let lines = vec![
            spoken("u1", "user", "hello"),
            r#"{"type":"new-runtime-diagnostic","uuid":"q1","detail":"future"}"#.to_string(),
            "not json at all".to_string(),
            spoken("u2", "user", "goodbye"),
        ];
        let (_root, _guard) = projects_with_lines("aaa", &lines);
        let extension = ClaudeCodeAgentExtension::new(Arc::new(FixedContext::at(Some(BOUND_CWD))));

        let value = extension
            .handle_transcript_records(
                serde_json::json!({"session_id": "agent:s", "transcript_id": "aaa"}),
            )
            .await
            .unwrap();

        assert_eq!(value["state"], "ready", "{value}");
        let records = raw_records(&value);
        assert_eq!(records.len(), lines.len(), "{value}");
        assert_eq!(
            records
                .iter()
                .map(|record| record["raw"].as_str().unwrap())
                .collect::<Vec<_>>(),
            lines,
            "the page changed or reordered a source line: {value}"
        );
        let refs: Vec<&str> = records
            .iter()
            .map(|record| record["record_ref"].as_str().unwrap())
            .collect();
        let unique: std::collections::HashSet<&str> = refs.iter().copied().collect();
        assert_eq!(unique.len(), refs.len(), "two records shared a reference");
        assert!(
            records
                .windows(2)
                .all(|pair| pair[0]["offset"].as_u64() < pair[1]["offset"].as_u64()),
            "records are not in source order: {value}"
        );
        assert_eq!(value["has_more"], false);
        assert_eq!(value["partial_tail"], false);
    }

    #[tokio::test]
    async fn a_raw_cursor_walks_every_record_exactly_once() {
        let lines = vec![
            spoken("u1", "user", "one"),
            spoken("u2", "user", "two"),
            spoken("u3", "user", "three"),
        ];
        let (_root, _guard) = projects_with_lines("aaa", &lines);
        let extension = ClaudeCodeAgentExtension::new(Arc::new(FixedContext::at(Some(BOUND_CWD))));

        let first = extension
            .handle_transcript_records(serde_json::json!({
                "session_id": "agent:s",
                "transcript_id": "aaa",
                "limit": 2,
            }))
            .await
            .unwrap();
        assert_eq!(raw_records(&first).len(), 2);
        assert_eq!(first["has_more"], true);
        let cursor = first["next_cursor"]
            .as_str()
            .expect("a continuation")
            .to_string();

        let second = extension
            .handle_transcript_records(serde_json::json!({
                "session_id": "agent:s",
                "transcript_id": "aaa",
                "limit": 2,
                "cursor": cursor,
            }))
            .await
            .unwrap();
        assert_eq!(second["state"], "ready", "{second}");
        let older = raw_records(&second);
        assert_eq!(older.len(), 1, "the older page repeated a record: {second}");
        assert_eq!(older[0]["raw"], spoken("u1", "user", "one"));
        assert_eq!(second["has_more"], false);
    }

    #[tokio::test]
    async fn a_cursor_from_another_transcript_is_refused() {
        // A cursor is resource-scoped. Applying one transcript's byte offset to
        // another would return a line the caller never navigated to.
        let lines = vec![spoken("u1", "user", "one"), spoken("u2", "user", "two")];
        let (root, _guard) = projects_with_lines("aaa", &lines);
        let other = serde_json::json!({
            "type": "user",
            "uuid": "b1",
            "cwd": BOUND_CWD,
            "sessionId": "bbb",
            "message": {"role": "user", "content": "other"},
        })
        .to_string();
        std::fs::write(
            root.path().join("-work-bound").join("bbb.jsonl"),
            format!("{other}\n"),
        )
        .expect("write the other transcript");

        let extension = ClaudeCodeAgentExtension::new(Arc::new(FixedContext::at(Some(BOUND_CWD))));
        let first = extension
            .handle_transcript_records(serde_json::json!({
                "session_id": "agent:s",
                "transcript_id": "aaa",
                "limit": 1,
            }))
            .await
            .unwrap();
        let cursor = first["next_cursor"].as_str().expect("a continuation");

        let wrong = extension
            .handle_transcript_records(serde_json::json!({
                "session_id": "agent:s",
                "transcript_id": "bbb",
                "cursor": cursor,
            }))
            .await
            .unwrap();
        assert_eq!(wrong["state"], "stale_cursor", "{wrong}");
        assert!(raw_records(&wrong).is_empty(), "{wrong}");
    }

    #[tokio::test]
    async fn a_stale_generation_is_refused_rather_than_applied_to_new_bytes() {
        let lines = vec![spoken("u1", "user", "one"), spoken("u2", "user", "two")];
        let (root, _guard) = projects_with_lines("aaa", &lines);
        let extension = ClaudeCodeAgentExtension::new(Arc::new(FixedContext::at(Some(BOUND_CWD))));
        let first = extension
            .handle_transcript_records(serde_json::json!({
                "session_id": "agent:s",
                "transcript_id": "aaa",
                "limit": 1,
            }))
            .await
            .unwrap();
        let cursor = first["next_cursor"]
            .as_str()
            .expect("a continuation")
            .to_string();

        // Replace the file after the cursor was issued. The first line changes,
        // so the generation changes; the old offset no longer names the same
        // bytes.
        let path = root.path().join("-work-bound").join("aaa.jsonl");
        let replacement = format!(
            "{}\n{}\n",
            spoken("u9", "user", "replaced"),
            spoken("u8", "user", "also replaced")
        );
        std::fs::write(&path, replacement).expect("replace the transcript");

        let stale = extension
            .handle_transcript_records(serde_json::json!({
                "session_id": "agent:s",
                "transcript_id": "aaa",
                "cursor": cursor,
            }))
            .await
            .unwrap();
        assert_eq!(stale["state"], "stale_cursor", "{stale}");
        assert!(raw_records(&stale).is_empty(), "{stale}");
    }

    #[tokio::test]
    async fn a_rewrite_that_preserves_the_first_line_is_refused_for_ref_and_cursor() {
        // `#4027`: the generation used to hash only the first line, so this
        // rewrite kept the old reference and cursor valid. The reference then
        // returned "three" under the identity issued for "two".
        let lines = vec![spoken("u1", "user", "one"), spoken("u2", "user", "two")];
        let (root, _guard) = projects_with_lines("aaa", &lines);
        let extension = ClaudeCodeAgentExtension::new(Arc::new(FixedContext::at(Some(BOUND_CWD))));

        let first = extension
            .handle_transcript_records(serde_json::json!({
                "session_id": "agent:s",
                "transcript_id": "aaa",
                "limit": 1,
            }))
            .await
            .unwrap();
        let record = &raw_records(&first)[0];
        assert_eq!(record["raw"], spoken("u2", "user", "two"));
        let record_ref = record["record_ref"]
            .as_str()
            .expect("a reference")
            .to_string();
        let cursor = first["next_cursor"]
            .as_str()
            .expect("a continuation")
            .to_string();

        // Rewrite in place: byte-identical first line, different later record.
        let path = root.path().join("-work-bound").join("aaa.jsonl");
        std::fs::write(
            &path,
            format!("{}\n{}\n", lines[0], spoken("u3", "user", "three")),
        )
        .expect("rewrite the transcript");

        let stale_ref = extension
            .handle_transcript_record(serde_json::json!({
                "session_id": "agent:s",
                "record_ref": record_ref,
            }))
            .await
            .unwrap();
        assert_eq!(stale_ref["state"], "stale_generation", "{stale_ref}");
        assert!(stale_ref.get("raw").is_none(), "{stale_ref}");

        let stale_cursor = extension
            .handle_transcript_records(serde_json::json!({
                "session_id": "agent:s",
                "transcript_id": "aaa",
                "limit": 1,
                "cursor": cursor,
            }))
            .await
            .unwrap();
        assert_eq!(stale_cursor["state"], "stale_cursor", "{stale_cursor}");
        assert!(raw_records(&stale_cursor).is_empty(), "{stale_cursor}");

        // A fresh page shows the rewritten record under a fresh identity.
        let fresh = extension
            .handle_transcript_records(serde_json::json!({
                "session_id": "agent:s",
                "transcript_id": "aaa",
                "limit": 1,
            }))
            .await
            .unwrap();
        assert_eq!(raw_records(&fresh)[0]["raw"], spoken("u3", "user", "three"));
    }

    #[tokio::test]
    async fn an_append_keeps_issued_raw_identities_usable() {
        // The append requirement behind `#4027` SC-02: growth adds bytes after
        // the page that was read, so neither identity may be invalidated.
        use std::io::Write as _;

        let lines = vec![spoken("u1", "user", "one"), spoken("u2", "user", "two")];
        let (root, _guard) = projects_with_lines("aaa", &lines);
        let extension = ClaudeCodeAgentExtension::new(Arc::new(FixedContext::at(Some(BOUND_CWD))));

        let first = extension
            .handle_transcript_records(serde_json::json!({
                "session_id": "agent:s",
                "transcript_id": "aaa",
                "limit": 1,
            }))
            .await
            .unwrap();
        let record_ref = raw_records(&first)[0]["record_ref"]
            .as_str()
            .expect("a reference")
            .to_string();
        let cursor = first["next_cursor"]
            .as_str()
            .expect("a continuation")
            .to_string();

        let path = root.path().join("-work-bound").join("aaa.jsonl");
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("open the transcript")
            .write_all(format!("{}\n", spoken("u3", "user", "three")).as_bytes())
            .expect("append a complete record");

        let chunk = extension
            .handle_transcript_record(serde_json::json!({
                "session_id": "agent:s",
                "record_ref": record_ref,
            }))
            .await
            .unwrap();
        assert_eq!(chunk["state"], "ready", "{chunk}");
        assert_eq!(chunk["raw"], spoken("u2", "user", "two"), "{chunk}");

        let older = extension
            .handle_transcript_records(serde_json::json!({
                "session_id": "agent:s",
                "transcript_id": "aaa",
                "limit": 1,
                "cursor": cursor,
            }))
            .await
            .unwrap();
        assert_eq!(older["state"], "ready", "{older}");
        assert_eq!(raw_records(&older)[0]["raw"], spoken("u1", "user", "one"));
    }

    #[tokio::test]
    async fn an_oversized_line_is_a_placeholder_that_reads_back_completely() {
        let huge = "z".repeat(64 * 1024 * 2 + 17);
        // Written with `cwd`/`sessionId` ahead of the huge body, the way Claude
        // orders a real line: discovery reads a bounded head, and a synthetic
        // alphabetical key order would push the identity past that window.
        let line = format!(
            r#"{{"type":"user","uuid":"u1","cwd":"{BOUND_CWD}","sessionId":"aaa","message":{{"role":"user","content":"{huge}"}}}}"#
        );
        // A normal first record keeps discovery's bounded head readable; the
        // oversized line is the *second* record, which is exactly the shape a
        // real transcript takes when a tool result explodes.
        let lines = [spoken("u0", "user", "start"), line.clone()];
        let (_root, _guard) = projects_with_lines("aaa", &lines);
        let extension = ClaudeCodeAgentExtension::new(Arc::new(FixedContext::at(Some(BOUND_CWD))));

        let page = extension
            .handle_transcript_records(
                serde_json::json!({"session_id": "agent:s", "transcript_id": "aaa"}),
            )
            .await
            .unwrap();
        let record = raw_records(&page)
            .iter()
            .find(|record| record.get("raw").is_none())
            .expect("the oversized record is a placeholder");
        assert!(
            record.get("raw").is_none(),
            "an oversized record was carried inline: {page}"
        );
        assert_eq!(record["size_bytes"].as_u64(), Some(line.len() as u64));

        let record_ref = record["record_ref"].as_str().expect("a reference");
        let mut assembled = String::new();
        let mut offset = 0_u64;
        loop {
            let chunk = extension
                .handle_transcript_record(serde_json::json!({
                    "session_id": "agent:s",
                    "record_ref": record_ref,
                    "offset": offset,
                }))
                .await
                .unwrap();
            assert_eq!(chunk["state"], "ready", "{chunk}");
            let raw = chunk["raw"].as_str().expect("a chunk");
            assembled.push_str(raw);
            offset = chunk["next_offset"].as_u64().expect("a next offset");
            if chunk["has_more"] != true {
                break;
            }
        }
        assert_eq!(assembled, line, "the record was truncated or reordered");
        assert_eq!(
            offset,
            record["size_bytes"].as_u64().unwrap(),
            "the assembled length does not match the reported size"
        );
    }

    #[tokio::test]
    async fn a_reference_for_an_unvisible_transcript_is_not_found() {
        let (_root, _guard) = projects_with_lines("aaa", &[spoken("u1", "user", "one")]);
        let extension = ClaudeCodeAgentExtension::new(Arc::new(FixedContext::at(Some(BOUND_CWD))));
        let foreign = records::encode_record_ref("not-visible", 0, 0x0123_4567_89ab_cdef);

        let value = extension
            .handle_transcript_record(serde_json::json!({
                "session_id": "agent:s",
                "record_ref": foreign,
            }))
            .await
            .unwrap();
        assert_eq!(value["state"], "not_found", "{value}");
        assert!(value.get("raw").is_none(), "{value}");
    }

    #[tokio::test]
    async fn a_raw_page_withholds_an_unfinished_trailing_line() {
        let (root, _guard) = projects_with_lines("aaa", &[spoken("u1", "user", "one")]);
        let path = root.path().join("-work-bound").join("aaa.jsonl");
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(path)
            .expect("open transcript");
        use std::io::Write as _;
        file.write_all(b"{\"type\":\"user\",\"uuid\":\"u2\",\"mess")
            .expect("append a partial record");

        let extension = ClaudeCodeAgentExtension::new(Arc::new(FixedContext::at(Some(BOUND_CWD))));
        let value = extension
            .handle_transcript_records(
                serde_json::json!({"session_id": "agent:s", "transcript_id": "aaa"}),
            )
            .await
            .unwrap();

        assert_eq!(
            raw_records(&value).len(),
            1,
            "an unfinished line became a record"
        );
        assert_eq!(value["partial_tail"], true, "{value}");
    }

    #[tokio::test]
    async fn a_raw_error_response_names_no_transcript_content_or_path() {
        let (root, _guard) = projects_with_lines("aaa", &[spoken("u1", "user", "secret body")]);
        let extension = ClaudeCodeAgentExtension::new(Arc::new(FixedContext::at(Some(BOUND_CWD))));
        let other = serde_json::json!({
            "type": "user",
            "uuid": "b1",
            "cwd": BOUND_CWD,
            "sessionId": "bbb",
            "message": {"role": "user", "content": "other secret"},
        })
        .to_string();
        std::fs::write(
            root.path().join("-work-bound").join("bbb.jsonl"),
            format!("{other}\n"),
        )
        .expect("write the other transcript");

        let not_found = extension
            .handle_transcript_records(serde_json::json!({
                "session_id": "agent:s",
                "transcript_id": "missing",
            }))
            .await
            .unwrap();
        let json = not_found.to_string();
        assert!(!json.contains("secret body"), "{json}");
        assert!(
            !json.contains(".jsonl") && !json.contains("subagents"),
            "{json}"
        );
        assert_eq!(not_found["state"], "not_found", "{json}");
    }

    /// A project holding one session and the subagents it spawned.
    fn project_with_subagents(
        session: &str,
        agents: &[&str],
    ) -> (tempfile::TempDir, conversation::ProjectsRootForTest) {
        let root = tempfile::tempdir().expect("tempdir");
        let project = root.path().join("-work-bound");
        std::fs::create_dir_all(&project).expect("project directory");
        std::fs::write(
            project.join(format!("{session}.jsonl")),
            format!("{}\n", spoken("u1", "user", "go")),
        )
        .expect("write the session transcript");
        if !agents.is_empty() {
            let dir = project.join(session).join("subagents");
            std::fs::create_dir_all(&dir).expect("subagents directory");
            for agent in agents {
                let record = serde_json::json!({
                    "type": "assistant",
                    "uuid": format!("a-{agent}"),
                    "timestamp": "2026-09-25T00:00:02Z",
                    "cwd": BOUND_CWD,
                    "sessionId": session,
                    "isSidechain": true,
                    "message": {"role": "assistant", "content": "work"},
                })
                .to_string();
                std::fs::write(
                    dir.join(format!("agent-{agent}.jsonl")),
                    format!("{record}\n"),
                )
                .expect("write the subagent transcript");
            }
        }
        let guard = conversation::ProjectsRootForTest::set(root.path().to_path_buf());
        (root, guard)
    }

    #[tokio::test]
    async fn transcripts_list_the_session_and_the_subagents_it_spawned() {
        // The difference between this unit and `claude-code.conversations`, in
        // one assertion: the conversation list shows the session, and this one
        // shows the session *and* what it delegated to.
        let (_root, _guard) = project_with_subagents("aaa", &["one", "two"]);
        let extension = ClaudeCodeAgentExtension::new(Arc::new(FixedContext::at(Some(BOUND_CWD))));

        let value = extension
            .handle_transcripts(serde_json::json!({"session_id": "agent:s"}))
            .await
            .unwrap();

        assert_eq!(value["state"], "ready", "{value}");
        let items = value["items"].as_array().expect("items");
        assert_eq!(items.len(), 3, "the session and both subagents: {value}");
        assert_eq!(
            items.iter().filter(|i| i["kind"] == "sidechain").count(),
            2,
            "{value}"
        );
        assert_eq!(
            items.iter().filter(|i| i["kind"] == "primary").count(),
            1,
            "{value}"
        );
        for sidechain in items.iter().filter(|i| i["kind"] == "sidechain") {
            assert_eq!(sidechain["parent_id"], "aaa", "{sidechain}");
            assert!(sidechain["agent_id"].is_string(), "{sidechain}");
        }
        assert!(
            !value.to_string().contains("subagents"),
            "the response leaks where the transcripts are: {value}"
        );
    }

    #[tokio::test]
    async fn a_host_that_cannot_name_the_cwd_answers_unavailable_not_empty() {
        // `unavailable` is not an empty list: an empty list is a claim about the
        // cwd, and this is the case where nothing can be claimed about it.
        let (_root, _guard) = project_with_subagents("aaa", &["one"]);
        let extension = ClaudeCodeAgentExtension::new(Arc::new(FixedContext::at(None)));

        let value = extension
            .handle_transcripts(serde_json::json!({"session_id": "agent:s"}))
            .await
            .unwrap();

        assert_eq!(value["state"], "unavailable", "{value}");
        assert!(
            !value.as_object().is_some_and(|o| o.contains_key("items")),
            "an unavailable answer claimed the cwd holds nothing: {value}"
        );
    }

    #[tokio::test]
    async fn transcripts_are_paginated_and_a_bad_cursor_is_an_error() {
        // A 464-subagent corpus is not a page, so the list has to page — and a
        // cursor that is not a position is an error rather than a silent first
        // page, which would hide the caller's bug behind a plausible answer.
        let (_root, _guard) = project_with_subagents("aaa", &["one", "two"]);
        let extension = ClaudeCodeAgentExtension::new(Arc::new(FixedContext::at(Some(BOUND_CWD))));

        let first = extension
            .handle_transcripts(serde_json::json!({"session_id": "agent:s", "limit": 2}))
            .await
            .unwrap();
        assert_eq!(first["items"].as_array().map(Vec::len), Some(2), "{first}");
        assert_eq!(first["has_more"], true, "{first}");

        let second = extension
            .handle_transcripts(serde_json::json!({
                "session_id": "agent:s",
                "cursor": first["next_cursor"].clone(),
            }))
            .await
            .unwrap();
        assert_eq!(second["has_more"], false, "{second}");
        assert_eq!(
            second["items"].as_array().map(Vec::len),
            Some(1),
            "{second}"
        );

        let bad = extension
            .handle_transcripts(serde_json::json!({"session_id": "agent:s", "cursor": "nope"}))
            .await
            .unwrap();
        assert_eq!(bad["state"], "error", "{bad}");
    }

    #[tokio::test]
    async fn a_transcripts_request_that_names_no_session_is_answered_not_propagated() {
        // A request that never gets a reply reads to the UI as a hang.
        let extension = ClaudeCodeAgentExtension::new(Arc::new(NoSessionContext));

        let value = extension
            .handle_transcripts(serde_json::json!({}))
            .await
            .unwrap();

        assert_eq!(value["state"], "error", "{value}");
        assert!(
            value["error"]
                .as_str()
                .is_some_and(|e| e.starts_with("bad_request")),
            "{value}"
        );
    }

    fn projects_with_lines(
        id: &str,
        lines: &[String],
    ) -> (tempfile::TempDir, conversation::ProjectsRootForTest) {
        let root = tempfile::tempdir().expect("tempdir");
        let project = root.path().join("-work-bound");
        std::fs::create_dir_all(&project).expect("project directory");
        let mut body = lines.join("\n");
        body.push('\n');
        std::fs::write(project.join(format!("{id}.jsonl")), body).expect("write the transcript");
        let guard = conversation::ProjectsRootForTest::set(root.path().to_path_buf());
        (root, guard)
    }

    fn spoken(uuid: &str, role: &str, text: &str) -> String {
        serde_json::json!({
            "type": role,
            "uuid": uuid,
            "timestamp": "2026-09-25T00:00:01Z",
            "cwd": BOUND_CWD,
            "sessionId": "aaa",
            "message": {"role": role, "content": text},
        })
        .to_string()
    }

    fn called(uuid: &str, call_id: &str, name: &str, input: Value) -> String {
        serde_json::json!({
            "type": "assistant",
            "uuid": uuid,
            "timestamp": "2026-09-25T00:00:02Z",
            "cwd": BOUND_CWD,
            "sessionId": "aaa",
            "message": {"role": "assistant", "content": [
                {"type": "tool_use", "id": call_id, "name": name, "input": input}
            ]},
        })
        .to_string()
    }

    fn answered(uuid: &str, call_id: &str, body: &str) -> String {
        serde_json::json!({
            "type": "user",
            "uuid": uuid,
            "timestamp": "2026-09-25T00:00:03Z",
            "cwd": BOUND_CWD,
            "sessionId": "aaa",
            "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": call_id, "content": body}
            ]},
        })
        .to_string()
    }

    /// An extension bound to a transcript built from `lines`.
    fn bound_to(
        lines: &[String],
    ) -> (
        tempfile::TempDir,
        conversation::ProjectsRootForTest,
        ClaudeCodeAgentExtension,
    ) {
        let (root, guard) = projects_with_lines("aaa", lines);
        let extension = ClaudeCodeAgentExtension::new(Arc::new(
            FixedContext::at(Some(BOUND_CWD)).bound(&transcript_path(root.path(), "aaa")),
        ));
        (root, guard, extension)
    }

    #[tokio::test]
    async fn a_messages_request_without_either_id_is_malformed() {
        // Both ids are required fields — visibility is per-Session-cwd, and the
        // explicit id is the only selection mechanism. A request missing either
        // is not a smaller question, it is no question.
        let extension = extension_with(Some("/work"), None);

        let no_session = extension
            .handle_messages(serde_json::json!({"conversation_id": "aaa"}))
            .await
            .unwrap();
        assert_eq!(no_session["state"], "error", "{no_session}");
        assert!(
            no_session["error"]
                .as_str()
                .unwrap_or_default()
                .contains("session_id"),
            "{no_session}"
        );

        let no_conversation = extension
            .handle_messages(serde_json::json!({"session_id": "agent:s"}))
            .await
            .unwrap();
        assert_eq!(no_conversation["state"], "error", "{no_conversation}");
        assert!(
            no_conversation["error"]
                .as_str()
                .unwrap_or_default()
                .contains("conversation_id"),
            "{no_conversation}"
        );
    }

    #[tokio::test]
    async fn a_host_that_cannot_name_the_session_answers_messages_unavailable() {
        let extension = ClaudeCodeAgentExtension::new(Arc::new(NoSessionContext));
        let value = extension
            .handle_messages(serde_json::json!({"session_id": "agent:s", "conversation_id": "aaa"}))
            .await
            .unwrap();
        assert_eq!(value["state"], "unavailable");
    }

    #[tokio::test]
    async fn an_unknown_conversation_is_not_found_and_nothing_stands_in_for_it() {
        // The substitution ban, pinned at the wire: the session is bound to
        // `aaa` and the caller asked for `nope`. `not_found` names no other
        // conversation — not the binding, not the newest, not the only one —
        // because a substituted answer is a guess the caller cannot detect.
        let (_root, _guard, extension) = bound_to(&[spoken("u1", "user", "hello")]);

        let value = extension
            .handle_messages(
                serde_json::json!({"session_id": "agent:s", "conversation_id": "nope"}),
            )
            .await
            .unwrap();

        assert_eq!(value["state"], "not_found", "{value}");
        assert!(
            value["conversation"].is_null(),
            "the binding must not be substituted: {value}"
        );
        assert!(value["items"].is_null(), "{value}");
    }

    #[tokio::test]
    async fn a_named_conversation_is_opened_with_the_full_item_shape() {
        // `conversation` is the same ConversationItem the list carries —
        // metadata included — so a client renders the header from the response
        // and never joins back against the list by id.
        let (_root, _guard, extension) = bound_to(&[spoken("u1", "user", "hello")]);

        let value = extension
            .handle_messages(serde_json::json!({"session_id": "agent:s", "conversation_id": "aaa"}))
            .await
            .unwrap();

        assert_eq!(value["state"], "ready", "{value}");
        assert_eq!(value["conversation"]["id"], "aaa", "{value}");
        assert_eq!(value["conversation"]["cwd"], BOUND_CWD, "{value}");
        assert_eq!(value["items"][0]["kind"], "message", "{value}");
        assert_eq!(value["items"][0]["role"], "user", "{value}");
        assert_eq!(value["items"][0]["content"][0]["text"], "hello", "{value}");
    }

    #[tokio::test]
    async fn reading_another_conversation_than_the_binding_is_reading_a_finished_one() {
        // Activity is a fact about *this* conversation relative to the Session,
        // not about the Session: bound to `aaa` and reading `bbb`, Claude
        // running does not make `bbb` live.
        let (root, _guard) = projects(&[
            ("aaa", BOUND_CWD, "2026-09-25T00:00:01Z"),
            ("bbb", BOUND_CWD, "2026-09-25T00:00:09Z"),
        ]);
        let extension = ClaudeCodeAgentExtension::new(Arc::new(
            FixedContext::at(Some(BOUND_CWD))
                .with_active(Some(true))
                .bound(&transcript_path(root.path(), "aaa")),
        ));

        let other = extension
            .handle_messages(serde_json::json!({"session_id": "agent:s", "conversation_id": "bbb"}))
            .await
            .unwrap();
        assert_eq!(other["state"], "ready", "{other}");
        assert_eq!(
            other["activity"], "inactive",
            "a conversation the binding does not name is not live: {other}"
        );

        let own = extension
            .handle_messages(serde_json::json!({"session_id": "agent:s", "conversation_id": "aaa"}))
            .await
            .unwrap();
        assert_eq!(own["activity"], "active", "{own}");
    }

    #[tokio::test]
    async fn an_activity_the_host_cannot_answer_is_unknown_in_the_page_too() {
        let (_root, _guard, extension) = bound_to(&[spoken("u1", "user", "hello")]);

        let value = extension
            .handle_messages(serde_json::json!({"session_id": "agent:s", "conversation_id": "aaa"}))
            .await
            .unwrap();

        assert_eq!(
            value["activity"], "unknown",
            "cannot-say must not read as finished: {value}"
        );
    }

    #[tokio::test]
    async fn a_tool_is_answered_with_its_outcome_at_the_wire() {
        // The wire-level proof of the engine's pairing: the response carries
        // one tool item with the paired result's body and status.
        let (_root, _guard, extension) = bound_to(&[
            called(
                "a1",
                "t1",
                "Bash",
                serde_json::json!({"command": "cargo test"}),
            ),
            answered("u1", "t1", "error: 1 test failed"),
        ]);

        let value = extension
            .handle_messages(serde_json::json!({"session_id": "agent:s", "conversation_id": "aaa"}))
            .await
            .unwrap();

        let tool = &value["items"][0]["tool"];
        assert_eq!(value["items"][0]["kind"], "tool", "{value}");
        assert_eq!(tool["call_id"], "t1", "{value}");
        assert_eq!(tool["summary"], "cargo test", "{value}");
        assert_eq!(
            tool["output"]["text"], "error: 1 test failed",
            "the result body is the whole point: {value}"
        );
        assert_eq!(
            tool["status"], "success",
            "a result with no `is_error` is a success, not an error: {value}"
        );
    }

    #[tokio::test]
    async fn a_bad_cursor_is_an_error_not_a_restart() {
        let (_root, _guard, extension) = bound_to(&[spoken("u1", "user", "hello")]);

        let value = extension
            .handle_messages(serde_json::json!({
                "session_id": "agent:s",
                "conversation_id": "aaa",
                "cursor": "not-a-position",
            }))
            .await
            .unwrap();
        assert_eq!(value["state"], "error", "{value}");
        assert!(
            value["error"]
                .as_str()
                .unwrap_or_default()
                .contains("cursor"),
            "{value}"
        );
    }

    #[tokio::test]
    async fn a_malformed_messages_request_is_answered_rather_than_dropped() {
        let extension = extension_with(Some("/work"), None);
        let value = extension
            .handle_messages(serde_json::json!({
                "session_id": "agent:s",
                "conversation_id": "aaa",
                "limit": "lots",
            }))
            .await
            .unwrap();
        assert_eq!(value["state"], "error");
        assert!(
            value["error"]
                .as_str()
                .unwrap_or_default()
                .contains("bad_request"),
            "the decode failure must say it was the request: {value}"
        );
    }

    #[tokio::test]
    async fn the_wire_dispatches_each_unit_to_its_own_handler() {
        // The claim `handle_command` makes: each wire names one unit and one
        // handler. Asserted on the responses' shapes differing, because a
        // dispatch test that only checked "not an error" would pass if both
        // arms ran the same handler.
        let (_root, _guard, extension) = bound_to(&[spoken("u1", "user", "hello")]);

        let listed = extension
            .handle_command(
                conversations::COMMAND,
                serde_json::json!({"session_id": "agent:s"}),
            )
            .await
            .unwrap();
        assert_eq!(listed["state"], "ready", "{listed}");
        assert!(
            listed["items"].as_array().is_some_and(|i| i.len() == 1),
            "conversations answers the list: {listed}"
        );

        let read = extension
            .handle_command(
                messages_protocol::COMMAND,
                serde_json::json!({"session_id": "agent:s", "conversation_id": "aaa"}),
            )
            .await
            .unwrap();
        assert_eq!(read["state"], "ready", "{read}");
        assert_eq!(read["conversation"]["id"], "aaa", "{read}");
        assert_eq!(read["items"][0]["kind"], "message", "{read}");
    }

    #[tokio::test]
    async fn a_path_outside_the_allowed_set_is_refused_before_anything_is_opened() {
        let extension = ClaudeCodeAgentExtension::new(Arc::new(NoSessionContext));
        let response = extension
            .read(ReadRequestV1 {
                scope: Scope::Global,
                session_id: None,
                path: "../../../etc/passwd".to_string(),
                offset: 0,
                limit: None,
            })
            .await;
        let value = serde_json::to_value(response).unwrap();
        // Either the allowlist refuses it or the root cannot be resolved; both
        // are refusals, and neither opens the file.
        assert!(
            matches!(
                value["error"].as_str(),
                Some("access_denied") | Some("not_found")
            ),
            "got {value}"
        );
    }

    // ---- Auto Memory (#2689) ------------------------------------------------

    /// A temporary home/config directory and an optional Git repository.
    struct MemoryFixture {
        _temp: tempfile::TempDir,
        repo: std::path::PathBuf,
        config: SessionClaudeConfig,
        config_dir: std::path::PathBuf,
    }

    fn memory_fixture(git: bool) -> MemoryFixture {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repository");
        if git {
            std::fs::create_dir_all(repo.join(".git")).expect("git directory");
        }
        let config_dir = temp.path().join("config");
        let config = SessionClaudeConfig {
            home: Some(temp.path().to_string_lossy().into_owned()),
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
            ..SessionClaudeConfig::default()
        };
        MemoryFixture {
            _temp: temp,
            repo,
            config,
            config_dir,
        }
    }

    impl MemoryFixture {
        fn memory_dir(&self) -> std::path::PathBuf {
            self.config_dir
                .join("projects")
                .join(memory::sanitized_project_key(&self.repo))
                .join("memory")
        }

        fn write_memory(&self, files: &[(&str, &str)]) {
            let root = self.memory_dir();
            std::fs::create_dir_all(&root).expect("memory directory");
            for (path, content) in files {
                let full = root.join(path);
                if let Some(parent) = full.parent() {
                    std::fs::create_dir_all(parent).expect("memory topic directory");
                }
                std::fs::write(&full, content).expect("memory file");
            }
        }

        fn extension_at(&self, cwd: &std::path::Path) -> ClaudeCodeAgentExtension {
            ClaudeCodeAgentExtension::new(Arc::new(
                FixedContext::at(Some(&cwd.to_string_lossy())).with_config(self.config.clone()),
            ))
        }
    }

    #[tokio::test]
    async fn memory_resolves_the_session_repository_without_a_picker() {
        // SC-01/SC-03: a nested session directory resolves to the repository,
        // and the answer is this repository's index and topic files.
        let fixture = memory_fixture(true);
        let nested = fixture.repo.join("crates/thing/src");
        std::fs::create_dir_all(&nested).expect("nested directory");
        fixture.write_memory(&[
            ("MEMORY.md", "# Index\n- topic"),
            ("feedback.md", "# Feedback"),
        ]);
        let extension = fixture.extension_at(&nested);

        let value = extension
            .handle_memory(serde_json::json!({"session_id": "agent:s"}))
            .await
            .unwrap();

        assert_eq!(value["state"], "ready", "{value}");
        assert_eq!(
            value["repository_root"],
            fixture.repo.to_string_lossy().as_ref(),
            "the repository root, not the nesting directory: {value}"
        );
        assert_eq!(value["repository_kind"], "git", "{value}");
        assert_eq!(
            value["memory_directory"],
            fixture.memory_dir().to_string_lossy().as_ref(),
            "{value}"
        );
        let paths: Vec<&str> = value["files"]
            .as_array()
            .expect("files")
            .iter()
            .filter_map(|file| file["path"].as_str())
            .collect();
        assert_eq!(paths, ["MEMORY.md", "feedback.md"], "{value}");
        assert_eq!(value["truncated"], false, "{value}");
    }

    #[tokio::test]
    async fn worktrees_share_memory_and_another_repository_cannot_see_it() {
        // SC-02: the linked worktree resolves to the main working copy's key;
        // a different repository does not see the main repository's files.
        let fixture = memory_fixture(true);
        let worktree = fixture._temp.path().join("worktree");
        let worktree_git_dir = fixture.repo.join(".git/worktrees/wt");
        std::fs::create_dir_all(&worktree_git_dir).expect("worktree git dir");
        std::fs::create_dir_all(&worktree).expect("worktree");
        std::fs::write(worktree_git_dir.join("commondir"), "../..\n").expect("commondir");
        let back_pointer = worktree.join(".git").to_string_lossy().into_owned();
        std::fs::write(worktree_git_dir.join("gitdir"), back_pointer).expect("back pointer");
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", worktree_git_dir.display()),
        )
        .expect("worktree .git");
        fixture.write_memory(&[("MEMORY.md", "# Main repository memory")]);

        let worktree_extension = fixture.extension_at(&worktree);
        let shared = worktree_extension
            .handle_memory(serde_json::json!({"session_id": "agent:wt"}))
            .await
            .unwrap();
        assert_eq!(shared["state"], "ready", "{shared}");
        assert_eq!(
            shared["memory_directory"],
            fixture.memory_dir().to_string_lossy().as_ref(),
            "a worktree must share the main working copy's memory: {shared}"
        );

        let other_repo = fixture._temp.path().join("other");
        std::fs::create_dir_all(other_repo.join(".git")).expect("other repository");
        let other_extension = fixture.extension_at(&other_repo);
        let other = other_extension
            .handle_memory(serde_json::json!({"session_id": "agent:other"}))
            .await
            .unwrap();
        assert_eq!(other["state"], "no_memory", "{other}");
        assert!(
            !other.to_string().contains("Main repository memory"),
            "another repository must not expose the first repository's memory: {other}"
        );
    }

    #[tokio::test]
    async fn memory_states_stay_distinct() {
        let no_host = ClaudeCodeAgentExtension::new(Arc::new(NoSessionContext));
        let unavailable = no_host
            .handle_memory(serde_json::json!({"session_id": "agent:s"}))
            .await
            .unwrap();
        assert_eq!(unavailable["state"], "unavailable", "{unavailable}");

        let fixture = memory_fixture(true);
        // The cwd is known, but the host cannot observe the Session's Claude
        // configuration: the default directory must not be assumed.
        let unobserved = ClaudeCodeAgentExtension::new(Arc::new(FixedContext::at(Some(
            &fixture.repo.to_string_lossy(),
        ))));
        let value = unobserved
            .handle_memory(serde_json::json!({"session_id": "agent:s"}))
            .await
            .unwrap();
        assert_eq!(value["state"], "unsupported_override", "{value}");
        assert!(
            value["memory_directory"].is_null(),
            "an unverifiable location must not be rendered as a default: {value}"
        );

        let missing = fixture
            .extension_at(&fixture.repo)
            .handle_memory(serde_json::json!({"session_id": "agent:s"}))
            .await
            .unwrap();
        assert_eq!(missing["state"], "no_memory", "{missing}");
        assert!(
            missing["memory_directory"].is_string(),
            "no_memory still discloses where it looked: {missing}"
        );

        std::fs::create_dir_all(fixture.repo.join(".claude")).expect("settings directory");
        std::fs::write(
            fixture.repo.join(".claude/settings.json"),
            r#"{"autoMemoryEnabled":false}"#,
        )
        .expect("settings");
        let disabled = fixture
            .extension_at(&fixture.repo)
            .handle_memory(serde_json::json!({"session_id": "agent:s"}))
            .await
            .unwrap();
        assert_eq!(disabled["state"], "disabled", "{disabled}");
    }

    #[tokio::test]
    async fn memory_reads_are_bounded_and_cannot_escape_the_memory_directory() {
        let fixture = memory_fixture(true);
        fixture.write_memory(&[("MEMORY.md", "# Index\n- one\n- two\n")]);

        let memory_directory = fixture.memory_dir().to_string_lossy().into_owned();
        let read = |path: &str, offset: u64, limit: Option<u64>| {
            let extension = fixture.extension_at(&fixture.repo);
            let path = path.to_string();
            let memory_directory = memory_directory.clone();
            async move {
                extension
                    .handle_memory_read(serde_json::json!({
                        "session_id": "agent:s",
                        "memory_directory": memory_directory,
                        "path": path,
                        "offset": offset,
                        "limit": limit,
                    }))
                    .await
                    .unwrap()
            }
        };

        let first = read("MEMORY.md", 0, Some(7)).await;
        assert_eq!(first["content"], "# Index", "{first}");
        assert_eq!(first["content_type"], "markdown", "{first}");
        assert_eq!(first["has_more"], true, "{first}");

        let second = read("MEMORY.md", 7, Some(7)).await;
        assert_eq!(second["content"], "\n- one\n", "{second}");

        for refused in ["../outside.md", "/etc/passwd", "notes.json"] {
            let value = read(refused, 0, None).await;
            assert_eq!(
                value["error"], "access_denied",
                "{refused} was not refused: {value}"
            );
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = fixture._temp.path().join("outside.md");
            std::fs::write(&outside, "secret").expect("outside file");
            symlink(&outside, fixture.memory_dir().join("link.md")).expect("symlink");
            let value = read("link.md", 0, None).await;
            assert_eq!(
                value["error"], "access_denied",
                "a symlink out of the memory root was followed: {value}"
            );
        }
    }

    #[tokio::test]
    async fn a_read_from_a_moved_repository_is_stale_memory() {
        // SC-05: the Session's repository can change between the snapshot and
        // a read. A read that named the old directory must not open the new
        // repository's file under the old list.
        let fixture = memory_fixture(true);
        fixture.write_memory(&[("MEMORY.md", "# Repository A")]);
        let extension = fixture.extension_at(&fixture.repo);
        let moved = fixture._temp.path().join("somewhere-else/memory");

        let stale = extension
            .handle_memory_read(serde_json::json!({
                "session_id": "agent:s",
                "memory_directory": moved.to_string_lossy(),
                "path": "MEMORY.md",
            }))
            .await
            .unwrap();
        assert_eq!(stale["error"], "stale_memory", "{stale}");
        assert!(
            !stale.to_string().contains("Repository A"),
            "a stale read returned content: {stale}"
        );

        let current = extension
            .handle_memory_read(serde_json::json!({
                "session_id": "agent:s",
                "memory_directory": fixture.memory_dir().to_string_lossy(),
                "path": "MEMORY.md",
            }))
            .await
            .unwrap();
        assert_eq!(current["content"], "# Repository A", "{current}");
    }

    #[tokio::test]
    async fn a_malformed_memory_request_is_answered_rather_than_dropped() {
        let extension = ClaudeCodeAgentExtension::new(Arc::new(NoSessionContext));

        let discovery = extension
            .handle_memory(serde_json::json!({}))
            .await
            .unwrap();
        assert_eq!(discovery["state"], "error", "{discovery}");
        assert!(
            discovery["error"]
                .as_str()
                .unwrap_or_default()
                .contains("bad_request"),
            "{discovery}"
        );

        let read = extension
            .handle_memory_read(serde_json::json!({"path": "MEMORY.md"}))
            .await
            .unwrap();
        assert!(
            read["error"]
                .as_str()
                .unwrap_or_default()
                .contains("bad_request"),
            "{read}"
        );
    }
}
