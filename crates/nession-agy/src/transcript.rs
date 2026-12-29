//! P1-B: Canonical Raw Transcript Reader and `AgyTranscript` resource model (#4873).
//!
//! ## Single canonical file-read owner
//!
//! This module is the **only** owner that opens and reads native AGY JSONL
//! transcript files. Semantic conversation projection (`crate::projection`)
//! consumes this reader and never opens transcript files independently.
//!
//! ## Continuity, generations, and stale-cursor detection
//!
//! - Every cursor is an opaque base64url token binding:
//!   `resource_id + generation + byte_offset + prefix_sha256`.
//! - `prefix_sha256` hashes the exact bytes `[0..byte_offset]` observed when the
//!   cursor was issued. Consequently, **truncation**, **same-size in-place
//!   rewrite**, **compaction**, and **file replacement** are all deterministically
//!   detected as `StaleCursor` (`reload_required = true`), even when `size_bytes`,
//!   `mtime`, and `inode` are unchanged.
//! - A normal append leaves `[0..byte_offset]` intact, so the cursor continues
//!   cleanly from `byte_offset`.
//! - An incomplete trailing JSONL line (no trailing `\n`) is never emitted as a
//!   complete record: `partial_tail = true` and the page stops at the last
//!   newline-terminated record.
//! - `completeness` is NEVER inferred as `Complete` solely from the filename
//!   `transcript_full.jsonl` or a well-formed EOF.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::security::{
    agy_app_data_root, agy_conversation_logs_dir_in_root, is_full_conversation_id, redact_secrets,
    resolve_contained_path, verify_contained_absolute_path,
};

/// Maximum records returned in one raw transcript page.
pub const RECORD_PAGE_CEILING: u32 = 200;

/// Default records returned when caller omits `limit`.
pub const DEFAULT_RECORD_PAGE_LIMIT: u32 = 50;

/// Maximum single raw record carried inline in a page (64 KiB).
pub const RECORD_INLINE_CEILING: usize = 64 * 1024;

/// Maximum total inline record bytes across one page (256 KiB).
pub const PAGE_INLINE_BUDGET: usize = 256 * 1024;

/// Maximum bytes returned by one chunked `agy.transcript-record` read (128 KiB).
pub const RECORD_CHUNK_CEILING: usize = 128 * 1024;

/// Default chunk size for `agy.transcript-record` (64 KiB).
pub const DEFAULT_RECORD_CHUNK_BYTES: usize = 64 * 1024;

/// Maximum single raw record parsed by the semantic history reader (512 KiB).
///
/// The raw page reader keeps [`RECORD_INLINE_CEILING`] (64 KiB) unchanged so
/// `agy.transcript-records` stays bounded; semantic projection uses this higher
/// bounded ceiling so large AGY trajectory lines preserve metadata, positional
/// tool pairing, and truncated payloads instead of degrading to
/// `oversized_record` (#5769 SC-07).
pub const RECORD_SEMANTIC_PARSE_CEILING: usize = 512 * 1024;

/// Head bytes inspected when peeking summary hints (`created_at`).
const SUMMARY_PEEK_HEAD_BYTES: usize = 8 * 1024;

/// Tail bytes inspected when peeking summary hints (`last_message_preview`).
const SUMMARY_PEEK_TAIL_BYTES: usize = 64 * 1024;

/// Native AGY transcript variant (#4873 P1-B).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgyTranscriptKind {
    /// Compact standard transcript (`transcript.jsonl`, may contain `truncated_fields`).
    Standard,
    /// Full transcript (`transcript_full.jsonl`).
    Full,
    /// Any other discovered `*.jsonl` transcript variant.
    Unknown,
}

/// Truthful completeness state of a transcript resource.
///
/// `Complete` requires authoritative proof; neither `transcript_full.jsonl` nor
/// well-formed EOF alone proves completeness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgyCompleteness {
    Complete,
    Partial,
    Unknown,
}

/// Metadata for one discovered AGY transcript resource.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
pub struct AgyTranscriptMeta {
    /// Opaque resource identifier (never a raw filesystem path).
    pub resource_id: String,
    pub conversation_id: String,
    pub kind: AgyTranscriptKind,
    /// Generation identifier derived from the observed file prefix and metadata.
    pub generation: String,
    pub size_bytes: u64,
    pub completeness: AgyCompleteness,
    /// Provenance label (e.g. `"hook_transcript_path"` or `"session_logs_discovery"`).
    pub provenance: String,
    pub observed_at_ms: u64,
}

/// Internal resolved transcript handle keeping the validated canonical path
/// strictly on the Agent side.
#[derive(Debug, Clone)]
pub struct ResolvedTranscript {
    pub meta: AgyTranscriptMeta,
    pub canonical_path: PathBuf,
}

