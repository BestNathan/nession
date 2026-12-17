//! P1-B: Bounded, symlink-safe native artifact listing and read (#4873).
//!
//! Artifacts live under the validated `artifactDirectoryPath` (from Hook
//! evidence) or `<session_home>/.gemini/antigravity-cli/brain/<conversationId>/`.
//! - Uses opaque `artifact_id`s (never accepts client-supplied paths).
//! - Excludes `.system_generated/` internal logs and forbidden credential files.
//! - Enforces bounded entry count, depth, and read byte limits.
//! - Denies path traversal and symlinks escaping the authorized root.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};

use crate::security::{
    agy_app_data_root, agy_conversation_brain_dir_in_root, is_forbidden_credential_path,
    is_full_conversation_id, redact_secrets, resolve_contained_path,
    verify_contained_absolute_path,
};

/// Maximum artifacts returned by one `agy.artifacts` listing.
pub const ARTIFACT_LIST_CEILING: u32 = 200;

/// Default artifact listing limit.
pub const DEFAULT_ARTIFACT_LIST_LIMIT: u32 = 50;

/// Maximum directory recursion depth (prevents unbounded tree walks).
pub const ARTIFACT_MAX_DEPTH: usize = 4;

/// Maximum bytes returned in one `agy.artifact-read` call (128 KiB).
pub const ARTIFACT_READ_CEILING: usize = 128 * 1024;

/// Default bytes returned in one `agy.artifact-read` call (64 KiB).
pub const DEFAULT_ARTIFACT_READ_BYTES: usize = 64 * 1024;

/// Metadata for one native AGY conversation artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
pub struct AgyArtifactItem {
    /// Opaque artifact identifier scoped to `(conversation_id, relative_path)`.
    pub artifact_id: String,
    pub display_name: String,
    pub size_bytes: u64,
    pub content_kind: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct ArtifactIdPayload {
    conversation_id: String,
    relative_path: String,
}

/// Encode an opaque artifact ID.
pub fn encode_artifact_id(conversation_id: &str, relative_path: &str) -> String {
    let payload = ArtifactIdPayload {
        conversation_id: conversation_id.to_string(),
        relative_path: relative_path.to_string(),
    };
    URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload).unwrap_or_default())
}

/// Decode an opaque artifact ID.
pub fn decode_artifact_id(artifact_id: &str) -> Result<(String, String), String> {
    let bytes = URL_SAFE_NO_PAD
        .decode(artifact_id)
        .map_err(|_| "invalid_artifact_id".to_string())?;
    let payload: ArtifactIdPayload =
        serde_json::from_slice(&bytes).map_err(|_| "invalid_artifact_id".to_string())?;
    if !is_full_conversation_id(&payload.conversation_id) || payload.relative_path.is_empty() {
        return Err("invalid_artifact_id".to_string());
    }
    Ok((payload.conversation_id, payload.relative_path))
}

/// Resolve the authorized artifact root directory for `conversation_id` under
/// an authorized native AGY `app_data_root`.
pub fn resolve_artifact_root_in_root(
    app_data_root: &Path,
    conversation_id: &str,
    hook_artifact_dir: Option<&Path>,
) -> Result<PathBuf, String> {
    if !is_full_conversation_id(conversation_id) {
        return Err("invalid_conversation_id".to_string());
    }
    if let Some(hook_dir) = hook_artifact_dir {
        if let Ok(canonical) = verify_contained_absolute_path(app_data_root, hook_dir) {
            if canonical.is_dir() {
                return Ok(canonical);
            }
        }
    }
    let default_dir = agy_conversation_brain_dir_in_root(app_data_root, conversation_id)?;
    let canonical =
        std::fs::canonicalize(&default_dir).map_err(|_| "artifact_root_not_found".to_string())?;
    if !canonical.is_dir() {
        return Err("artifact_root_not_found".to_string());
    }
    Ok(canonical)
}

