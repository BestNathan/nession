//! Read-only access to Codex's native rollout storage.
use std::{
    collections::{BTreeMap, VecDeque},
    fs::File,
    io::{BufRead, BufReader, Read},
    os::{
        fd::{AsFd, OwnedFd},
        unix::fs::MetadataExt,
    },
    path::{Component, Path},
};

use chrono::{DateTime, Utc};
use nession_coding_agent::read_model::{
    build_bounded_payload, build_safe_summary, build_text_block, correlate_tool_blocks,
    preview_of_record, sanitize_safe_ref, scoped_block_id, scoped_message_id_native,
    scoped_message_id_synthetic, stable_source_generation, AttachmentKind, ConversationSource,
    ConversationSummary as CanonicalConversationSummary, Coverage, IdentityProvenance,
    MessageActor, MessageBlock as CanonicalMessageBlock, MessageRecord as CanonicalMessageRecord,
    MessageRole, ObservedBinding, PayloadFormat, ProjectionFilter, ReadLimits,
    RuntimeStatusCategory, TextFormat, ToolCorrelation, ToolOutcome, TurnRef, TurnRefProvenance,
    MAX_REASONING_SUMMARY_BYTES, MAX_TEXT_BLOCK_BYTES, MAX_TOOL_INPUT_BYTES, MAX_TOOL_OUTPUT_BYTES,
};
use nession_coding_agent::read_pagination::{
    build_watermark, empty_live_canonical_snapshot, CanonicalHistorySnapshot,
    CanonicalMessageSnapshot, RetentionBoundary,
};
use nession_coding_agent::{
    Activity, Completeness, ConversationRef, ConversationSummary, HistoryScope, HistorySnapshot,
    MessageBlock, MessageKind, MessageRecord, MessageSnapshot, Refusal,
};
use rustix::fs::{open, openat, Dir, FileType, Mode, OFlags};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const RECORD_LIMIT: u64 = 256 * 1024;
const BYTES_LIMIT: usize = 16 * 1024 * 1024;
const ENTRY_LIMIT: usize = 20_000;
const ITEM_LIMIT: usize = 10_000;

fn io_error(error: rustix::io::Errno) -> Refusal {
    match error {
        rustix::io::Errno::NOENT => Refusal::NotFound,
        rustix::io::Errno::ACCESS | rustix::io::Errno::PERM | rustix::io::Errno::LOOP => {
            Refusal::Forbidden
        }
        _ => Refusal::BackendError,
    }
}

fn open_root(path: &Path) -> Result<OwnedFd, Refusal> {
    if !path.is_absolute() {
        return Err(Refusal::Forbidden);
    }
    let mut dir = open("/", DIRECTORY, Mode::empty()).map_err(io_error)?;
    for component in path.components() {
        match component {
            Component::RootDir => {}
            Component::Normal(name) => {
                dir = openat(dir, name, DIRECTORY, Mode::empty()).map_err(io_error)?
            }
            _ => return Err(Refusal::Forbidden),
        }
    }
    let info = rustix::fs::fstat(&dir).map_err(io_error)?;
    if info.st_uid != rustix::process::geteuid().as_raw() {
        return Err(Refusal::Forbidden);
    }
    Ok(dir)
}

enum RolloutReader {
    Plain(BufReader<File>),
    Zstd(BufReader<zstd::stream::read::Decoder<'static, BufReader<File>>>),
}

impl RolloutReader {
    fn open(file: File, compressed_zstd: bool) -> Result<Self, Refusal> {
        if compressed_zstd {
            let decoder =
                zstd::stream::read::Decoder::new(file).map_err(|_| Refusal::BackendError)?;
            Ok(Self::Zstd(BufReader::new(decoder)))
        } else {
            Ok(Self::Plain(BufReader::new(file)))
        }
    }

    fn read_bounded_line(&mut self, limit: u64, line: &mut Vec<u8>) -> std::io::Result<usize> {
        match self {
            Self::Plain(reader) => reader.take(limit).read_until(b'\n', line),
            Self::Zstd(reader) => reader.take(limit).read_until(b'\n', line),
        }
    }

    fn plain_file_mut(&mut self) -> Option<&mut File> {
        match self {
            Self::Plain(reader) => Some(reader.get_mut()),
            Self::Zstd(_) => None,
        }
    }
}

struct Rollout {
    summary: ConversationSummary,
    records: RolloutReader,
    header_bytes: usize,
    header_line: Vec<u8>,
    file_bytes: u64,
}

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str()
}

fn timestamp(value: &Value) -> Option<DateTime<Utc>> {
    field(value, "timestamp")?.parse().ok()
}

fn record(reader: &mut RolloutReader, line: &mut Vec<u8>) -> Result<Option<Value>, Refusal> {
    line.clear();
    let read = reader
        .read_bounded_line(RECORD_LIMIT + 1, line)
        .map_err(|_| Refusal::BackendError)?;
    if read == 0 {
        return Ok(None);
    }
    if u64::try_from(read).unwrap_or(u64::MAX) > RECORD_LIMIT || !line.ends_with(b"\n") {
        return Err(Refusal::BackendError);
    }
    serde_json::from_slice(line)
        .map(Some)
        .map_err(|_| Refusal::BackendError)
}

fn rollout(
    dir: impl AsFd,
    name: &std::ffi::CStr,
    scope: &HistoryScope,
    id: &str,
    compressed_zstd: bool,
) -> Result<Rollout, Refusal> {
    let fd = openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io_error)?;
    let file = File::from(fd);
    let metadata = file.metadata().map_err(|_| Refusal::BackendError)?;
    if !metadata.is_file() || metadata.uid() != rustix::process::geteuid().as_raw() {
        return Err(Refusal::Forbidden);
    }
    let mut records = RolloutReader::open(file, compressed_zstd)?;
    let mut line = Vec::new();
    let header = record(&mut records, &mut line)?.ok_or(Refusal::BackendError)?;
    let meta = header.get("payload").ok_or(Refusal::BackendError)?;
    if field(&header, "type") != Some("session_meta") || field(meta, "id") != Some(id) {
        return Err(Refusal::BackendError);
    }
    let header_line = line.clone();
    Ok(Rollout {
        summary: ConversationSummary {
            conversation_ref: ConversationRef {
                scope: scope.clone(),
                provider_conversation_id: id.into(),
            },
            title: None,
            cwd: field(meta, "cwd")
                .filter(|cwd| cwd.len() <= 4096)
                .map(str::to_owned),
            created_at: timestamp(meta),
            last_activity_at: metadata.modified().ok().map(DateTime::<Utc>::from),
            last_message_preview: None,
            activity: Activity::Unknown,
        },
        records,
        header_bytes: line.len(),
        header_line,
        file_bytes: metadata.len(),
    })
}

fn rollout_id(name: &std::ffi::CStr) -> Option<(&str, bool)> {
    let text = name.to_str().ok()?.strip_prefix("rollout-")?;
    let (stem, compressed_zstd) = if let Some(s) = text.strip_suffix(".jsonl.zst") {
        (s, true)
    } else if let Some(s) = text.strip_suffix(".jsonl") {
        (s, false)
    } else {
        return None;
    };
    let id = stem.get(stem.len().checked_sub(36)?..)?;
    (Uuid::parse_str(id).ok()?.hyphenated().to_string() == id).then_some((id, compressed_zstd))
}