/// One physical JSONL record in a raw transcript page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
pub struct AgyRawTranscriptRecord {
    /// Opaque record reference bound to `(resource_id, generation, offset, line_sha256)`.
    pub record_ref: String,
    pub offset: u64,
    pub size_bytes: u64,
    /// True when `raw` was omitted because the record exceeded inline ceilings;
    /// fetch full bytes via `agy.transcript-record`.
    pub oversized: bool,
    /// Redacted original JSONL line text when inline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<String>,
    /// Explicit diagnostic when the line is not valid JSON (never silently dropped).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parse_diagnostic: Option<String>,
}

/// Outcome of reading a page of raw transcript records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranscriptPageRead {
    Ready {
        transcript: AgyTranscriptMeta,
        records: Vec<AgyRawTranscriptRecord>,
        next_cursor: Option<String>,
        has_more: bool,
        partial_tail: bool,
    },
    StaleCursor {
        transcript: AgyTranscriptMeta,
        reason: String,
    },
    Error(String),
}

/// Outcome of reading a bounded chunk of a single raw transcript record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranscriptRecordChunkRead {
    Ready {
        record_ref: String,
        generation: String,
        total_bytes: u64,
        byte_offset: u64,
        chunk: String,
        has_more: bool,
        next_byte_offset: Option<u64>,
        parse_diagnostic: Option<String>,
    },
    StaleRecordRef {
        reason: String,
    },
    Error(String),
}