/// Resolve the authorized artifact root directory for `conversation_id`.
pub fn resolve_artifact_root(
    session_home: &Path,
    conversation_id: &str,
    hook_artifact_dir: Option<&Path>,
) -> Result<PathBuf, String> {
    resolve_artifact_root_in_root(
        &agy_app_data_root(session_home),
        conversation_id,
        hook_artifact_dir,
    )
}

/// List bounded artifacts under `artifact_root`, skipping `.system_generated`,
/// forbidden credential filenames, and symlinks escaping `artifact_root`.
pub fn list_artifacts(
    artifact_root: &Path,
    conversation_id: &str,
    limit: Option<u32>,
) -> Result<(Vec<AgyArtifactItem>, bool), String> {
    let max_items = limit
        .unwrap_or(DEFAULT_ARTIFACT_LIST_LIMIT)
        .clamp(1, ARTIFACT_LIST_CEILING) as usize;
    let canonical_root =
        std::fs::canonicalize(artifact_root).map_err(|_| "artifact_root_not_found".to_string())?;

    let mut items = Vec::new();
    let mut truncated = false;
    walk_artifacts(
        &canonical_root,
        &canonical_root,
        conversation_id,
        0,
        max_items,
        &mut items,
        &mut truncated,
    );
    Ok((items, truncated))
}

fn walk_artifacts(
    canonical_root: &Path,
    current_dir: &Path,
    conversation_id: &str,
    depth: usize,
    max_items: usize,
    items: &mut Vec<AgyArtifactItem>,
    truncated: &mut bool,
) {
    if depth > ARTIFACT_MAX_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(current_dir) else {
        return;
    };
    let mut sorted: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    sorted.sort();

    for path in sorted {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name == ".system_generated" || is_forbidden_credential_path(&path) {
            continue;
        }
        // Validate symlink containment before descending or listing.
        let Ok(canonical) = std::fs::canonicalize(&path) else {
            continue;
        };
        if !canonical.starts_with(canonical_root) || is_forbidden_credential_path(&canonical) {
            continue;
        }
        if canonical.is_dir() {
            walk_artifacts(
                canonical_root,
                &canonical,
                conversation_id,
                depth + 1,
                max_items,
                items,
                truncated,
            );
            continue;
        }
        if !canonical.is_file() {
            continue;
        }
        if items.len() >= max_items {
            *truncated = true;
            return;
        }
        let Ok(rel) = canonical.strip_prefix(canonical_root) else {
            continue;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        let size_bytes = std::fs::metadata(&canonical).map(|m| m.len()).unwrap_or(0);
        let content_kind = classify_content_kind(&canonical);
        items.push(AgyArtifactItem {
            artifact_id: encode_artifact_id(conversation_id, &rel_str),
            display_name: rel_str,
            size_bytes,
            content_kind,
        });
    }
}

fn classify_content_kind(path: &Path) -> String {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("md" | "markdown") => "text/markdown".to_string(),
        Some("json" | "jsonl") => "application/json".to_string(),
        Some("txt" | "log") => "text/plain".to_string(),
        Some("png") => "image/png".to_string(),
        Some("jpg" | "jpeg") => "image/jpeg".to_string(),
        Some("svg") => "image/svg+xml".to_string(),
        _ => "application/octet-stream".to_string(),
    }
}

/// Result of reading a bounded chunk of one native artifact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactChunk {
    pub artifact_id: String,
    pub display_name: String,
    pub content_kind: String,
    pub total_bytes: u64,
    pub byte_offset: u64,
    pub is_binary: bool,
    pub text_chunk: Option<String>,
    pub has_more: bool,
    pub next_byte_offset: Option<u64>,
}

