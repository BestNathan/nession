//! Read-only access to Codex's native rollout storage.
use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufRead, BufReader, Read},
    os::{
        fd::{AsFd, OwnedFd},
        unix::fs::MetadataExt,
    },
    path::{Component, Path},
};

use chrono::{DateTime, Utc};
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

struct Rollout {
    summary: ConversationSummary,
    records: BufReader<File>,
    header_bytes: usize,
}

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str()
}

fn timestamp(value: &Value) -> Option<DateTime<Utc>> {
    field(value, "timestamp")?.parse().ok()
}

fn record(reader: &mut BufReader<File>, line: &mut Vec<u8>) -> Result<Option<Value>, Refusal> {
    line.clear();
    let read = reader
        .take(RECORD_LIMIT + 1)
        .read_until(b'\n', line)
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
    let mut records = BufReader::new(file);
    let mut line = Vec::new();
    let header = record(&mut records, &mut line)?.ok_or(Refusal::BackendError)?;
    let meta = header.get("payload").ok_or(Refusal::BackendError)?;
    if field(&header, "type") != Some("session_meta") || field(meta, "id") != Some(id) {
        return Err(Refusal::BackendError);
    }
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
    })
}

fn rollout_id(name: &std::ffi::CStr) -> Option<&str> {
    let stem = name
        .to_str()
        .ok()?
        .strip_prefix("rollout-")?
        .strip_suffix(".jsonl")?;
    let id = stem.get(stem.len().checked_sub(36)?..)?;
    (Uuid::parse_str(id).ok()?.hyphenated().to_string() == id).then_some(id)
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
            let Some(id) = rollout_id(name) else {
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
            match rollout(directory, name, self.scope, id) {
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
                Err(Refusal::Forbidden) if self.target.is_some() => return Err(Refusal::Forbidden),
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
    let mut rollout = scan.selected.ok_or(if scan.partial {
        Refusal::BackendError
    } else {
        Refusal::NotFound
    })?;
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
            )
            .ok()?;

            // Read bounded tail only (never scan full transcript).
            let mut activity = nession_coding_agent::RuntimeActivity::Unknown;
            let mut active_turn_ref = None;
            let file = rollout.records.get_mut();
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
    let completeness = Completeness::Complete;
    let generation = fingerprint(&(&summary, 0usize, completeness, &items))?;
    Ok(MessageSnapshot {
        generation,
        conversation: summary,
        items,
        completeness,
    })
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
}
