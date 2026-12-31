//! Immutable `<=16 MiB` segment splitting with fail-closed pre-upload redaction
//! and lossless-by-default retention (`SC-02`, `SC-05`).

use std::fs::File;
use std::io::Read;
use std::path::Path;

use chrono::{DateTime, Utc};

use crate::config::MemorySyncConfig;
use crate::error::MemoryError;
use crate::identity::{
    sha256_hex, CanonicalConversationIdentity, SealedSegmentMeta, SegmentIdempotencyKey,
};
use crate::redaction::{RedactionGate, RedactionReport};

/// One sealed immutable segment ready for idempotent upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedSegment {
    pub key: SegmentIdempotencyKey,
    pub logical_bytes: Vec<u8>,
    pub raw_byte_start: u64,
    pub raw_byte_end: u64,
    pub line_count: u64,
    pub redaction_report: RedactionReport,
    pub created_at: DateTime<Utc>,
}

impl SealedSegment {
    pub fn to_meta(&self) -> SealedSegmentMeta {
        SealedSegmentMeta {
            source_generation: self.key.source_generation,
            segment_seq: self.key.segment_seq,
            filename: self.key.segment_filename(),
            segment_sha256: self.key.segment_sha256.clone(),
            logical_bytes: u64::try_from(self.logical_bytes.len()).unwrap_or(u64::MAX),
            line_count: self.line_count,
            byte_start: self.raw_byte_start,
            byte_end: self.raw_byte_end,
            created_at: self.created_at,
        }
    }
}

/// Read the logical uncompressed bytes of a transcript file (plain `.jsonl` or
/// `.jsonl.zst`). Fails closed on denied credential paths.
pub fn read_logical_bytes(
    path: &Path,
    compressed_zstd: bool,
    redaction_gate: &RedactionGate,
) -> Result<Vec<u8>, MemoryError> {
    redaction_gate.ensure_source_path_allowed(path)?;
    let mut file = File::open(path).map_err(|e| MemoryError::io("open transcript source", e))?;
    if compressed_zstd {
        let mut decoder = zstd::stream::read::Decoder::new(file)
            .map_err(|e| MemoryError::io("initialize zstd transcript decoder", e))?;
        let mut out = Vec::new();
        decoder
            .read_to_end(&mut out)
            .map_err(|e| MemoryError::io("decompress zstd transcript", e))?;
        Ok(out)
    } else {
        let mut out = Vec::new();
        file.read_to_end(&mut out)
            .map_err(|e| MemoryError::io("read transcript bytes", e))?;
        Ok(out)
    }
}

/// Truncate any incomplete trailing line (bytes after the final `\n`) so
/// partially flushed JSONL records are never emitted into immutable segments.
pub fn complete_newline_prefix(bytes: &[u8]) -> &[u8] {
    match bytes.iter().rposition(|b| *b == b'\n') {
        Some(pos) => bytes.get(..=pos).unwrap_or(&[]),
        None => &[],
    }
}

/// Options governing segment splitting, optional stripping, redaction, and timestamping.
pub struct SealOptions<'a> {
    pub config: &'a MemorySyncConfig,
    pub redaction_gate: &'a RedactionGate,
    pub now: DateTime<Utc>,
}