struct Scan<'a> {
    scope: &'a HistoryScope,
    target: Option<&'a str>,
    entries: usize,
    partial: bool,
    summaries: BTreeMap<String, ConversationSummary>,
    selected: Option<Rollout>,
}

impl Scan<'_> {
    fn walk(&mut self, directory: &OwnedFd, depth: u8) -> Result<(), Refusal> {
        let mut entries = Dir::read_from(directory).map_err(io_error)?;
        while let Some(entry) = entries.read() {
            let entry = entry.map_err(io_error)?;
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            self.entries += 1;
            if self.entries > ENTRY_LIMIT {
                return Err(Refusal::BackendError);
            }
            if entry.file_type() == FileType::Directory {
                if depth < 3 {
                    let sub =
                        openat(directory, name, DIRECTORY, Mode::empty()).map_err(io_error)?;
                    self.walk(&sub, depth + 1)?;
                } else {
                    self.partial = true;
                }
                continue;
            }
            let Some((id, compressed_zstd)) = rollout_id(name) else {
                if entry.file_type() == FileType::Symlink
                    || name.to_bytes().starts_with(b"rollout-")
                {
                    self.partial = true;
                }
                continue;
            };
            if self.target.is_some_and(|target| id != target) {
                continue;
            }
            match rollout(directory, name, self.scope, id, compressed_zstd) {
                Ok(item) => {
                    if self.target.is_some() {
                        if self.selected.replace(item).is_some() {
                            return Err(Refusal::Conflict);
                        }
                    } else if self.summaries.insert(id.to_owned(), item.summary).is_some()
                        || self.summaries.len() > ITEM_LIMIT
                    {
                        return Err(Refusal::Conflict);
                    }
                }
                Err(Refusal::NotFound) if self.target.is_some() => {}
                Err(err) if self.target.is_some() => return Err(err),
                Err(_) => self.partial = true,
            }
        }
        Ok(())
    }
}

fn scan<'a>(
    root: &Path,
    scope: &'a HistoryScope,
    target: Option<&'a str>,
) -> Result<Scan<'a>, Refusal> {
    let mut scan = Scan {
        scope,
        target,
        entries: 0,
        partial: false,
        summaries: BTreeMap::new(),
        selected: None,
    };
    let root = match open_root(root) {
        Ok(root) => root,
        Err(Refusal::NotFound) => return Ok(scan),
        Err(error) => return Err(error),
    };
    for name in ["sessions", "archived_sessions"] {
        match openat(&root, name, DIRECTORY, Mode::empty()) {
            Ok(dir) => scan.walk(&dir, 0)?,
            Err(rustix::io::Errno::NOENT) => {}
            Err(error) => return Err(io_error(error)),
        }
    }
    Ok(scan)
}

fn fingerprint(value: &impl serde::Serialize) -> Result<String, Refusal> {
    let bytes = serde_json::to_vec(value).map_err(|_| Refusal::BackendError)?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

pub(crate) fn conversations(root: &Path, scope: &HistoryScope) -> Result<HistorySnapshot, Refusal> {
    let scan = scan(root, scope, None)?;
    let items: Vec<_> = scan.summaries.into_values().collect();
    let completeness = if scan.partial {
        Completeness::Partial
    } else {
        Completeness::Complete
    };
    Ok(HistorySnapshot {
        generation: fingerprint(&(&items, completeness))?,
        items,
        completeness,
    })
}

fn response_item(payload: &Value) -> Option<(MessageKind, Vec<MessageBlock>)> {
    let native_kind = field(payload, "type")?;
    match native_kind {
        "message" => {
            let kind = match field(payload, "role")? {
                "user" => MessageKind::User,
                "assistant" => MessageKind::Assistant,
                "system" | "developer" => return None,
                _ => MessageKind::Unknown,
            };
            let blocks = payload
                .get("content")?
                .as_array()?
                .iter()
                .map(|content| match field(content, "text") {
                    Some(text) => MessageBlock::Text { text: text.into() },
                    None => MessageBlock::Unknown {
                        native_kind: field(content, "type").unwrap_or("unknown").into(),
                    },
                })
                .collect();
            Some((kind, blocks))
        }
        "function_call" | "custom_tool_call" => Some((
            MessageKind::Tool,
            vec![MessageBlock::ToolCall {
                name: field(payload, "name")?.into(),
                native_reference: field(payload, "call_id").map(str::to_owned),
            }],
        )),
        "function_call_output" | "custom_tool_call_output" => Some((
            MessageKind::Tool,
            vec![MessageBlock::ToolResult {
                text: field(payload, "output").map(str::to_owned),
                native_reference: field(payload, "call_id").map(str::to_owned),
            }],
        )),
        _ => Some((
            MessageKind::Unknown,
            vec![MessageBlock::Unknown {
                native_kind: native_kind.into(),
            }],
        )),
    }
}

pub(crate) fn messages(
    root: &Path,
    conversation: &ConversationRef,
) -> Result<MessageSnapshot, Refusal> {
    let id = &conversation.provider_conversation_id;
    if !Uuid::parse_str(id).is_ok_and(|parsed| parsed.hyphenated().to_string() == *id) {
        return Err(Refusal::InvalidArgument);
    }
    let scan = scan(root, &conversation.scope, Some(id))?;
    let mut rollout = scan.selected.ok_or(Refusal::NotFound)?;
    let mut items = Vec::new();
    let mut offset = rollout.header_bytes;
    let mut turn_id = None;
    let mut line = Vec::new();
    let mut completeness = Completeness::Complete;
    loop {
        let position = offset;
        let row = match record(&mut rollout.records, &mut line) {
            Ok(Some(row)) => row,
            Ok(None) => break,
            Err(_) => {
                completeness = Completeness::Partial;
                break;
            }
        };
        offset += line.len();
        if offset > BYTES_LIMIT || items.len() >= ITEM_LIMIT {
            completeness = Completeness::Partial;
            break;
        }
        let Some(payload) = row.get("payload") else {
            completeness = Completeness::Partial;
            continue;
        };
        match field(&row, "type") {
            Some("event_msg") if field(payload, "type") == Some("task_started") => {
                turn_id = field(payload, "turn_id").map(str::to_owned);
            }
            Some("event_msg")
                if field(payload, "type") == Some("task_complete")
                    || field(payload, "type") == Some("turn_aborted") =>
            {
                turn_id = None;
            }
            Some("response_item") => {
                if let Some((kind, blocks)) = response_item(payload) {
                    items.push(MessageRecord {
                        message_id: format!("{id}:{position}"),
                        kind,
                        created_at: timestamp(&row),
                        blocks,
                        native_turn_ref: turn_id.clone(),
                        native_item_ref: field(payload, "id").map(str::to_owned),
                    });
                }
            }
            _ => {}
        }
    }
    let generation = fingerprint(&(&rollout.summary, offset, completeness, &items))?;
    Ok(MessageSnapshot {
        generation,
        conversation: rollout.summary,
        items,
        completeness,
    })
}

/// Verified metadata extracted from a single open Codex rollout JSONL file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedRolloutObservation {
    pub conversation_id: String,
    pub activity: nession_coding_agent::RuntimeActivity,
    pub active_turn_ref: Option<String>,
}