#[derive(Debug, Serialize, Deserialize)]
struct CursorToken {
    resource_id: String,
    generation: String,
    offset: u64,
    prefix_sha256: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct RecordRefToken {
    resource_id: String,
    generation: String,
    offset: u64,
    size_bytes: u64,
    line_sha256: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct ResourceIdPayload {
    conversation_id: String,
    file_name: String,
}

/// Encode an opaque resource ID from `(conversation_id, file_name)`.
pub fn encode_resource_id(conversation_id: &str, file_name: &str) -> String {
    let payload = ResourceIdPayload {
        conversation_id: conversation_id.to_string(),
        file_name: file_name.to_string(),
    };
    let json = serde_json::to_vec(&payload).unwrap_or_default();
    URL_SAFE_NO_PAD.encode(json)
}

/// Decode an opaque resource ID back to `(conversation_id, file_name)`.
pub fn decode_resource_id(resource_id: &str) -> Result<(String, String), String> {
    let bytes = URL_SAFE_NO_PAD
        .decode(resource_id)
        .map_err(|_| "invalid_resource_id".to_string())?;
    let payload: ResourceIdPayload =
        serde_json::from_slice(&bytes).map_err(|_| "invalid_resource_id".to_string())?;
    if !is_full_conversation_id(&payload.conversation_id)
        || payload.file_name.is_empty()
        || payload.file_name.contains('/')
        || payload.file_name.contains('\\')
        || payload.file_name.contains("..")
    {
        return Err("invalid_resource_id".to_string());
    }
    Ok((payload.conversation_id, payload.file_name))
}

fn classify_transcript_kind(file_name: &str) -> AgyTranscriptKind {
    match file_name {
        "transcript.jsonl" => AgyTranscriptKind::Standard,
        "transcript_full.jsonl" => AgyTranscriptKind::Full,
        _ => AgyTranscriptKind::Unknown,
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Compute a stable generation token for a transcript file from its first
/// complete newline-terminated line (up to 4 KiB).
///
/// Appending new lines leaves the first complete line untouched so `generation`
/// remains stable across appends of any file size, while rewriting, compacting,
/// or replacing the file's beginning produces a new generation.
fn compute_generation_from_bytes(bytes: &[u8]) -> String {
    let cap = match bytes.iter().position(|&b| b == b'\n') {
        Some(nl) => (nl + 1).min(4096),
        None => bytes.len().min(4096),
    };
    let anchor = bytes.get(..cap).unwrap_or_default();
    hex_prefix(&Sha256::digest(anchor), 16)
}

fn compute_generation(file: &mut File, size_bytes: u64) -> Result<String, String> {
    file.seek(SeekFrom::Start(0))
        .map_err(|_| "transcript_seek_failed".to_string())?;
    let cap = usize::try_from(size_bytes.min(4096)).unwrap_or(4096);
    let mut buf = vec![0u8; cap];
    let n = file
        .read(&mut buf)
        .map_err(|_| "transcript_read_failed".to_string())?;
    Ok(compute_generation_from_bytes(
        buf.get(..n).unwrap_or_default(),
    ))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex_prefix(&hasher.finalize(), 32)
}

fn hex_prefix(digest: &[u8], hex_chars: usize) -> String {
    let mut out = String::with_capacity(hex_chars);
    for b in digest.iter().take(hex_chars / 2) {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Inspect one validated transcript file and build its [`ResolvedTranscript`].
fn inspect_transcript_file(
    conversation_id: &str,
    file_name: &str,
    canonical_path: PathBuf,
    provenance: &str,
) -> Result<ResolvedTranscript, String> {
    let mut file = File::open(&canonical_path).map_err(|_| "transcript_open_failed".to_string())?;
    let meta = file
        .metadata()
        .map_err(|_| "transcript_metadata_failed".to_string())?;
    if !meta.is_file() {
        return Err("transcript_not_a_file".to_string());
    }
    let size_bytes = meta.len();
    let generation = compute_generation(&mut file, size_bytes)?;
    let kind = classify_transcript_kind(file_name);

    // Completeness is NEVER assumed Complete from filename alone.
    // Standard compact transcripts may carry `truncated_fields` (detected at read
    // time); without authoritative proof of completeness, default to Unknown.
    let completeness = AgyCompleteness::Unknown;

    Ok(ResolvedTranscript {
        meta: AgyTranscriptMeta {
            resource_id: encode_resource_id(conversation_id, file_name),
            conversation_id: conversation_id.to_string(),
            kind,
            generation,
            size_bytes,
            completeness,
            provenance: provenance.to_string(),
            observed_at_ms: now_ms(),
        },
        canonical_path,
    })
}

/// Discover all transcript resources (`Standard`, `Full`, `Unknown`) for one
/// `conversation_id` within an authorized native AGY `app_data_root` (and
/// optional Hook-verified `transcript_path`).
pub fn discover_transcripts_in_root(
    app_data_root: &Path,
    conversation_id: &str,
    hook_transcript_path: Option<&Path>,
) -> Result<Vec<ResolvedTranscript>, String> {
    if !is_full_conversation_id(conversation_id) {
        return Err("invalid_conversation_id".to_string());
    }

    let mut found = Vec::new();
    let mut seen_paths: Vec<PathBuf> = Vec::new();

    // 1. Prefer validated Hook transcriptPath when provided and contained within
    //    the authorized AGY root.
    if let Some(hook_path) = hook_transcript_path {
        if let Ok(canonical) = verify_contained_absolute_path(app_data_root, hook_path) {
            if let Some(file_name) = canonical.file_name().and_then(|n| n.to_str()) {
                if let Ok(resolved) = inspect_transcript_file(
                    conversation_id,
                    file_name,
                    canonical.clone(),
                    "hook_transcript_path",
                ) {
                    seen_paths.push(canonical);
                    found.push(resolved);
                }
            }
        }
    }

    // 2. Discover Standard (`transcript.jsonl`), Full (`transcript_full.jsonl`),
    //    and any other `*.jsonl` files under the conversation logs root.
    let logs_dir = agy_conversation_logs_dir_in_root(app_data_root, conversation_id)?;
    if logs_dir.is_dir() {
        if let Ok(entries) = std::fs::read_dir(&logs_dir) {
            let mut names: Vec<String> = entries
                .flatten()
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|name| name.ends_with(".jsonl"))
                .collect();
            names.sort();

            for file_name in names {
                let Ok(canonical) = resolve_contained_path(&logs_dir, Path::new(&file_name)) else {
                    continue;
                };
                if seen_paths.contains(&canonical) {
                    continue;
                }
                if let Ok(resolved) = inspect_transcript_file(
                    conversation_id,
                    &file_name,
                    canonical.clone(),
                    "session_logs_discovery",
                ) {
                    seen_paths.push(canonical);
                    found.push(resolved);
                }
            }
        }
    }

    Ok(found)
}

/// Discover all transcript resources (`Standard`, `Full`, `Unknown`) for one
/// `conversation_id` within the Session's authorized `HOME` (and optional
/// Hook-verified `transcript_path`).
pub fn discover_transcripts(
    session_home: &Path,
    conversation_id: &str,
    hook_transcript_path: Option<&Path>,
) -> Result<Vec<ResolvedTranscript>, String> {
    discover_transcripts_in_root(
        &agy_app_data_root(session_home),
        conversation_id,
        hook_transcript_path,
    )
}

/// Resolve one opaque `resource_id` strictly within an authorized native AGY
/// `app_data_root` and expected `conversation_id`.
pub fn resolve_transcript_by_id_in_root(
    app_data_root: &Path,
    expected_conversation_id: &str,
    resource_id: &str,
    hook_transcript_path: Option<&Path>,
) -> Result<ResolvedTranscript, String> {
    let (decoded_conv, file_name) = decode_resource_id(resource_id)?;
    if decoded_conv != expected_conversation_id {
        return Err("foreign_conversation_resource_denied".to_string());
    }

    // Check Hook path first if its basename matches.
    if let Some(hook_path) = hook_transcript_path {
        if let Ok(canonical) = verify_contained_absolute_path(app_data_root, hook_path) {
            if canonical.file_name().and_then(|n| n.to_str()) == Some(file_name.as_str()) {
                return inspect_transcript_file(
                    expected_conversation_id,
                    &file_name,
                    canonical,
                    "hook_transcript_path",
                );
            }
        }
    }

    let logs_dir = agy_conversation_logs_dir_in_root(app_data_root, expected_conversation_id)?;
    let canonical = resolve_contained_path(&logs_dir, Path::new(&file_name))?;
    inspect_transcript_file(
        expected_conversation_id,
        &file_name,
        canonical,
        "session_logs_discovery",
    )
}

/// Resolve one opaque `resource_id` strictly within the Session's authorized
/// `HOME` and expected `conversation_id`.
pub fn resolve_transcript_by_id(
    session_home: &Path,
    expected_conversation_id: &str,
    resource_id: &str,
    hook_transcript_path: Option<&Path>,
) -> Result<ResolvedTranscript, String> {
    resolve_transcript_by_id_in_root(
        &agy_app_data_root(session_home),
        expected_conversation_id,
        resource_id,
        hook_transcript_path,
    )
}

/// Read one bounded page of physical JSONL records from `resolved`.
///
/// Validates opaque `cursor` continuity (resource_id, generation, offset, and
/// prefix SHA-256) before serving continuation records.
pub fn read_transcript_page(
    resolved: &ResolvedTranscript,
    cursor: Option<&str>,
    limit: Option<u32>,
) -> TranscriptPageRead {
    let mut file = match File::open(&resolved.canonical_path) {
        Ok(f) => f,
        Err(_) => return TranscriptPageRead::Error("transcript_open_failed".to_string()),
    };

    // Snapshot file bytes coherently so size, generation, prefix hash, and lines
    // all refer to one consistent observed snapshot.
    let mut snapshot = Vec::new();
    if file.read_to_end(&mut snapshot).is_err() {
        return TranscriptPageRead::Error("transcript_read_failed".to_string());
    }

    let size_bytes = snapshot.len() as u64;
    let generation = compute_generation_from_bytes(&snapshot);

    let mut current_meta = resolved.meta.clone();
    current_meta.size_bytes = size_bytes;
    current_meta.generation = generation.clone();
    current_meta.observed_at_ms = now_ms();

    let start_offset: usize = match cursor {
        None => 0,
        Some(raw_cursor) => {
            let Ok(bytes) = URL_SAFE_NO_PAD.decode(raw_cursor) else {
                return TranscriptPageRead::StaleCursor {
                    transcript: current_meta,
                    reason: "malformed_cursor".to_string(),
                };
            };
            let Ok(tok) = serde_json::from_slice::<CursorToken>(&bytes) else {
                return TranscriptPageRead::StaleCursor {
                    transcript: current_meta,
                    reason: "malformed_cursor".to_string(),
                };
            };
            if tok.resource_id != current_meta.resource_id {
                return TranscriptPageRead::StaleCursor {
                    transcript: current_meta,
                    reason: "cursor_resource_mismatch".to_string(),
                };
            }
            if tok.generation != generation {
                return TranscriptPageRead::StaleCursor {
                    transcript: current_meta,
                    reason: "generation_changed_reload_required".to_string(),
                };
            }
            if tok.offset > size_bytes {
                return TranscriptPageRead::StaleCursor {
                    transcript: current_meta,
                    reason: "file_truncated_reload_required".to_string(),
                };
            }
            let Ok(tok_offset) = usize::try_from(tok.offset) else {
                return TranscriptPageRead::StaleCursor {
                    transcript: current_meta,
                    reason: "file_truncated_reload_required".to_string(),
                };
            };
            let Some(prefix_slice) = snapshot.get(..tok_offset) else {
                return TranscriptPageRead::StaleCursor {
                    transcript: current_meta,
                    reason: "file_truncated_reload_required".to_string(),
                };
            };
            let actual_prefix_sha = sha256_hex(prefix_slice);
            if actual_prefix_sha != tok.prefix_sha256 {
                return TranscriptPageRead::StaleCursor {
                    transcript: current_meta,
                    reason: "prefix_rewritten_reload_required".to_string(),
                };
            }
            tok_offset
        }
    };

    let page_limit = limit
        .unwrap_or(DEFAULT_RECORD_PAGE_LIMIT)
        .clamp(1, RECORD_PAGE_CEILING) as usize;

    let mut records = Vec::new();
    let mut inline_bytes_used = 0usize;
    let mut pos = start_offset;
    let mut partial_tail = false;
    let mut saw_truncation_or_compaction = false;

    while pos < snapshot.len() && records.len() < page_limit {
        let Some(remaining) = snapshot.get(pos..) else {
            break;
        };
        let Some(nl_rel) = remaining.iter().position(|&b| b == b'\n') else {
            // Incomplete JSONL line at EOF: withhold and flag partial_tail.
            partial_tail = true;
            break;
        };

        let line_bytes = remaining.get(..nl_rel).unwrap_or_default();
        let line_trimmed = line_bytes.strip_suffix(b"\r").unwrap_or(line_bytes);
        let line_offset = pos as u64;
        let line_size = line_trimmed.len() as u64;
        let line_sha256 = sha256_hex(line_trimmed);

        let record_ref = encode_record_ref(&RecordRefToken {
            resource_id: current_meta.resource_id.clone(),
            generation: generation.clone(),
            offset: line_offset,
            size_bytes: line_size,
            line_sha256,
        });

        // Parse check for diagnostics and completeness hints (truncation/compaction).
        let parse_diagnostic = match std::str::from_utf8(line_trimmed) {
            Err(_) => Some("invalid_utf8_record".to_string()),
            Ok(text) => match serde_json::from_str::<serde_json::Value>(text) {
                Ok(val) => {
                    if let Some(obj) = val.as_object() {
                        if obj
                            .get("truncated_fields")
                            .and_then(|v| v.as_array())
                            .is_some_and(|a| !a.is_empty())
                        {
                            saw_truncation_or_compaction = true;
                        }
                        if obj
                            .get("type")
                            .and_then(|v| v.as_str())
                            .is_some_and(|t| t.eq_ignore_ascii_case("COMPACTION"))
                        {
                            saw_truncation_or_compaction = true;
                        }
                    }
                    None
                }
                Err(e) => Some(format!("malformed_json: {e}")),
            },
        };

        let can_inline = (line_trimmed.len() <= RECORD_INLINE_CEILING)
            && (inline_bytes_used + line_trimmed.len() <= PAGE_INLINE_BUDGET);

        let (raw, oversized) = if can_inline {
            inline_bytes_used += line_trimmed.len();
            let text = String::from_utf8_lossy(line_trimmed);
            (Some(redact_secrets(&text)), false)
        } else {
            (None, true)
        };

        records.push(AgyRawTranscriptRecord {
            record_ref,
            offset: line_offset,
            size_bytes: line_size,
            oversized,
            raw,
            parse_diagnostic,
        });

        pos += nl_rel + 1;
    }

    // Check if there are additional complete lines beyond this page.
    let has_more = if let Some(rest) = snapshot.get(pos..).filter(|r| !r.is_empty()) {
        if rest.contains(&b'\n') {
            true
        } else {
            partial_tail = true;
            false
        }
    } else {
        false
    };

    if partial_tail || saw_truncation_or_compaction {
        current_meta.completeness = AgyCompleteness::Partial;
    }

    let next_cursor = if pos > start_offset || has_more {
        let prefix_sha256 = sha256_hex(snapshot.get(..pos).unwrap_or_default());
        Some(encode_cursor(&CursorToken {
            resource_id: current_meta.resource_id.clone(),
            generation,
            offset: pos as u64,
            prefix_sha256,
        }))
    } else {
        None
    };

    TranscriptPageRead::Ready {
        transcript: current_meta,
        records,
        next_cursor,
        has_more,
        partial_tail,
    }
}

/// Outcome of reading a single raw transcript record up to a hard byte ceiling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranscriptRecordBoundedRead {
    Ready { raw: String, total_bytes: u64 },
    ExceedsLimit { total_bytes: u64 },
    StaleRecordRef { reason: String },
    Error(String),
}

/// Bounded head/tail hints peeked from a transcript file without scanning its
/// full body (keeps `transcript.rs` the single file-read owner).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TranscriptSummaryHints {
    /// Raw redacted first complete JSONL line (when available within head cap).
    pub first_line: Option<String>,
    /// Complete redacted trailing JSONL lines (within tail cap, oldest-first).
    pub tail_lines: Vec<String>,
}

/// Read a bounded byte chunk of one specific raw record identified by an opaque
/// `record_ref` (used for oversized records withheld from inline pages).
pub fn read_transcript_record_chunk(
    resolved: &ResolvedTranscript,
    record_ref: &str,
    byte_offset: Option<u64>,
    max_bytes: Option<u32>,
) -> TranscriptRecordChunkRead {
    let Ok(bytes) = URL_SAFE_NO_PAD.decode(record_ref) else {
        return TranscriptRecordChunkRead::StaleRecordRef {
            reason: "malformed_record_ref".to_string(),
        };
    };
    let Ok(tok) = serde_json::from_slice::<RecordRefToken>(&bytes) else {
        return TranscriptRecordChunkRead::StaleRecordRef {
            reason: "malformed_record_ref".to_string(),
        };
    };

    if tok.resource_id != resolved.meta.resource_id {
        return TranscriptRecordChunkRead::StaleRecordRef {
            reason: "record_ref_resource_mismatch".to_string(),
        };
    }

    let mut file = match File::open(&resolved.canonical_path) {
        Ok(f) => f,
        Err(_) => return TranscriptRecordChunkRead::Error("transcript_open_failed".to_string()),
    };

    let size_bytes = match file.metadata() {
        Ok(m) => m.len(),
        Err(_) => {
            return TranscriptRecordChunkRead::Error("transcript_metadata_failed".to_string());
        }
    };

    let Ok(current_gen) = compute_generation(&mut file, size_bytes) else {
        return TranscriptRecordChunkRead::Error("transcript_read_failed".to_string());
    };
    if current_gen != tok.generation {
        return TranscriptRecordChunkRead::StaleRecordRef {
            reason: "generation_changed_reload_required".to_string(),
        };
    }

    let end_offset = tok.offset.saturating_add(tok.size_bytes);
    if end_offset > size_bytes {
        return TranscriptRecordChunkRead::StaleRecordRef {
            reason: "record_truncated_reload_required".to_string(),
        };
    }

    if file.seek(SeekFrom::Start(tok.offset)).is_err() {
        return TranscriptRecordChunkRead::Error("transcript_seek_failed".to_string());
    }
    let Ok(line_size_usize) = usize::try_from(tok.size_bytes) else {
        return TranscriptRecordChunkRead::Error("record_too_large".to_string());
    };
    let mut line_buf = vec![0u8; line_size_usize];
    if file.read_exact(&mut line_buf).is_err() {
        return TranscriptRecordChunkRead::StaleRecordRef {
            reason: "record_unreadable_reload_required".to_string(),
        };
    }

    if sha256_hex(&line_buf) != tok.line_sha256 {
        return TranscriptRecordChunkRead::StaleRecordRef {
            reason: "record_rewritten_reload_required".to_string(),
        };
    }

    let parse_diagnostic = match std::str::from_utf8(&line_buf) {
        Err(_) => Some("invalid_utf8_record".to_string()),
        Ok(text) => serde_json::from_str::<serde_json::Value>(text)
            .err()
            .map(|e| format!("malformed_json: {e}")),
    };

    let start = usize::try_from(byte_offset.unwrap_or(0))
        .unwrap_or(usize::MAX)
        .min(line_buf.len());
    let default_chunk = u32::try_from(DEFAULT_RECORD_CHUNK_BYTES).unwrap_or(u32::MAX);
    let chunk_limit = (max_bytes.unwrap_or(default_chunk) as usize).clamp(1, RECORD_CHUNK_CEILING);
    let end = (start + chunk_limit).min(line_buf.len());
    let chunk_raw = String::from_utf8_lossy(line_buf.get(start..end).unwrap_or_default());
    let has_more = end < line_buf.len();

    TranscriptRecordChunkRead::Ready {
        record_ref: record_ref.to_string(),
        generation: current_gen,
        total_bytes: tok.size_bytes,
        byte_offset: start as u64,
        chunk: redact_secrets(&chunk_raw),
        has_more,
        next_byte_offset: has_more.then_some(end as u64),
        parse_diagnostic,
    }
}

/// Read one full raw JSONL record identified by `record_ref` if and only if its
/// length does not exceed `max_bytes` (used for bounded semantic parsing of
/// records between [`RECORD_INLINE_CEILING`] and
/// [`RECORD_SEMANTIC_PARSE_CEILING`]).
pub fn read_transcript_record_bounded(
    resolved: &ResolvedTranscript,
    record_ref: &str,
    max_bytes: usize,
) -> TranscriptRecordBoundedRead {
    let Ok(bytes) = URL_SAFE_NO_PAD.decode(record_ref) else {
        return TranscriptRecordBoundedRead::StaleRecordRef {
            reason: "malformed_record_ref".to_string(),
        };
    };
    let Ok(tok) = serde_json::from_slice::<RecordRefToken>(&bytes) else {
        return TranscriptRecordBoundedRead::StaleRecordRef {
            reason: "malformed_record_ref".to_string(),
        };
    };

    if tok.resource_id != resolved.meta.resource_id {
        return TranscriptRecordBoundedRead::StaleRecordRef {
            reason: "record_ref_resource_mismatch".to_string(),
        };
    }

    let max_u64 = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    if tok.size_bytes > max_u64 {
        return TranscriptRecordBoundedRead::ExceedsLimit {
            total_bytes: tok.size_bytes,
        };
    }

    let mut file = match File::open(&resolved.canonical_path) {
        Ok(f) => f,
        Err(_) => {
            return TranscriptRecordBoundedRead::Error("transcript_open_failed".to_string());
        }
    };

    let size_bytes = match file.metadata() {
        Ok(m) => m.len(),
        Err(_) => {
            return TranscriptRecordBoundedRead::Error("transcript_metadata_failed".to_string());
        }
    };

    let Ok(current_gen) = compute_generation(&mut file, size_bytes) else {
        return TranscriptRecordBoundedRead::Error("transcript_read_failed".to_string());
    };
    if current_gen != tok.generation {
        return TranscriptRecordBoundedRead::StaleRecordRef {
            reason: "generation_changed_reload_required".to_string(),
        };
    }

    let end_offset = tok.offset.saturating_add(tok.size_bytes);
    if end_offset > size_bytes {
        return TranscriptRecordBoundedRead::StaleRecordRef {
            reason: "record_truncated_reload_required".to_string(),
        };
    }

    if file.seek(SeekFrom::Start(tok.offset)).is_err() {
        return TranscriptRecordBoundedRead::Error("transcript_seek_failed".to_string());
    }
    let Ok(line_size_usize) = usize::try_from(tok.size_bytes) else {
        return TranscriptRecordBoundedRead::ExceedsLimit {
            total_bytes: tok.size_bytes,
        };
    };
    let mut line_buf = vec![0u8; line_size_usize];
    if file.read_exact(&mut line_buf).is_err() {
        return TranscriptRecordBoundedRead::StaleRecordRef {
            reason: "record_unreadable_reload_required".to_string(),
        };
    }

    if sha256_hex(&line_buf) != tok.line_sha256 {
        return TranscriptRecordBoundedRead::StaleRecordRef {
            reason: "record_rewritten_reload_required".to_string(),
        };
    }

    let raw_text = String::from_utf8_lossy(&line_buf);
    TranscriptRecordBoundedRead::Ready {
        raw: redact_secrets(&raw_text),
        total_bytes: tok.size_bytes,
    }
}

/// Peek bounded redacted head/tail JSONL lines for conversation list summary
/// enrichment (`created_at` and non-tool `last_message_preview`).
pub fn peek_transcript_summary_hints(resolved: &ResolvedTranscript) -> TranscriptSummaryHints {
    let mut hints = TranscriptSummaryHints::default();
    let Ok(mut file) = File::open(&resolved.canonical_path) else {
        return hints;
    };
    let Ok(meta) = file.metadata() else {
        return hints;
    };
    if !meta.is_file() {
        return hints;
    }
    let file_len = meta.len();
    if file_len == 0 {
        return hints;
    }

    // 1. Read head for first complete newline-terminated line.
    let head_cap = usize::try_from(file_len.min(SUMMARY_PEEK_HEAD_BYTES as u64))
        .unwrap_or(SUMMARY_PEEK_HEAD_BYTES);
    let mut head_buf = vec![0u8; head_cap];
    if let Ok(n) = file.read(&mut head_buf) {
        let slice = head_buf.get(..n).unwrap_or_default();
        if let Some(nl) = slice.iter().position(|&b| b == b'\n') {
            let line = slice.get(..nl).unwrap_or_default();
            let trimmed = line.strip_suffix(b"\r").unwrap_or(line);
            if !trimmed.is_empty() {
                hints.first_line = Some(redact_secrets(&String::from_utf8_lossy(trimmed)));
            }
        }
    }

    // 2. Read tail for complete trailing newline-terminated lines.
    let tail_len_u64 = file_len.min(SUMMARY_PEEK_TAIL_BYTES as u64);
    let tail_start = file_len.saturating_sub(tail_len_u64);
    if file.seek(SeekFrom::Start(tail_start)).is_ok() {
        let tail_cap = usize::try_from(tail_len_u64).unwrap_or(SUMMARY_PEEK_TAIL_BYTES);
        let mut tail_buf = vec![0u8; tail_cap];
        if let Ok(n) = file.read(&mut tail_buf) {
            let slice = tail_buf.get(..n).unwrap_or_default();
            // Skip partial leading line if we sought into the middle of the file.
            let body = if tail_start > 0 {
                match slice.iter().position(|&b| b == b'\n') {
                    Some(nl) => slice.get(nl + 1..).unwrap_or_default(),
                    None => &[],
                }
            } else {
                slice
            };
            // Drop any incomplete trailing line lacking a newline terminator.
            let complete = match body.iter().rposition(|&b| b == b'\n') {
                Some(last_nl) => body.get(..=last_nl).unwrap_or_default(),
                None => &[],
            };
            for raw_line in complete.split(|&b| b == b'\n') {
                let trimmed = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
                if trimmed.is_empty() {
                    continue;
                }
                hints
                    .tail_lines
                    .push(redact_secrets(&String::from_utf8_lossy(trimmed)));
            }
        }
    }

    hints
}

fn encode_cursor(token: &CursorToken) -> String {
    let bytes = serde_json::to_vec(token).unwrap_or_default();
    URL_SAFE_NO_PAD.encode(bytes)
}

fn encode_record_ref(token: &RecordRefToken) -> String {
    let bytes = serde_json::to_vec(token).unwrap_or_default();
    URL_SAFE_NO_PAD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::agy_conversation_logs_dir;
    use std::fs;
    use std::io::Write;

    const CONV_ID: &str = "11111111-2222-3333-4444-555555555555";

    fn setup_transcript(content: &str) -> (tempfile::TempDir, ResolvedTranscript) {
        let dir = tempfile::tempdir().unwrap();
        let logs = agy_conversation_logs_dir(dir.path(), CONV_ID).unwrap();
        fs::create_dir_all(&logs).unwrap();
        let file_path = logs.join("transcript.jsonl");
        fs::write(&file_path, content).unwrap();
        let list = discover_transcripts(dir.path(), CONV_ID, None).unwrap();
        assert_eq!(list.len(), 1);
        (dir, list.into_iter().next().unwrap())
    }

    #[test]
    fn append_and_partial_tail_behave_truthfully() {
        let (_dir, resolved) = setup_transcript(
            "{\"step_index\":0,\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"status\":\"DONE\",\"content\":\"hi\"}\n{\"step_index\":1,\"partial",
        );

        let page1 = read_transcript_page(&resolved, None, Some(10));
        let cursor = match page1 {
            TranscriptPageRead::Ready {
                transcript,
                records,
                next_cursor,
                has_more,
                partial_tail,
            } => {
                assert_eq!(records.len(), 1);
                assert!(!has_more);
                assert!(partial_tail);
                assert_eq!(transcript.completeness, AgyCompleteness::Partial);
                next_cursor.unwrap()
            }
            other => panic!("expected Ready, got {other:?}"),
        };

        // Finish writing line 2 and append a newline.
        let mut f = fs::OpenOptions::new()
            .append(true)
            .open(&resolved.canonical_path)
            .unwrap();
        writeln!(
            f,
            "\":true,\"source\":\"MODEL\",\"type\":\"GENERIC\",\"status\":\"DONE\"}}"
        )
        .unwrap();

        let page2 = read_transcript_page(&resolved, Some(&cursor), Some(10));
        match page2 {
            TranscriptPageRead::Ready {
                records,
                partial_tail,
                ..
            } => {
                assert_eq!(records.len(), 1);
                assert!(!partial_tail);
            }
            other => panic!("expected Ready after append, got {other:?}"),
        }
    }

    #[test]
    fn detects_same_size_in_place_rewrite_and_truncation_as_stale_cursor() {
        let line1 = "{\"step_index\":0,\"content\":\"AAAA\"}\n";
        let line2 = "{\"step_index\":1,\"content\":\"BBBB\"}\n";
        let (_dir, resolved) = setup_transcript(&format!("{line1}{line2}"));

        let cursor = match read_transcript_page(&resolved, None, Some(1)) {
            TranscriptPageRead::Ready { next_cursor, .. } => next_cursor.unwrap(),
            other => panic!("expected Ready, got {other:?}"),
        };

        // Same-size in-place rewrite of line 1: size_bytes unchanged!
        let rewritten = "{\"step_index\":0,\"content\":\"ZZZZ\"}\n";
        assert_eq!(rewritten.len(), line1.len());
        fs::write(&resolved.canonical_path, format!("{rewritten}{line2}")).unwrap();

        let stale = read_transcript_page(&resolved, Some(&cursor), Some(10));
        assert!(matches!(stale, TranscriptPageRead::StaleCursor { .. }));

        // Truncation also produces StaleCursor.
        fs::write(&resolved.canonical_path, "{\"a\":1}\n").unwrap();
        let truncated = read_transcript_page(&resolved, Some(&cursor), Some(10));
        assert!(matches!(truncated, TranscriptPageRead::StaleCursor { .. }));
    }

    #[test]
    fn handles_malformed_and_oversized_records_with_chunked_read() {
        let big_payload = "x".repeat(RECORD_INLINE_CEILING + 1024);
        let content =
            format!("not valid json here\n{{\"step_index\":1,\"content\":\"{big_payload}\"}}\n");
        let (_dir, resolved) = setup_transcript(&content);

        let page = read_transcript_page(&resolved, None, Some(10));
        let big_ref = match page {
            TranscriptPageRead::Ready { records, .. } => {
                assert_eq!(records.len(), 2);
                assert!(records[0].parse_diagnostic.is_some());
                assert!(!records[0].oversized);
                assert!(records[1].oversized);
                assert!(records[1].raw.is_none());
                records[1].record_ref.clone()
            }
            other => panic!("expected Ready, got {other:?}"),
        };

        let chunk1 = read_transcript_record_chunk(&resolved, &big_ref, Some(0), Some(1024));
        match chunk1 {
            TranscriptRecordChunkRead::Ready {
                chunk,
                has_more,
                next_byte_offset,
                ..
            } => {
                assert_eq!(chunk.len(), 1024);
                assert!(has_more);
                assert_eq!(next_byte_offset, Some(1024));
            }
            other => panic!("expected chunk Ready, got {other:?}"),
        }
    }

    #[test]
    fn full_filename_does_not_claim_complete_without_authoritative_proof() {
        let dir = tempfile::tempdir().unwrap();
        let logs = agy_conversation_logs_dir(dir.path(), CONV_ID).unwrap();
        fs::create_dir_all(&logs).unwrap();
        fs::write(logs.join("transcript_full.jsonl"), "{\"step_index\":0}\n").unwrap();

        let list = discover_transcripts(dir.path(), CONV_ID, None).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].meta.kind, AgyTranscriptKind::Full);
        assert_eq!(list[0].meta.completeness, AgyCompleteness::Unknown);
    }
}
