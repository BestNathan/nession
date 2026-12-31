//! Multi-provider activity-time conversation discovery (`SC-01`).
//!
//! Covers Claude Code, Codex (`.jsonl` and `.jsonl.zst`), and AGY without
//! forking provider transcript schemas:
//! - Claude Code: primary `<id>.jsonl` + sidechain `subagents/agent-*.jsonl`,
//!   `cwd` resolved strictly from JSONL record (never encoded dir name),
//!   pruning-gap markers for purged entries in `history.jsonl` or bindings.
//! - Codex: `.jsonl` and `.jsonl.zst` under `sessions/` and `archived_sessions/`,
//!   optional read-only `state_5.sqlite` `thread_spawn_edges` lineage and
//!   `.jsonl`-to-`.jsonl.zst` reconciliation, `git_origin_url` attribution.
//! - AGY: `transcript_full.jsonl` (fallback `transcript.jsonl`) deduplicated,
//!   skipping `logs/chunks/*`, `conversations/*.db`, and desktop summary rows
//!   with zero physical overlap; parent/spawner lineage; 0-step empty handling.
//! - Cross-day activity discovery by `mtime` + head/tail probe, excluding
//!   `/tmp`, `~/.nession`, unattributed `$HOME`, and non-allowlisted repos.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use nession_agy::security::is_full_conversation_id;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::config::{AttributionDecision, AttributionPolicy};
use crate::error::MemoryError;
use crate::identity::{
    CanonicalConversationIdentity, LineageMetadata, PruningGapMarker, TranscriptRole,
};
use crate::redaction::is_denied_credential_path;

/// Optional inputs influencing cross-provider discovery.
#[derive(Debug, Clone, Default)]
pub struct DiscoveryOptions {
    pub storage_scope_id: String,
    pub policy: AttributionPolicy,
    /// Only return sources whose activity timestamp is `>= since` when set.
    pub modified_since: Option<DateTime<Utc>>,
    /// External Nession-tracked conversation IDs (e.g. Claude bindings) used to
    /// emit pruning-gap markers when backing transcript files were purged.
    pub known_binding_ids: Vec<(String, Option<String>)>,
    /// Optional desktop `antigravity` summary rows; entries with zero physical
    /// overlap under `antigravity-cli/brain/` are explicitly skipped/counted.
    pub agy_desktop_rows: Vec<AgyDesktopSummaryRow>,
}

/// Summary row representing an optional AGY desktop duplicate entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgyDesktopSummaryRow {
    pub conversation_id: String,
    pub title: Option<String>,
}

/// Status of one discovered conversation source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DiscoveryStatus {
    Active,
    EmptyNoTranscript,
    PruningGap(PruningGapMarker),
}

/// One discovered conversation source (active, empty 0-step, or pruning gap).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredSource {
    pub identity: CanonicalConversationIdentity,
    pub source_path: Option<PathBuf>,
    pub compressed_zstd: bool,
    pub lineage: LineageMetadata,
    pub last_activity_at: DateTime<Utc>,
    pub file_bytes: u64,
    pub status: DiscoveryStatus,
    pub attribution: AttributionDecision,
}

/// Discovery output plus deterministic audit counters.
#[derive(Debug, Clone, Default)]
pub struct DiscoveryReport {
    pub sources: Vec<DiscoveredSource>,
    pub skipped_credential_files: usize,
    pub skipped_desktop_duplicates: usize,
    pub skipped_chunks_or_db: usize,
}