/// Strictly verify one candidate rollout file path held open by a live Codex
/// process against `root/sessions/` containment and its `session_meta.id`
/// header, then read at most the final 32 KiB for native turn markers.
pub fn verify_rollout_and_tail(
    root: &Path,
    candidate: &Path,
) -> Option<VerifiedRolloutObservation> {
    use std::io::Seek;
    use std::io::SeekFrom;

    const TAIL_BYTES: u64 = 32 * 1024;

    if !root.is_absolute() || !candidate.is_absolute() {
        return None;
    }
    let sessions_root = root.join("sessions");
    let canonical_base = root.canonicalize().ok()?;
    let canonical_root = sessions_root.canonicalize().ok()?;
    let canonical_candidate = candidate.canonicalize().ok()?;
    if !canonical_candidate.starts_with(&canonical_root) {
        return None;
    }
    let file_name = canonical_candidate.file_name()?.to_str()?;
    let stem = file_name.strip_prefix("rollout-")?.strip_suffix(".jsonl")?;
    // Rollout filenames end in the hyphenated 36-char UUID (`...-<uuid>`).
    if stem.len() < 36 {
        return None;
    }
    let id_candidate = &stem[stem.len() - 36..];
    if !Uuid::parse_str(id_candidate)
        .is_ok_and(|parsed| parsed.hyphenated().to_string() == id_candidate)
    {
        return None;
    }

    let relative = canonical_candidate.strip_prefix(&canonical_base).ok()?;
    let mut dir = open_root(&canonical_base).ok()?;
    let mut components = relative.components().peekable();
    while let Some(component) = components.next() {
        let Component::Normal(name) = component else {
            return None;
        };
        if components.peek().is_some() {
            dir = openat(dir, name, DIRECTORY, Mode::empty()).ok()?;
        } else {
            let c_name = std::ffi::CString::new(name.to_str()?).ok()?;
            let mut rollout = rollout(
                &dir,
                &c_name,
                &HistoryScope {
                    agent_id: String::new(),
                    provider_id: "codex".into(),
                    storage_scope_id: String::new(),
                },
                id_candidate,
                false,
            )
            .ok()?;

            // Read bounded tail only (never scan full transcript).
            let mut activity = nession_coding_agent::RuntimeActivity::Unknown;
            let mut active_turn_ref = None;
            let file = rollout.records.plain_file_mut()?;
            if let Ok(meta) = file.metadata() {
                let len = meta.len();
                let header_len = u64::try_from(rollout.header_bytes).unwrap_or(0);
                if len > header_len {
                    let start = len.saturating_sub(TAIL_BYTES).max(header_len);
                    let skip_partial = start > header_len;
                    if file.seek(SeekFrom::Start(start)).is_ok() {
                        let mut buf = Vec::new();
                        let _ = file.by_ref().take(TAIL_BYTES).read_to_end(&mut buf);
                        let text = String::from_utf8_lossy(&buf);
                        let slice = if skip_partial {
                            text.find('\n').map_or("", |pos| &text[pos + 1..])
                        } else {
                            text.as_ref()
                        };
                        for line in slice.lines() {
                            if line.trim().is_empty() {
                                continue;
                            }
                            let Ok(row) = serde_json::from_str::<Value>(line) else {
                                continue;
                            };
                            if field(&row, "type") != Some("event_msg") {
                                continue;
                            }
                            let Some(payload) = row.get("payload") else {
                                continue;
                            };
                            match field(payload, "type") {
                                Some("task_started") => {
                                    activity = nession_coding_agent::RuntimeActivity::Busy;
                                    active_turn_ref = field(payload, "turn_id").map(str::to_owned);
                                }
                                Some("task_complete") | Some("turn_aborted") => {
                                    activity = nession_coding_agent::RuntimeActivity::Idle;
                                    active_turn_ref = None;
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
            return Some(VerifiedRolloutObservation {
                conversation_id: id_candidate.to_string(),
                activity,
                active_turn_ref,
            });
        }
    }
    None
}

pub(crate) fn empty_live_messages(
    conversation: &ConversationRef,
    cwd: Option<String>,
) -> Result<MessageSnapshot, Refusal> {
    let id = &conversation.provider_conversation_id;
    if !Uuid::parse_str(id).is_ok_and(|parsed| parsed.hyphenated().to_string() == *id) {
        return Err(Refusal::InvalidArgument);
    }
    let summary = ConversationSummary {
        conversation_ref: conversation.clone(),
        title: None,
        cwd: cwd.filter(|value| value.len() <= 4096),
        created_at: None,
        last_activity_at: None,
        last_message_preview: None,
        activity: Activity::Unknown,
    };
    let items = Vec::new();
    let completeness = Completeness::Pending;
    let generation = fingerprint(&(&summary, 0usize, completeness, &items))?;
    Ok(MessageSnapshot {
        generation,
        conversation: summary,
        items,
        completeness,
    })
}

enum RolloutLine {
    Eof,
    PartialTail,
    Oversized,
    Malformed,
    Parsed(Value),
}

fn read_rollout_line(reader: &mut RolloutReader, line: &mut Vec<u8>) -> RolloutLine {
    line.clear();
    let read = match reader.read_bounded_line(RECORD_LIMIT + 1, line) {
        Ok(n) => n,
        Err(_) => return RolloutLine::Malformed,
    };
    if read == 0 {
        return RolloutLine::Eof;
    }
    if u64::try_from(read).unwrap_or(u64::MAX) > RECORD_LIMIT {
        return RolloutLine::Oversized;
    }
    if !line.ends_with(b"\n") {
        return RolloutLine::PartialTail;
    }
    match serde_json::from_slice::<Value>(line) {
        Ok(value) => RolloutLine::Parsed(value),
        Err(_) => RolloutLine::Malformed,
    }
}

fn canonical_summary_from_legacy(summary: &ConversationSummary) -> CanonicalConversationSummary {
    let source_generation =
        fingerprint(&(&summary.conversation_ref, summary.created_at)).unwrap_or_default();
    CanonicalConversationSummary {
        conversation_ref: summary.conversation_ref.clone(),
        source: ConversationSource {
            provider_id: summary.conversation_ref.scope.provider_id.clone(),
            source_kind: "codex_rollout".to_string(),
            resource_id: Some(summary.conversation_ref.provider_conversation_id.clone()),
            source_generation,
        },
        title: summary.title.clone(),
        cwd: summary.cwd.clone(),
        created_at: summary.created_at,
        last_activity_at: summary.last_activity_at,
        last_message_preview: summary.last_message_preview.clone(),
        activity: Activity::Unknown,
        coverage: Coverage::unknown_empty(),
        binding: ObservedBinding::Unbound,
    }
}

/// List authorized Codex rollouts using the canonical read model (#5709).
pub fn list_canonical_conversations(
    root: &Path,
    scope: &HistoryScope,
) -> Result<CanonicalHistorySnapshot, Refusal> {
    let scan = scan(root, scope, None)?;
    let items: Vec<_> = scan
        .summaries
        .into_values()
        .map(|s| canonical_summary_from_legacy(&s))
        .collect();
    let completeness = if scan.partial {
        Completeness::Partial
    } else {
        Completeness::Complete
    };
    let generation = fingerprint(&(&items, completeness))?;
    Ok(CanonicalHistorySnapshot {
        generation,
        completeness,
        items,
        boundary: RetentionBoundary::default(),
    })
}

/// Read the canonical conversation timeline for one Codex rollout using
/// default bounded retention limits (#5709).
pub fn read_canonical_messages(
    root: &Path,
    conversation: &ConversationRef,
) -> Result<CanonicalMessageSnapshot, Refusal> {
    read_canonical_messages_with_limits(root, conversation, ReadLimits::default())
}

/// Read the canonical conversation timeline for one Codex rollout using
/// explicit [`ReadLimits`] (#5709). Reuses the existing `openat`/`NOFOLLOW`
/// containment scanner.
pub fn read_canonical_messages_with_limits(
    root: &Path,
    conversation: &ConversationRef,
    limits: ReadLimits,
) -> Result<CanonicalMessageSnapshot, Refusal> {
    let id = &conversation.provider_conversation_id;
    if !Uuid::parse_str(id).is_ok_and(|parsed| parsed.hyphenated().to_string() == *id) {
        return Err(Refusal::InvalidArgument);
    }
    let scan = scan(root, &conversation.scope, Some(id))?;
    let mut rollout = scan.selected.ok_or(Refusal::NotFound)?;
    let source_generation = stable_source_generation(&rollout.header_line);
    let mut offset = rollout.header_bytes;
    let mut line = Vec::new();
    let mut active_turn: Option<TurnRef> = None;
    let mut coverage = Coverage {
        source_completeness: Completeness::Complete,
        raw_records: 0,
        projected_records: 0,
        filtered_records: 0,
        unknown_records: 0,
        malformed_records: 0,
        unreadable_records: 0,
        partial_tail: false,
        applied_filters: Vec::new(),
    };
    let mut older_history_truncated = false;
    let mut newer_history_truncated = false;
    let mut omitted_older_records = 0u64;
    let mut limit_reason = None;
    let mut next_order = 0u64;
    let mut retained: VecDeque<CanonicalMessageRecord> = VecDeque::new();
    let max_items = limits.max_snapshot_items.max(1);

    let push_record = |retained: &mut VecDeque<CanonicalMessageRecord>,
                       rec: CanonicalMessageRecord,
                       older_trunc: &mut bool,
                       omitted: &mut u64,
                       reason: &mut Option<String>,
                       cov: &mut Coverage| {
        retained.push_back(rec);
        while retained.len() > max_items {
            retained.pop_front();
            *older_trunc = true;
            *omitted = omitted.saturating_add(1);
            *reason = Some("max_snapshot_items_exceeded".to_string());
            cov.add_filter(ProjectionFilter::HistoryWindowCapped);
        }
    };

    loop {
        let position = offset as u64;
        let row = match read_rollout_line(&mut rollout.records, &mut line) {
            RolloutLine::Eof => break,
            RolloutLine::PartialTail => {
                coverage.partial_tail = true;
                coverage.source_completeness = Completeness::Partial;
                break;
            }
            RolloutLine::Oversized => {
                coverage.raw_records = coverage.raw_records.saturating_add(1);
                coverage.unreadable_records = coverage.unreadable_records.saturating_add(1);
                coverage.source_completeness = Completeness::Partial;
                let msg_id = scoped_message_id_synthetic(id, &source_generation, position);
                let block_id = scoped_block_id(&msg_id, 0);
                push_record(
                    &mut retained,
                    CanonicalMessageRecord {
                        message_id: msg_id,
                        identity_provenance: IdentityProvenance::SyntheticOffset,
                        revision: 1,
                        source_order: next_order,
                        source_offset: Some(position),
                        created_at: None,
                        role: MessageRole::Unknown,
                        actor: MessageActor::Unknown,
                        parent_ref: None,
                        subagent_ref: None,
                        is_sidechain: false,
                        turn_ref: active_turn.clone(),
                        native_item_ref: None,
                        blocks: vec![CanonicalMessageBlock::Unknown {
                            block_id,
                            native_kind: "oversized_record".to_string(),
                            safe_summary: Some("record_exceeds_line_limit".to_string()),
                            source_ref: Some(format!("offset:{position}")),
                        }],
                    },
                    &mut older_history_truncated,
                    &mut omitted_older_records,
                    &mut limit_reason,
                    &mut coverage,
                );
                break;
            }
            RolloutLine::Malformed => {
                offset = offset.saturating_add(line.len());
                coverage.raw_records = coverage.raw_records.saturating_add(1);
                coverage.malformed_records = coverage.malformed_records.saturating_add(1);
                coverage.source_completeness = Completeness::Partial;
                let msg_id = scoped_message_id_synthetic(id, &source_generation, position);
                let block_id = scoped_block_id(&msg_id, 0);
                push_record(
                    &mut retained,
                    CanonicalMessageRecord {
                        message_id: msg_id,
                        identity_provenance: IdentityProvenance::SyntheticOffset,
                        revision: 1,
                        source_order: next_order,
                        source_offset: Some(position),
                        created_at: None,
                        role: MessageRole::Unknown,
                        actor: MessageActor::Unknown,
                        parent_ref: None,
                        subagent_ref: None,
                        is_sidechain: false,
                        turn_ref: active_turn.clone(),
                        native_item_ref: None,
                        blocks: vec![CanonicalMessageBlock::Unknown {
                            block_id,
                            native_kind: "malformed_record".to_string(),
                            safe_summary: Some("invalid_json_record".to_string()),
                            source_ref: Some(format!("offset:{position}")),
                        }],
                    },
                    &mut older_history_truncated,
                    &mut omitted_older_records,
                    &mut limit_reason,
                    &mut coverage,
                );
                next_order = next_order.saturating_add(1);
                continue;
            }
            RolloutLine::Parsed(row) => row,
        };

        offset = offset.saturating_add(line.len());
        coverage.raw_records = coverage.raw_records.saturating_add(1);
        if offset > limits.max_snapshot_bytes {
            newer_history_truncated = true;
            limit_reason = Some("max_snapshot_bytes_exceeded".to_string());
            coverage.source_completeness = Completeness::Partial;
            coverage.add_filter(ProjectionFilter::HistoryWindowCapped);
            break;
        }

        let Some(payload) = row.get("payload") else {
            coverage.malformed_records = coverage.malformed_records.saturating_add(1);
            coverage.source_completeness = Completeness::Partial;
            continue;
        };

        let created_at = timestamp(&row);
        let row_type = field(&row, "type");
        if let Some(rec) = map_codex_record(
            id,
            &source_generation,
            position,
            next_order,
            row_type,
            payload,
            created_at,
            &mut active_turn,
            &mut coverage,
        ) {
            push_record(
                &mut retained,
                rec,
                &mut older_history_truncated,
                &mut omitted_older_records,
                &mut limit_reason,
                &mut coverage,
            );
            next_order = next_order.saturating_add(1);
        }
    }

    let mut items: Vec<CanonicalMessageRecord> = retained.into_iter().collect();
    correlate_tool_blocks(&mut items);
    coverage.projected_records = u64::try_from(items.len()).unwrap_or(u64::MAX);
    if older_history_truncated
        || newer_history_truncated
        || coverage.partial_tail
        || coverage.malformed_records > 0
        || coverage.unreadable_records > 0
    {
        coverage.source_completeness = Completeness::Partial;
    }

    let watermark = build_watermark(&items, rollout.file_bytes);
    let boundary = RetentionBoundary {
        older_history_truncated,
        newer_history_truncated,
        omitted_older_records: older_history_truncated.then_some(omitted_older_records),
        limit_reason,
    };

    let mut summary = canonical_summary_from_legacy(&rollout.summary);
    summary.source = ConversationSource {
        provider_id: conversation.scope.provider_id.clone(),
        source_kind: "codex_rollout".to_string(),
        resource_id: Some(id.clone()),
        source_generation: source_generation.clone(),
    };
    summary.last_message_preview = items.iter().rev().find_map(preview_of_record);
    summary.coverage = coverage.clone();

    Ok(CanonicalMessageSnapshot {
        source_generation,
        conversation: summary,
        items,
        coverage,
        watermark,
        boundary,
    })
}

fn codex_identity(
    conv_id: &str,
    source_generation: &str,
    position: u64,
    payload: &Value,
) -> (String, IdentityProvenance, Option<String>) {
    if let Some(native_id) = field(payload, "id").filter(|s| !s.is_empty()) {
        (
            scoped_message_id_native(conv_id, native_id),
            IdentityProvenance::NativeUid,
            Some(native_id.to_string()),
        )
    } else {
        (
            scoped_message_id_synthetic(conv_id, source_generation, position),
            IdentityProvenance::SyntheticOffset,
            None,
        )
    }
}

fn extract_visible_reasoning_summary(payload: &Value) -> Option<String> {
    match payload.get("summary")? {
        Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
        Value::Array(items) => {
            let parts: Vec<&str> = items
                .iter()
                .filter_map(|item| {
                    if let Some(s) = item.as_str() {
                        Some(s)
                    } else {
                        item.get("text").and_then(Value::as_str)
                    }
                })
                .filter(|s| !s.trim().is_empty())
                .collect();
            (!parts.is_empty()).then(|| parts.join("\n"))
        }
        _ => None,
    }
}

fn codex_tool_input(payload: &Value) -> Option<(String, PayloadFormat)> {
    let raw = payload.get("arguments").or_else(|| payload.get("input"))?;
    match raw {
        Value::String(s) if !s.is_empty() => {
            let is_json = serde_json::from_str::<Value>(s).is_ok();
            Some((
                s.clone(),
                if is_json {
                    PayloadFormat::Json
                } else {
                    PayloadFormat::Text
                },
            ))
        }
        Value::Object(_) | Value::Array(_) => serde_json::to_string_pretty(raw)
            .ok()
            .map(|s| (s, PayloadFormat::Json)),
        Value::Null => None,
        other => Some((other.to_string(), PayloadFormat::Json)),
    }
}

fn codex_tool_outcome(payload: &Value) -> ToolOutcome {
    if let Some(is_error) = payload.get("is_error").and_then(Value::as_bool) {
        return if is_error {
            ToolOutcome::Error
        } else {
            ToolOutcome::Success
        };
    }
    match field(payload, "status").map(str::to_ascii_lowercase) {
        Some(ref s) if matches!(s.as_str(), "error" | "failed" | "failure") => ToolOutcome::Error,
        Some(ref s) if matches!(s.as_str(), "ok" | "success" | "succeeded" | "completed") => {
            ToolOutcome::Success
        }
        _ => ToolOutcome::Unknown,
    }
}

#[allow(clippy::too_many_arguments)]
fn map_codex_record(
    conv_id: &str,
    source_generation: &str,
    position: u64,
    order: u64,
    row_type: Option<&str>,
    payload: &Value,
    created_at: Option<DateTime<Utc>>,
    active_turn: &mut Option<TurnRef>,
    coverage: &mut Coverage,
) -> Option<CanonicalMessageRecord> {
    let (message_id, identity_provenance, native_item_ref) =
        codex_identity(conv_id, source_generation, position, payload);
    let parent_ref = field(payload, "parent_id")
        .or_else(|| field(payload, "parent_item_id"))
        .map(str::to_owned);
    let subagent_ref = field(payload, "subagent_id")
        .or_else(|| field(payload, "agent_id"))
        .map(str::to_owned);
    let is_sidechain = payload
        .get("is_sidechain")
        .and_then(Value::as_bool)
        .unwrap_or(subagent_ref.is_some());

    match row_type {
        Some("event_msg") => {
            let subtype = field(payload, "type").unwrap_or("unknown");
            match subtype {
                "task_started" => {
                    if let Some(tid) = field(payload, "turn_id").filter(|s| !s.is_empty()) {
                        *active_turn = Some(TurnRef {
                            turn_id: tid.to_string(),
                            provenance: TurnRefProvenance::Native,
                        });
                    }
                    let block_id = scoped_block_id(&message_id, 0);
                    Some(CanonicalMessageRecord {
                        message_id,
                        identity_provenance,
                        revision: 1,
                        source_order: order,
                        source_offset: Some(position),
                        created_at,
                        role: MessageRole::System,
                        actor: MessageActor::System,
                        parent_ref,
                        subagent_ref,
                        is_sidechain,
                        turn_ref: active_turn.clone(),
                        native_item_ref,
                        blocks: vec![CanonicalMessageBlock::RuntimeStatus {
                            block_id,
                            category: RuntimeStatusCategory::Lifecycle,
                            native_name: subtype.to_string(),
                            summary: None,
                        }],
                    })
                }
                "task_complete" | "turn_aborted" => {
                    let turn_ref = active_turn.clone();
                    *active_turn = None;
                    let block_id = scoped_block_id(&message_id, 0);
                    Some(CanonicalMessageRecord {
                        message_id,
                        identity_provenance,
                        revision: 1,
                        source_order: order,
                        source_offset: Some(position),
                        created_at,
                        role: MessageRole::System,
                        actor: MessageActor::System,
                        parent_ref,
                        subagent_ref,
                        is_sidechain,
                        turn_ref,
                        native_item_ref,
                        blocks: vec![CanonicalMessageBlock::RuntimeStatus {
                            block_id,
                            category: RuntimeStatusCategory::Lifecycle,
                            native_name: subtype.to_string(),
                            summary: None,
                        }],
                    })
                }
                "agent_reasoning" | "reasoning" => {
                    let Some(summary_text) = extract_visible_reasoning_summary(payload) else {
                        coverage.filtered_records = coverage.filtered_records.saturating_add(1);
                        coverage.add_filter(ProjectionFilter::HiddenReasoningFiltered);
                        return None;
                    };
                    let bounded = build_bounded_payload(
                        &summary_text,
                        PayloadFormat::Text,
                        MAX_REASONING_SUMMARY_BYTES,
                        false,
                    );
                    if bounded.metadata.redacted {
                        coverage.add_filter(ProjectionFilter::SecretsRedacted);
                    }
                    if bounded.metadata.truncated {
                        coverage.add_filter(ProjectionFilter::PayloadBounded);
                    }
                    let block_id = scoped_block_id(&message_id, 0);
                    Some(CanonicalMessageRecord {
                        message_id,
                        identity_provenance,
                        revision: 1,
                        source_order: order,
                        source_offset: Some(position),
                        created_at,
                        role: MessageRole::Assistant,
                        actor: if is_sidechain {
                            MessageActor::Subagent
                        } else {
                            MessageActor::Agent
                        },
                        parent_ref,
                        subagent_ref,
                        is_sidechain,
                        turn_ref: active_turn.clone(),
                        native_item_ref,
                        blocks: vec![CanonicalMessageBlock::ReasoningSummary {
                            block_id,
                            summary: bounded,
                            authorization_source: "codex_reasoning_summary".to_string(),
                        }],
                    })
                }
                other => {
                    let block_id = scoped_block_id(&message_id, 0);
                    Some(CanonicalMessageRecord {
                        message_id,
                        identity_provenance,
                        revision: 1,
                        source_order: order,
                        source_offset: Some(position),
                        created_at,
                        role: MessageRole::System,
                        actor: MessageActor::System,
                        parent_ref,
                        subagent_ref,
                        is_sidechain,
                        turn_ref: active_turn.clone(),
                        native_item_ref,
                        blocks: vec![CanonicalMessageBlock::RuntimeStatus {
                            block_id,
                            category: RuntimeStatusCategory::Runtime,
                            native_name: other.to_string(),
                            summary: None,
                        }],
                    })
                }
            }
        }
        Some("response_item") => {
            let native_kind = field(payload, "type").unwrap_or("unknown");
            match native_kind {
                "message" => {
                    let (role, actor) = match field(payload, "role").unwrap_or("unknown") {
                        "user" => (MessageRole::User, MessageActor::Human),
                        "assistant" => (
                            MessageRole::Assistant,
                            if is_sidechain {
                                MessageActor::Subagent
                            } else {
                                MessageActor::Agent
                            },
                        ),
                        "system" => (MessageRole::System, MessageActor::System),
                        "developer" => {
                            coverage.filtered_records = coverage.filtered_records.saturating_add(1);
                            coverage.add_filter(ProjectionFilter::DeveloperInstructionsFiltered);
                            return None;
                        }
                        _ => (MessageRole::Unknown, MessageActor::Unknown),
                    };
                    let mut blocks = Vec::new();
                    if let Some(content_items) = payload.get("content").and_then(Value::as_array) {
                        for (idx, content) in content_items.iter().enumerate() {
                            let block_id = scoped_block_id(&message_id, idx);
                            let ctype = field(content, "type").unwrap_or("unknown");
                            if let Some(text) = field(content, "text") {
                                let built = build_text_block(
                                    block_id,
                                    text,
                                    TextFormat::Markdown,
                                    MAX_TEXT_BLOCK_BYTES,
                                    false,
                                );
                                if built.has_redaction() {
                                    coverage.add_filter(ProjectionFilter::SecretsRedacted);
                                }
                                if built.has_truncation() {
                                    coverage.add_filter(ProjectionFilter::PayloadBounded);
                                }
                                blocks.push(built);
                            } else if matches!(
                                ctype,
                                "input_image" | "image_url" | "input_file" | "file" | "attachment"
                            ) {
                                let attachment_kind = if ctype.contains("image") {
                                    AttachmentKind::Image
                                } else {
                                    AttachmentKind::File
                                };
                                let raw_ref = field(content, "image_url")
                                    .or_else(|| {
                                        content.get("image_url").and_then(|v| field(v, "url"))
                                    })
                                    .or_else(|| field(content, "file_url"))
                                    .or_else(|| field(content, "url"))
                                    .or_else(|| field(content, "path"));
                                let safe_ref = raw_ref.and_then(sanitize_safe_ref);
                                blocks.push(CanonicalMessageBlock::Attachment {
                                    block_id,
                                    attachment_kind,
                                    native_kind: ctype.to_string(),
                                    name: field(content, "filename")
                                        .or_else(|| field(content, "name"))
                                        .map(str::to_owned),
                                    media_type: field(content, "media_type")
                                        .or_else(|| field(content, "mime_type"))
                                        .map(str::to_owned),
                                    safe_ref,
                                    byte_size: content.get("byte_size").and_then(Value::as_u64),
                                    summary: None,
                                });
                            } else {
                                coverage.unknown_records =
                                    coverage.unknown_records.saturating_add(1);
                                let safe_summary = Some(build_safe_summary(ctype).0);
                                blocks.push(CanonicalMessageBlock::Unknown {
                                    block_id,
                                    native_kind: ctype.to_string(),
                                    safe_summary,
                                    source_ref: Some(format!("offset:{position}")),
                                });
                            }
                        }
                    }
                    Some(CanonicalMessageRecord {
                        message_id,
                        identity_provenance,
                        revision: 1,
                        source_order: order,
                        source_offset: Some(position),
                        created_at,
                        role,
                        actor,
                        parent_ref,
                        subagent_ref,
                        is_sidechain,
                        turn_ref: active_turn.clone(),
                        native_item_ref,
                        blocks,
                    })
                }
                "function_call" | "custom_tool_call" => {
                    let name = field(payload, "name").unwrap_or("tool").to_string();
                    let call_ref = field(payload, "call_id")
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let input = codex_tool_input(payload).map(|(raw, fmt)| {
                        let bounded = build_bounded_payload(&raw, fmt, MAX_TOOL_INPUT_BYTES, false);
                        if bounded.metadata.redacted {
                            coverage.add_filter(ProjectionFilter::SecretsRedacted);
                        }
                        if bounded.metadata.truncated {
                            coverage.add_filter(ProjectionFilter::PayloadBounded);
                        }
                        bounded
                    });
                    let summary = input.as_ref().map(|p| {
                        let (s, redacted) = build_safe_summary(&p.content);
                        if redacted {
                            coverage.add_filter(ProjectionFilter::SecretsRedacted);
                        }
                        s
                    });
                    let block_id = scoped_block_id(&message_id, 0);
                    Some(CanonicalMessageRecord {
                        message_id,
                        identity_provenance,
                        revision: 1,
                        source_order: order,
                        source_offset: Some(position),
                        created_at,
                        role: MessageRole::Tool,
                        actor: if is_sidechain {
                            MessageActor::Subagent
                        } else {
                            MessageActor::Agent
                        },
                        parent_ref,
                        subagent_ref,
                        is_sidechain,
                        turn_ref: active_turn.clone(),
                        native_item_ref,
                        blocks: vec![CanonicalMessageBlock::ToolCall {
                            block_id,
                            name,
                            call_ref,
                            summary,
                            input,
                            correlation: ToolCorrelation::Unknown,
                            outcome: ToolOutcome::Unknown,
                        }],
                    })
                }
                "function_call_output" | "custom_tool_call_output" => {
                    let call_ref = field(payload, "call_id")
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let raw_output = field(payload, "output").map(str::to_owned).or_else(|| {
                        payload
                            .get("output")
                            .and_then(|v| serde_json::to_string_pretty(v).ok())
                    });
                    let output = raw_output.map(|raw| {
                        let bounded = build_bounded_payload(
                            &raw,
                            PayloadFormat::Text,
                            MAX_TOOL_OUTPUT_BYTES,
                            false,
                        );
                        if bounded.metadata.redacted {
                            coverage.add_filter(ProjectionFilter::SecretsRedacted);
                        }
                        if bounded.metadata.truncated {
                            coverage.add_filter(ProjectionFilter::PayloadBounded);
                        }
                        bounded
                    });
                    let outcome = codex_tool_outcome(payload);
                    let block_id = scoped_block_id(&message_id, 0);
                    Some(CanonicalMessageRecord {
                        message_id,
                        identity_provenance,
                        revision: 1,
                        source_order: order,
                        source_offset: Some(position),
                        created_at,
                        role: MessageRole::Tool,
                        actor: if is_sidechain {
                            MessageActor::Subagent
                        } else {
                            MessageActor::Agent
                        },
                        parent_ref,
                        subagent_ref,
                        is_sidechain,
                        turn_ref: active_turn.clone(),
                        native_item_ref,
                        blocks: vec![CanonicalMessageBlock::ToolResult {
                            block_id,
                            call_ref,
                            tool_name: None,
                            output,
                            outcome,
                            correlation: ToolCorrelation::Unknown,
                        }],
                    })
                }
                "reasoning" => {
                    // Never expose `encrypted_content` or private thinking.
                    let Some(summary_text) = extract_visible_reasoning_summary(payload) else {
                        coverage.filtered_records = coverage.filtered_records.saturating_add(1);
                        coverage.add_filter(ProjectionFilter::HiddenReasoningFiltered);
                        return None;
                    };
                    let bounded = build_bounded_payload(
                        &summary_text,
                        PayloadFormat::Text,
                        MAX_REASONING_SUMMARY_BYTES,
                        false,
                    );
                    if bounded.metadata.redacted {
                        coverage.add_filter(ProjectionFilter::SecretsRedacted);
                    }
                    if bounded.metadata.truncated {
                        coverage.add_filter(ProjectionFilter::PayloadBounded);
                    }
                    let block_id = scoped_block_id(&message_id, 0);
                    Some(CanonicalMessageRecord {
                        message_id,
                        identity_provenance,
                        revision: 1,
                        source_order: order,
                        source_offset: Some(position),
                        created_at,
                        role: MessageRole::Assistant,
                        actor: if is_sidechain {
                            MessageActor::Subagent
                        } else {
                            MessageActor::Agent
                        },
                        parent_ref,
                        subagent_ref,
                        is_sidechain,
                        turn_ref: active_turn.clone(),
                        native_item_ref,
                        blocks: vec![CanonicalMessageBlock::ReasoningSummary {
                            block_id,
                            summary: bounded,
                            authorization_source: "codex_reasoning_summary".to_string(),
                        }],
                    })
                }
                other => {
                    coverage.unknown_records = coverage.unknown_records.saturating_add(1);
                    let block_id = scoped_block_id(&message_id, 0);
                    let safe_summary = payload.as_object().map(|map| {
                        let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
                        keys.sort_unstable();
                        build_safe_summary(&format!("keys: {}", keys.join(", "))).0
                    });
                    Some(CanonicalMessageRecord {
                        message_id,
                        identity_provenance,
                        revision: 1,
                        source_order: order,
                        source_offset: Some(position),
                        created_at,
                        role: MessageRole::Unknown,
                        actor: MessageActor::Unknown,
                        parent_ref,
                        subagent_ref,
                        is_sidechain,
                        turn_ref: active_turn.clone(),
                        native_item_ref,
                        blocks: vec![CanonicalMessageBlock::Unknown {
                            block_id,
                            native_kind: other.to_string(),
                            safe_summary,
                            source_ref: Some(format!("offset:{position}")),
                        }],
                    })
                }
            }
        }
        Some(other) => {
            coverage.unknown_records = coverage.unknown_records.saturating_add(1);
            let block_id = scoped_block_id(&message_id, 0);
            Some(CanonicalMessageRecord {
                message_id,
                identity_provenance,
                revision: 1,
                source_order: order,
                source_offset: Some(position),
                created_at,
                role: MessageRole::Unknown,
                actor: MessageActor::Unknown,
                parent_ref,
                subagent_ref,
                is_sidechain,
                turn_ref: active_turn.clone(),
                native_item_ref,
                blocks: vec![CanonicalMessageBlock::Unknown {
                    block_id,
                    native_kind: other.to_string(),
                    safe_summary: None,
                    source_ref: Some(format!("offset:{position}")),
                }],
            })
        }
        None => {
            coverage.malformed_records = coverage.malformed_records.saturating_add(1);
            coverage.source_completeness = Completeness::Partial;
            None
        }
    }
}

/// Explicit empty `Pending` canonical baseline for a live Codex conversation
/// whose rollout file has not materialized yet.
pub fn empty_live_canonical_messages(
    conversation: &ConversationRef,
    cwd: Option<String>,
) -> Result<CanonicalMessageSnapshot, Refusal> {
    let id = &conversation.provider_conversation_id;
    if !Uuid::parse_str(id).is_ok_and(|parsed| parsed.hyphenated().to_string() == *id) {
        return Err(Refusal::InvalidArgument);
    }
    Ok(empty_live_canonical_snapshot(
        conversation,
        &conversation.scope.provider_id,
        cwd,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{fs, os::unix::fs::symlink};

    const FIRST: &str = "019b0d18-83a1-7000-8000-000000000001";
    const SECOND: &str = "019b0d18-83a1-7000-8000-000000000002";

    fn scope() -> HistoryScope {
        HistoryScope {
            agent_id: "test-agent".into(),
            provider_id: "codex".into(),
            storage_scope_id: "test-scope".into(),
        }
    }

    fn contents(id: &str) -> String {
        [
            json!({"type":"session_meta","payload":{"id":id,"cwd":"/workspace","timestamp":"2026-12-15T12:00:00Z"}}),
            json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"native-turn"}}),
            json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"question"}]}}),
            json!({"type":"response_item","payload":{"type":"function_call","id":"tool-item","name":"test","call_id":"call-1"}}),
            json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"answer"}]}}),
        ].iter().map(|row| format!("{row}\n")).collect()
    }

    #[test]
    fn inventories_native_active_and_archived_rollouts_and_reads_ordered_items() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let sessions = root.join("sessions/2026/12/15");
        let archived = root.join("archived_sessions");
        fs::create_dir_all(&sessions).unwrap();
        fs::create_dir_all(&archived).unwrap();
        fs::write(
            sessions.join(format!("rollout-2026-12-15T12-00-00-{FIRST}.jsonl")),
            contents(FIRST),
        )
        .unwrap();
        fs::write(
            archived.join(format!("rollout-2026-12-15T13-00-00-{SECOND}.jsonl")),
            contents(SECOND),
        )
        .unwrap();
        let inventory = conversations(&root, &scope()).unwrap();
        assert_eq!(inventory.completeness, Completeness::Complete);
        assert_eq!(inventory.items.len(), 2);
        let conversation = inventory.items[0].conversation_ref.clone();
        let initial = messages(&root, &conversation).unwrap();
        assert_eq!(
            initial
                .items
                .iter()
                .map(|item| &item.kind)
                .collect::<Vec<_>>(),
            [
                &MessageKind::User,
                &MessageKind::Tool,
                &MessageKind::Assistant
            ]
        );
        assert_eq!(
            initial.items[1].native_item_ref.as_deref(),
            Some("tool-item")
        );
        assert_eq!(
            initial.items[0].native_turn_ref.as_deref(),
            Some("native-turn")
        );
        assert_eq!(initial.completeness, Completeness::Complete);

        fs::write(
            sessions.join(format!("rollout-2026-12-15T12-00-00-{FIRST}.jsonl")),
            format!("{}{{", contents(FIRST)),
        )
        .unwrap();
        let partial = messages(&root, &conversation).unwrap();
        assert_ne!(partial.generation, initial.generation);
        assert_eq!(partial.items, initial.items);
        assert_eq!(partial.completeness, Completeness::Partial);
    }

    #[test]
    fn rejects_paths_and_symlinked_rollouts_and_does_not_guess_missing_ids() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let outside = root.join("outside.jsonl");
        fs::write(&outside, contents(FIRST)).unwrap();
        let store = root.join("scope");
        let sessions = store.join("sessions");
        fs::create_dir_all(&sessions).unwrap();
        symlink(
            &outside,
            sessions.join(format!("rollout-2026-12-15T12-00-00-{FIRST}.jsonl")),
        )
        .unwrap();
        let mut conversation = ConversationRef {
            scope: scope(),
            provider_conversation_id: FIRST.into(),
        };
        assert_eq!(
            messages(&store, &conversation).err(),
            Some(Refusal::Forbidden)
        );
        conversation.provider_conversation_id = SECOND.into();
        assert_eq!(
            messages(&store, &conversation).err(),
            Some(Refusal::NotFound)
        );
        conversation.provider_conversation_id = "../outside.jsonl".into();
        assert_eq!(
            messages(&store, &conversation).err(),
            Some(Refusal::InvalidArgument)
        );
        let inventory = conversations(&store, &scope()).unwrap();
        assert!(inventory.items.is_empty());
        assert_eq!(inventory.completeness, Completeness::Partial);
    }

    #[test]
    fn missing_target_returns_not_found_even_when_unrelated_entries_mark_scan_partial() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let outside = root.join("outside.jsonl");
        fs::write(&outside, contents(FIRST)).unwrap();

        let store = root.join("scope");
        let sessions = store.join("sessions");
        let deep = sessions.join("2026/12/15/nested");
        fs::create_dir_all(&deep).unwrap();
        // Unrelated entries that set `scan.partial = true`.
        symlink(&outside, sessions.join("rollout-unrelated-link.jsonl")).unwrap();
        fs::write(sessions.join("rollout-temp.jsonl.tmp"), "partial").unwrap();
        fs::write(
            deep.join(format!("rollout-2026-12-15T12-00-00-{FIRST}.jsonl")),
            contents(FIRST),
        )
        .unwrap();

        // List still truthfully reports partial completeness.
        let inventory = conversations(&store, &scope()).unwrap();
        assert_eq!(inventory.completeness, Completeness::Partial);

        // Point lookup for a nonexistent valid UUID must return NotFound, not BackendError.
        let missing = ConversationRef {
            scope: scope(),
            provider_conversation_id: SECOND.into(),
        };
        assert_eq!(messages(&store, &missing).err(), Some(Refusal::NotFound));
        assert_eq!(
            read_canonical_messages(&store, &missing).err(),
            Some(Refusal::NotFound)
        );
    }

    #[test]
    fn corrupt_target_rollout_still_returns_backend_error() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let sessions = root.join("sessions/2026/12/15");
        fs::create_dir_all(&sessions).unwrap();
        fs::write(
            sessions.join(format!("rollout-2026-12-15T12-00-00-{FIRST}.jsonl")),
            "{not-valid-json\n",
        )
        .unwrap();

        let target = ConversationRef {
            scope: scope(),
            provider_conversation_id: FIRST.into(),
        };
        assert_eq!(messages(&root, &target).err(), Some(Refusal::BackendError));
        assert_eq!(
            read_canonical_messages(&root, &target).err(),
            Some(Refusal::BackendError)
        );
    }

    #[test]
    fn discovers_and_reads_zstd_compressed_rollouts_in_active_and_archived_dirs() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let sessions = root.join("sessions/2026/12/15");
        let archived = root.join("archived_sessions");
        fs::create_dir_all(&sessions).unwrap();
        fs::create_dir_all(&archived).unwrap();

        let first_zst = zstd::stream::encode_all(contents(FIRST).as_bytes(), 3).unwrap();
        let second_zst = zstd::stream::encode_all(contents(SECOND).as_bytes(), 3).unwrap();
        fs::write(
            sessions.join(format!("rollout-2026-12-15T12-00-00-{FIRST}.jsonl.zst")),
            first_zst,
        )
        .unwrap();
        fs::write(
            archived.join(format!("rollout-2026-12-15T13-00-00-{SECOND}.jsonl.zst")),
            second_zst,
        )
        .unwrap();

        let inventory = conversations(&root, &scope()).unwrap();
        assert_eq!(inventory.completeness, Completeness::Complete);
        assert_eq!(inventory.items.len(), 2);

        for id in [FIRST, SECOND] {
            let conv = ConversationRef {
                scope: scope(),
                provider_conversation_id: id.into(),
            };
            let legacy = messages(&root, &conv).unwrap();
            assert_eq!(legacy.completeness, Completeness::Complete);
            assert_eq!(legacy.items.len(), 3);
            let canonical = read_canonical_messages(&root, &conv).unwrap();
            assert_eq!(
                canonical.coverage.source_completeness,
                Completeness::Complete
            );
            assert!(!canonical.items.is_empty());
        }
    }

    #[test]
    fn rejects_symlinked_zstd_rollout() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let outside = root.join("outside.jsonl.zst");
        let encoded = zstd::stream::encode_all(contents(FIRST).as_bytes(), 3).unwrap();
        fs::write(&outside, encoded).unwrap();

        let store = root.join("scope");
        let sessions = store.join("sessions");
        fs::create_dir_all(&sessions).unwrap();
        symlink(
            &outside,
            sessions.join(format!("rollout-2026-12-15T12-00-00-{FIRST}.jsonl.zst")),
        )
        .unwrap();

        let target = ConversationRef {
            scope: scope(),
            provider_conversation_id: FIRST.into(),
        };
        assert_eq!(messages(&store, &target).err(), Some(Refusal::Forbidden));
        let inventory = conversations(&store, &scope()).unwrap();
        assert!(inventory.items.is_empty());
        assert_eq!(inventory.completeness, Completeness::Partial);
    }
}