/// Seal delta bytes starting at `start_offset` into immutable segments capped at
/// `<= options.config.segment_max_bytes` uncompressed.
///
/// Lossless by default: when `strip_telemetry == false` and
/// `strip_encrypted_content == false` (the converged P0 defaults), all records
/// — including Claude `api-request*` and Codex `item_completed` /
/// `encrypted_content` — are preserved verbatim (subject only to mandatory
/// fail-closed secret redaction).
pub fn seal_delta_segments(
    identity: &CanonicalConversationIdentity,
    source_generation: u64,
    first_segment_seq: u32,
    logical_bytes: &[u8],
    start_offset: u64,
    options: &SealOptions<'_>,
) -> Result<Vec<SealedSegment>, MemoryError> {
    let config = options.config;
    if config.segment_max_bytes == 0 {
        return Err(MemoryError::InvalidInput(
            "segment_max_bytes must be positive".into(),
        ));
    }

    let complete = complete_newline_prefix(logical_bytes);
    let start_usize = usize::try_from(start_offset)
        .map_err(|_| MemoryError::InvalidInput("start_offset overflows usize".into()))?;
    if start_usize >= complete.len() {
        return Ok(Vec::new());
    }

    let delta = complete.get(start_usize..).unwrap_or(&[]);
    let mut segments = Vec::new();
    let mut current_chunk = Vec::new();
    let mut current_lines = 0u64;
    let mut chunk_raw_start = start_offset;
    let mut cursor = start_offset;
    let mut next_seq = first_segment_seq.max(1);

    for raw_line in delta.split_inclusive(|b| *b == b'\n') {
        let raw_line_len = u64::try_from(raw_line.len()).unwrap_or(u64::MAX);
        if raw_line.is_empty() {
            continue;
        }

        // Lossless by default; stripping is only enabled via explicit opt-in flags.
        let processed_line: Option<Vec<u8>> =
            if config.strip_telemetry || config.strip_encrypted_content {
                apply_optional_stripping(raw_line, config)?
            } else {
                Some(raw_line.to_vec())
            };

        let Some(line_bytes) = processed_line else {
            cursor = cursor.saturating_add(raw_line_len);
            if current_chunk.is_empty() {
                chunk_raw_start = cursor;
            }
            continue;
        };

        if line_bytes.len() > config.segment_max_bytes {
            return Err(MemoryError::SegmentSizeExceeded {
                actual_bytes: line_bytes.len(),
                max_bytes: config.segment_max_bytes,
                reason: "single JSONL record exceeds immutable segment cap".into(),
            });
        }

        if !current_chunk.is_empty()
            && current_chunk.len().saturating_add(line_bytes.len()) > config.segment_max_bytes
        {
            let span = SegmentSpan {
                source_generation,
                segment_seq: next_seq,
                raw_byte_start: chunk_raw_start,
                raw_byte_end: cursor,
                line_count: current_lines,
            };
            let sealed = finalize_segment(identity, span, &current_chunk, options)?;
            segments.push(sealed);
            next_seq = next_seq.saturating_add(1);
            current_chunk.clear();
            current_lines = 0;
            chunk_raw_start = cursor;
        }

        current_chunk.extend_from_slice(&line_bytes);
        current_lines = current_lines.saturating_add(1);
        cursor = cursor.saturating_add(raw_line_len);
    }

    if !current_chunk.is_empty() {
        let span = SegmentSpan {
            source_generation,
            segment_seq: next_seq,
            raw_byte_start: chunk_raw_start,
            raw_byte_end: cursor,
            line_count: current_lines,
        };
        let sealed = finalize_segment(identity, span, &current_chunk, options)?;
        segments.push(sealed);
    }

    Ok(segments)
}

struct SegmentSpan {
    source_generation: u64,
    segment_seq: u32,
    raw_byte_start: u64,
    raw_byte_end: u64,
    line_count: u64,
}

fn finalize_segment(
    identity: &CanonicalConversationIdentity,
    span: SegmentSpan,
    raw_chunk: &[u8],
    options: &SealOptions<'_>,
) -> Result<SealedSegment, MemoryError> {
    let max_bytes = options.config.segment_max_bytes;
    let redacted = options.redaction_gate.sanitize_segment(raw_chunk)?;
    if redacted.bytes.len() > max_bytes {
        return Err(MemoryError::SegmentSizeExceeded {
            actual_bytes: redacted.bytes.len(),
            max_bytes,
            reason: "redacted segment exceeded immutable segment cap".into(),
        });
    }
    let segment_sha256 = sha256_hex(&redacted.bytes);
    Ok(SealedSegment {
        key: SegmentIdempotencyKey {
            identity: identity.clone(),
            source_generation: span.source_generation,
            segment_seq: span.segment_seq,
            segment_sha256,
        },
        logical_bytes: redacted.bytes,
        raw_byte_start: span.raw_byte_start,
        raw_byte_end: span.raw_byte_end,
        line_count: span.line_count,
        redaction_report: redacted.report,
        created_at: options.now,
    })
}

fn apply_optional_stripping(
    raw_line: &[u8],
    config: &MemorySyncConfig,
) -> Result<Option<Vec<u8>>, MemoryError> {
    let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(raw_line) else {
        return Ok(Some(raw_line.to_vec()));
    };
    if config.strip_telemetry {
        let record_type = value.get("type").and_then(serde_json::Value::as_str);
        if record_type.is_some_and(|t| t.starts_with("api-request")) {
            return Ok(None);
        }
        let payload_type = value
            .get("payload")
            .and_then(|p| p.get("type"))
            .and_then(serde_json::Value::as_str);
        if payload_type == Some("item_completed") {
            return Ok(None);
        }
    }
    if config.strip_encrypted_content {
        strip_key_recursive(&mut value, "encrypted_content");
    }
    let mut encoded = serde_json::to_vec(&value)
        .map_err(|e| MemoryError::InvalidInput(format!("encode stripped JSONL line: {e}")))?;
    encoded.push(b'\n');
    Ok(Some(encoded))
}

fn strip_key_recursive(value: &mut serde_json::Value, key: &str) {
    match value {
        serde_json::Value::Object(map) => {
            map.remove(key);
            for child in map.values_mut() {
                strip_key_recursive(child, key);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                strip_key_recursive(item, key);
            }
        }
        _ => {}
    }
}