/// Read a bounded byte range of an artifact identified by its opaque
/// `artifact_id`, verifying conversation ownership and symlink containment.
pub fn read_artifact_chunk(
    artifact_root: &Path,
    expected_conversation_id: &str,
    artifact_id: &str,
    byte_offset: Option<u64>,
    max_bytes: Option<u32>,
) -> Result<ArtifactChunk, String> {
    let (decoded_conv, rel_path) = decode_artifact_id(artifact_id)?;
    if decoded_conv != expected_conversation_id {
        return Err("foreign_conversation_artifact_denied".to_string());
    }
    if rel_path.starts_with(".system_generated/") || rel_path == ".system_generated" {
        return Err("system_generated_artifact_denied".to_string());
    }

    let canonical = resolve_contained_path(artifact_root, Path::new(&rel_path))?;
    let mut file = File::open(&canonical).map_err(|_| "artifact_open_failed".to_string())?;
    let meta = file
        .metadata()
        .map_err(|_| "artifact_metadata_failed".to_string())?;
    if !meta.is_file() {
        return Err("artifact_not_a_file".to_string());
    }
    let total_bytes = meta.len();
    let offset = byte_offset.unwrap_or(0).min(total_bytes);
    let max_len = (max_bytes
        .unwrap_or(u32::try_from(DEFAULT_ARTIFACT_READ_BYTES).unwrap_or(u32::MAX))
        as usize)
        .clamp(1, ARTIFACT_READ_CEILING);

    file.seek(SeekFrom::Start(offset))
        .map_err(|_| "artifact_seek_failed".to_string())?;
    let available = usize::try_from(total_bytes - offset).unwrap_or(usize::MAX);
    let mut buf = vec![0u8; max_len.min(available)];
    file.read_exact(&mut buf)
        .map_err(|_| "artifact_read_failed".to_string())?;

    let next_offset = offset + buf.len() as u64;
    let has_more = next_offset < total_bytes;
    let content_kind = classify_content_kind(&canonical);
    let is_binary = buf.contains(&0) || std::str::from_utf8(&buf).is_err();
    let text_chunk = if is_binary {
        None
    } else {
        Some(redact_secrets(&String::from_utf8_lossy(&buf)))
    };

    Ok(ArtifactChunk {
        artifact_id: artifact_id.to_string(),
        display_name: rel_path,
        content_kind,
        total_bytes,
        byte_offset: offset,
        is_binary,
        text_chunk,
        has_more,
        next_byte_offset: has_more.then_some(next_offset),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::agy_conversation_brain_dir;
    use std::fs;

    const CONV_ID: &str = "11111111-2222-3333-4444-555555555555";

    #[test]
    fn lists_and_reads_artifacts_while_blocking_traversal_and_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let brain = agy_conversation_brain_dir(dir.path(), CONV_ID).unwrap();
        fs::create_dir_all(brain.join(".system_generated/logs")).unwrap();
        fs::write(brain.join("plan.md"), "# Plan\nBearer ya29.secret_123\n").unwrap();
        fs::write(
            brain.join(".system_generated/logs/transcript.jsonl"),
            "{}\n",
        )
        .unwrap();
        fs::write(brain.join("oauth_creds.json"), "{}").unwrap();
        let secret = outside.path().join("outside.txt");
        fs::write(&secret, "secret").unwrap();

        #[cfg(unix)]
        std::os::unix::fs::symlink(&secret, brain.join("escape.md")).unwrap();

        let root = resolve_artifact_root(dir.path(), CONV_ID, None).unwrap();
        let (items, truncated) = list_artifacts(&root, CONV_ID, Some(50)).unwrap();
        assert!(!truncated);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].display_name, "plan.md");

        let chunk = read_artifact_chunk(&root, CONV_ID, &items[0].artifact_id, Some(0), Some(1024))
            .unwrap();
        assert!(!chunk.is_binary);
        let text = chunk.text_chunk.unwrap();
        assert!(text.contains("[REDACTED]"));
        assert!(!text.contains("ya29.secret_123"));

        // Foreign conversation ID is denied.
        let err = read_artifact_chunk(
            &root,
            "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
            &items[0].artifact_id,
            None,
            None,
        )
        .unwrap_err();
        assert_eq!(err, "foreign_conversation_artifact_denied");
    }
}