/// Discover Claude Code primary and sidechain transcripts plus pruning-gap markers.
pub fn discover_claude(
    claude_root: &Path,
    options: &DiscoveryOptions,
) -> Result<DiscoveryReport, MemoryError> {
    let mut report = DiscoveryReport::default();
    if !claude_root.exists() {
        return Ok(report);
    }
    let scope_id = if options.storage_scope_id.is_empty() {
        "claude-local"
    } else {
        options.storage_scope_id.as_str()
    };

    let mut discovered_primary_ids = BTreeSet::new();
    let projects_dir = claude_root.join("projects");
    if projects_dir.is_dir() {
        for project_entry in read_dir_sorted(&projects_dir)? {
            let project_path = project_entry.path();
            if !project_path.is_dir() {
                continue;
            }
            for entry in read_dir_sorted(&project_path)? {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                if is_denied_credential_path(&path) {
                    report.skipped_credential_files += 1;
                    continue;
                }
                if path.is_file() && name.ends_with(".jsonl") {
                    let Some(conv_id) = name.strip_suffix(".jsonl") else {
                        continue;
                    };
                    if conv_id.is_empty() {
                        continue;
                    }
                    let Ok(meta) = fs::metadata(&path) else {
                        continue;
                    };
                    let last_activity_at = file_mtime(&meta);
                    discovered_primary_ids.insert(conv_id.to_string());
                    if options
                        .modified_since
                        .is_some_and(|since| last_activity_at < since)
                    {
                        continue;
                    }
                    let probe = probe_claude_jsonl(&path);
                    let cwd = probe.cwd;
                    let origin = probe.git_origin_url;
                    let attribution =
                        options
                            .policy
                            .evaluate(scope_id, cwd.as_deref(), origin.as_deref());
                    let identity =
                        CanonicalConversationIdentity::new("claude-code", scope_id, conv_id)?;
                    report.sources.push(DiscoveredSource {
                        identity,
                        source_path: Some(path),
                        compressed_zstd: false,
                        lineage: LineageMetadata {
                            role: TranscriptRole::Primary,
                            parent_conversation_id: None,
                            spawner_conversation_id: None,
                            cwd,
                            git_origin_url: origin,
                        },
                        last_activity_at,
                        file_bytes: meta.len(),
                        status: DiscoveryStatus::Active,
                        attribution,
                    });
                } else if path.is_dir() {
                    let parent_id = name;
                    let subagents_dir = path.join("subagents");
                    if !subagents_dir.is_dir() {
                        continue;
                    }
                    for sub_entry in read_dir_sorted(&subagents_dir)? {
                        let sub_path = sub_entry.path();
                        let sub_name = sub_entry.file_name().to_string_lossy().into_owned();
                        if is_denied_credential_path(&sub_path) {
                            report.skipped_credential_files += 1;
                            continue;
                        }
                        if !sub_path.is_file()
                            || !sub_name.starts_with("agent-")
                            || !sub_name.ends_with(".jsonl")
                        {
                            continue;
                        }
                        let Some(agent_stem) = sub_name.strip_suffix(".jsonl") else {
                            continue;
                        };
                        let Ok(meta) = fs::metadata(&sub_path) else {
                            continue;
                        };
                        let last_activity_at = file_mtime(&meta);
                        if options
                            .modified_since
                            .is_some_and(|since| last_activity_at < since)
                        {
                            continue;
                        }
                        let probe = probe_claude_jsonl(&sub_path);
                        let cwd = probe.cwd;
                        let origin = probe.git_origin_url;
                        let attribution =
                            options
                                .policy
                                .evaluate(scope_id, cwd.as_deref(), origin.as_deref());
                        let sidechain_id = format!("{parent_id}__{agent_stem}");
                        let identity = CanonicalConversationIdentity::new(
                            "claude-code",
                            scope_id,
                            sidechain_id,
                        )?;
                        report.sources.push(DiscoveredSource {
                            identity,
                            source_path: Some(sub_path),
                            compressed_zstd: false,
                            lineage: LineageMetadata {
                                role: TranscriptRole::Sidechain,
                                parent_conversation_id: Some(parent_id.clone()),
                                spawner_conversation_id: Some(parent_id.clone()),
                                cwd,
                                git_origin_url: origin,
                            },
                            last_activity_at,
                            file_bytes: meta.len(),
                            status: DiscoveryStatus::Active,
                            attribution,
                        });
                    }
                }
            }
        }
    }

    // Emit pruning-gap markers for entries in history.jsonl without backing files.
    let mut seen_gaps = BTreeSet::new();
    let history_path = claude_root.join("history.jsonl");
    if history_path.is_file() && !is_denied_credential_path(&history_path) {
        if let Ok(file) = File::open(&history_path) {
            for line in BufReader::new(file).lines().map_while(Result::ok) {
                let Ok(value) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let Some(session_id) = value
                    .get("sessionId")
                    .or_else(|| value.get("conversationId"))
                    .and_then(Value::as_str)
                else {
                    continue;
                };
                if session_id.is_empty() || discovered_primary_ids.contains(session_id) {
                    continue;
                }
                if !seen_gaps.insert(session_id.to_string()) {
                    continue;
                }
                let recorded_cwd = value
                    .get("project")
                    .or_else(|| value.get("cwd"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let detected_at = Utc::now();
                let attribution = options
                    .policy
                    .evaluate(scope_id, recorded_cwd.as_deref(), None);
                let identity =
                    CanonicalConversationIdentity::new("claude-code", scope_id, session_id)?;
                report.sources.push(DiscoveredSource {
                    identity,
                    source_path: None,
                    compressed_zstd: false,
                    lineage: LineageMetadata {
                        role: TranscriptRole::Primary,
                        cwd: recorded_cwd.clone(),
                        ..LineageMetadata::default()
                    },
                    last_activity_at: detected_at,
                    file_bytes: 0,
                    status: DiscoveryStatus::PruningGap(PruningGapMarker {
                        conversation_id: session_id.to_string(),
                        source: "history.jsonl".into(),
                        recorded_cwd,
                        detected_at,
                    }),
                    attribution,
                });
            }
        }
    }

    for (binding_id, binding_cwd) in &options.known_binding_ids {
        if binding_id.is_empty()
            || discovered_primary_ids.contains(binding_id)
            || !seen_gaps.insert(binding_id.clone())
        {
            continue;
        }
        let detected_at = Utc::now();
        let attribution = options
            .policy
            .evaluate(scope_id, binding_cwd.as_deref(), None);
        let identity = CanonicalConversationIdentity::new("claude-code", scope_id, binding_id)?;
        report.sources.push(DiscoveredSource {
            identity,
            source_path: None,
            compressed_zstd: false,
            lineage: LineageMetadata {
                role: TranscriptRole::Primary,
                cwd: binding_cwd.clone(),
                ..LineageMetadata::default()
            },
            last_activity_at: detected_at,
            file_bytes: 0,
            status: DiscoveryStatus::PruningGap(PruningGapMarker {
                conversation_id: binding_id.clone(),
                source: "nession_binding".into(),
                recorded_cwd: binding_cwd.clone(),
                detected_at,
            }),
            attribution,
        });
    }

    Ok(report)
}

#[derive(Default)]
struct CodexDbMetadata {
    parent_by_child: BTreeMap<String, String>,
    origin_by_thread: BTreeMap<String, String>,
    cwd_by_thread: BTreeMap<String, String>,
    recorded_path_by_thread: BTreeMap<String, String>,
}

fn read_codex_state_db(codex_root: &Path) -> CodexDbMetadata {
    let mut meta = CodexDbMetadata::default();
    let db_path = codex_root.join("state_5.sqlite");
    if !db_path.is_file() {
        return meta;
    }
    let Ok(conn) = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return meta;
    };

    if let Ok(mut stmt) =
        conn.prepare("SELECT parent_thread_id, child_thread_id FROM thread_spawn_edges")
    {
        if let Ok(rows) = stmt.query_map([], |row| {
            let parent: String = row.get(0)?;
            let child: String = row.get(1)?;
            Ok((parent, child))
        }) {
            for pair in rows.flatten() {
                meta.parent_by_child.insert(pair.1, pair.0);
            }
        }
    }

    if let Ok(mut stmt) = conn.prepare("SELECT id, rollout_path, cwd, git_origin_url FROM threads")
    {
        if let Ok(rows) = stmt.query_map([], |row| {
            let id: String = row.get(0)?;
            let rollout_path: Option<String> = row.get(1)?;
            let cwd: Option<String> = row.get(2)?;
            let origin: Option<String> = row.get(3)?;
            Ok((id, rollout_path, cwd, origin))
        }) {
            for (id, rollout_path, cwd, origin) in rows.flatten() {
                if let Some(p) = rollout_path.filter(|s| !s.is_empty()) {
                    meta.recorded_path_by_thread.insert(id.clone(), p);
                }
                if let Some(c) = cwd.filter(|s| !s.is_empty()) {
                    meta.cwd_by_thread.insert(id.clone(), c);
                }
                if let Some(o) = origin.filter(|s| !s.is_empty()) {
                    meta.origin_by_thread.insert(id, o);
                }
            }
        }
    }

    meta
}

/// Discover Codex `.jsonl` and `.jsonl.zst` rollouts across `sessions/` and
/// `archived_sessions/` with optional `state_5.sqlite` lineage reconciliation.
pub fn discover_codex(
    codex_root: &Path,
    options: &DiscoveryOptions,
) -> Result<DiscoveryReport, MemoryError> {
    let mut report = DiscoveryReport::default();
    if !codex_root.exists() {
        return Ok(report);
    }
    let scope_id = if options.storage_scope_id.is_empty() {
        "codex-local"
    } else {
        options.storage_scope_id.as_str()
    };

    let db_meta = read_codex_state_db(codex_root);
    let mut candidates = Vec::new();
    for subdir in ["sessions", "archived_sessions"] {
        let dir = codex_root.join(subdir);
        if dir.is_dir() {
            walk_codex_dir(&dir, 0, &mut candidates, &mut report)?;
        }
    }

    // Reconcile duplicate `.jsonl` vs `.jsonl.zst` preferring the actual file on disk
    // (if both somehow exist, prefer `.jsonl` uncompressed as live source; `.jsonl.zst`
    // seamlessly replaces stale `state_5.sqlite` `.jsonl` pointers).
    let mut by_id: BTreeMap<String, (PathBuf, bool, fs::Metadata)> = BTreeMap::new();
    for (path, compressed_zstd, meta) in candidates {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(conv_id) = parse_codex_rollout_id(name) else {
            continue;
        };
        match by_id.get(conv_id) {
            Some((_, existing_zst, _)) if !*existing_zst && compressed_zstd => {}
            _ => {
                by_id.insert(conv_id.to_string(), (path, compressed_zstd, meta));
            }
        }
    }

    for (conv_id, (path, compressed_zstd, meta)) in by_id {
        let last_activity_at = file_mtime(&meta);
        if options
            .modified_since
            .is_some_and(|since| last_activity_at < since)
        {
            continue;
        }
        let header = probe_codex_header(&path, compressed_zstd);
        let cwd = header
            .cwd
            .or_else(|| db_meta.cwd_by_thread.get(&conv_id).cloned());
        let git_origin_url = header
            .git_origin_url
            .or_else(|| db_meta.origin_by_thread.get(&conv_id).cloned());
        let parent_id = db_meta.parent_by_child.get(&conv_id).cloned();
        let role = if parent_id.is_some() {
            TranscriptRole::Subthread
        } else {
            TranscriptRole::Primary
        };
        let attribution =
            options
                .policy
                .evaluate(scope_id, cwd.as_deref(), git_origin_url.as_deref());
        let identity = CanonicalConversationIdentity::new("codex", scope_id, conv_id)?;
        report.sources.push(DiscoveredSource {
            identity,
            source_path: Some(path),
            compressed_zstd,
            lineage: LineageMetadata {
                role,
                parent_conversation_id: parent_id.clone(),
                spawner_conversation_id: parent_id,
                cwd,
                git_origin_url,
            },
            last_activity_at,
            file_bytes: meta.len(),
            status: DiscoveryStatus::Active,
            attribution,
        });
    }

    Ok(report)
}

fn walk_codex_dir(
    dir: &Path,
    depth: u8,
    out: &mut Vec<(PathBuf, bool, fs::Metadata)>,
    report: &mut DiscoveryReport,
) -> Result<(), MemoryError> {
    if depth > 4 {
        return Ok(());
    }
    for entry in read_dir_sorted(dir)? {
        let path = entry.path();
        if is_denied_credential_path(&path) {
            report.skipped_credential_files += 1;
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            walk_codex_dir(&path, depth + 1, out, report)?;
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(compressed_zstd) = (if name.starts_with("rollout-") && name.ends_with(".jsonl.zst")
        {
            Some(true)
        } else if name.starts_with("rollout-") && name.ends_with(".jsonl") {
            Some(false)
        } else {
            None
        }) else {
            continue;
        };
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        out.push((path, compressed_zstd, meta));
    }
    Ok(())
}

fn parse_codex_rollout_id(filename: &str) -> Option<&str> {
    let text = filename.strip_prefix("rollout-")?;
    let stem = text
        .strip_suffix(".jsonl.zst")
        .or_else(|| text.strip_suffix(".jsonl"))?;
    let id = stem.get(stem.len().checked_sub(36)?..)?;
    (Uuid::parse_str(id).ok()?.hyphenated().to_string() == id).then_some(id)
}

/// Discover AGY conversations from `<agy_root>/brain/<id>/`, deduplicating
/// `transcript_full.jsonl` over `transcript.jsonl`, skipping `logs/chunks/*`,
/// `conversations/*.db`, and desktop rows with zero physical overlap.
pub fn discover_agy(
    agy_root: &Path,
    options: &DiscoveryOptions,
) -> Result<DiscoveryReport, MemoryError> {
    let mut report = DiscoveryReport::default();
    if !agy_root.exists() {
        return Ok(report);
    }
    let scope_id = if options.storage_scope_id.is_empty() {
        "agy-local"
    } else {
        options.storage_scope_id.as_str()
    };

    // Count skipped conversations/*.db files explicitly so audit confirms exclusion.
    let conversations_dir = agy_root.join("conversations");
    if conversations_dir.is_dir() {
        for entry in read_dir_sorted(&conversations_dir)? {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name.ends_with(".db") || name.ends_with(".sqlite") {
                report.skipped_chunks_or_db += 1;
            }
        }
    }

    let mut physical_ids = BTreeSet::new();
    let brain_dir = agy_root.join("brain");
    if brain_dir.is_dir() {
        for entry in read_dir_sorted(&brain_dir)? {
            let conv_dir = entry.path();
            if is_denied_credential_path(&conv_dir) {
                report.skipped_credential_files += 1;
                continue;
            }
            if !conv_dir.is_dir() {
                continue;
            }
            let conv_id = entry.file_name().to_string_lossy().into_owned();
            if !is_full_conversation_id(&conv_id) {
                continue;
            }
            physical_ids.insert(conv_id.clone());

            let logs_dir = conv_dir.join(".system_generated").join("logs");
            let chunks_dir = logs_dir.join("chunks");
            if chunks_dir.is_dir() {
                report.skipped_chunks_or_db += read_dir_sorted(&chunks_dir)?.len();
            }

            let full_path = logs_dir.join("transcript_full.jsonl");
            let std_path = logs_dir.join("transcript.jsonl");
            let chosen = if full_path.is_file() {
                Some(full_path)
            } else if std_path.is_file() {
                Some(std_path)
            } else {
                None
            };

            if let Some(ref p) = chosen {
                if is_denied_credential_path(p) {
                    report.skipped_credential_files += 1;
                    continue;
                }
            }

            let dir_meta = fs::metadata(&conv_dir).ok();
            let chosen_meta = chosen.as_ref().and_then(|p| fs::metadata(p).ok());
            let file_bytes = chosen_meta.as_ref().map_or(0, fs::Metadata::len);
            let last_activity_at = chosen_meta
                .as_ref()
                .or(dir_meta.as_ref())
                .map_or_else(Utc::now, file_mtime);

            if options
                .modified_since
                .is_some_and(|since| last_activity_at < since)
            {
                continue;
            }

            let meta_probe = probe_agy_metadata(&conv_dir, chosen.as_deref());
            let status = if chosen.is_none() || file_bytes == 0 {
                DiscoveryStatus::EmptyNoTranscript
            } else {
                DiscoveryStatus::Active
            };
            let role = if meta_probe.parent_conversation_id.is_some()
                || meta_probe.spawner_conversation_id.is_some()
            {
                TranscriptRole::Subthread
            } else {
                TranscriptRole::Primary
            };
            let attribution = options.policy.evaluate(
                scope_id,
                meta_probe.cwd.as_deref(),
                meta_probe.git_origin_url.as_deref(),
            );
            let identity = CanonicalConversationIdentity::new("agy", scope_id, conv_id)?;
            report.sources.push(DiscoveredSource {
                identity,
                source_path: if matches!(status, DiscoveryStatus::Active) {
                    chosen
                } else {
                    None
                },
                compressed_zstd: false,
                lineage: LineageMetadata {
                    role,
                    parent_conversation_id: meta_probe.parent_conversation_id,
                    spawner_conversation_id: meta_probe.spawner_conversation_id,
                    cwd: meta_probe.cwd,
                    git_origin_url: meta_probe.git_origin_url,
                },
                last_activity_at,
                file_bytes,
                status,
                attribution,
            });
        }
    }

    // Ignore desktop `antigravity` duplicate summary rows with 0 physical overlap.
    for row in &options.agy_desktop_rows {
        if !physical_ids.contains(&row.conversation_id) {
            report.skipped_desktop_duplicates += 1;
        }
    }

    Ok(report)
}

#[derive(Default)]
struct ProbeFields {
    cwd: Option<String>,
    git_origin_url: Option<String>,
    parent_conversation_id: Option<String>,
    spawner_conversation_id: Option<String>,
}

fn probe_claude_jsonl(path: &Path) -> ProbeFields {
    let mut out = ProbeFields::default();
    let Ok(file) = File::open(path) else {
        return out;
    };
    let reader = BufReader::new(file.take(128 * 1024));
    for line in reader.lines().take(32).map_while(Result::ok) {
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if out.cwd.is_none() {
            out.cwd = value
                .get("cwd")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
        }
        if out.git_origin_url.is_none() {
            out.git_origin_url = value
                .get("git_origin_url")
                .or_else(|| value.get("gitOriginUrl"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
        }
        if out.cwd.is_some() && out.git_origin_url.is_some() {
            break;
        }
    }
    out
}

fn probe_codex_header(path: &Path, compressed_zstd: bool) -> ProbeFields {
    let mut out = ProbeFields::default();
    let Ok(file) = File::open(path) else {
        return out;
    };
    let mut first_line = String::new();
    if compressed_zstd {
        let Ok(decoder) = zstd::stream::read::Decoder::new(file) else {
            return out;
        };
        let mut reader = BufReader::new(decoder.take(128 * 1024));
        if reader.read_line(&mut first_line).is_err() {
            return out;
        }
    } else {
        let mut reader = BufReader::new(file.take(128 * 1024));
        if reader.read_line(&mut first_line).is_err() {
            return out;
        }
    }

    let Ok(value) = serde_json::from_str::<Value>(&first_line) else {
        return out;
    };
    if value.get("type").and_then(Value::as_str) != Some("session_meta") {
        return out;
    }
    let Some(payload) = value.get("payload") else {
        return out;
    };
    out.cwd = payload
        .get("cwd")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    out.git_origin_url = payload
        .get("git_origin_url")
        .or_else(|| payload.get("git").and_then(|g| g.get("repository_url")))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    out
}

fn probe_agy_metadata(conv_dir: &Path, transcript_path: Option<&Path>) -> ProbeFields {
    let mut out = ProbeFields::default();
    let metadata_file = conv_dir.join("metadata.json");
    if metadata_file.is_file() && !is_denied_credential_path(&metadata_file) {
        if let Ok(bytes) = fs::read(&metadata_file) {
            if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
                out.cwd = value
                    .get("cwd")
                    .or_else(|| value.get("workspace"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                out.git_origin_url = value
                    .get("git_origin_url")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                out.parent_conversation_id = value
                    .get("parent_conversation_id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                out.spawner_conversation_id = value
                    .get("spawner_conversation_id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
            }
        }
    }

    if let Some(path) = transcript_path {
        if let Ok(file) = File::open(path) {
            let reader = BufReader::new(file.take(64 * 1024));
            for line in reader.lines().take(8).map_while(Result::ok) {
                let Ok(value) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if out.cwd.is_none() {
                    out.cwd = value
                        .get("cwd")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                }
                if out.parent_conversation_id.is_none() {
                    out.parent_conversation_id = value
                        .get("parent_conversation_id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                }
                if out.spawner_conversation_id.is_none() {
                    out.spawner_conversation_id = value
                        .get("spawner_conversation_id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                }
            }
        }
    }
    out
}

fn read_dir_sorted(dir: &Path) -> Result<Vec<fs::DirEntry>, MemoryError> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| MemoryError::io("read discovery dir", e))? {
        entries.push(entry.map_err(|e| MemoryError::io("read discovery dir entry", e))?);
    }
    entries.sort_by_key(fs::DirEntry::file_name);
    Ok(entries)
}

fn file_mtime(meta: &fs::Metadata) -> DateTime<Utc> {
    meta.modified()
        .map(DateTime::<Utc>::from)
        .unwrap_or_else(|_| Utc::now())
}
