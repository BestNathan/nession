//! Curated Memory P1 branch store (`main` / `staging` / `archive`),
//! conflict & versioning state machine (`SC-03`), retraction tombstones and
//! physical purge receipts (`SC-04`), and P0 provenance anchor verification.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Datelike, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::adapter::{MemoryStorageAdapter, SegmentLocator};
use crate::error::MemoryError;
use crate::record::{
    validate_path_safe_id, MemoryBranch, MemoryKind, MemoryProvenance, MemoryRecord, MemoryScope,
    MemoryStatus, RetractionMetadata, CURATED_FILE_MAX_BYTES, MEMORY_RECORD_SCHEMA_VERSION,
};
use crate::redaction::RedactionGate;

/// Directory layout representing the three private Memory repository branches.
///
/// The public `knowledge` orphan branch is strictly forbidden here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryBranchLayout {
    pub main_dir: PathBuf,
    pub staging_dir: PathBuf,
    pub archive_dir: PathBuf,
}

impl MemoryBranchLayout {
    pub fn from_root(root: impl AsRef<Path>) -> Self {
        let base = root.as_ref();
        Self {
            main_dir: base.join("main"),
            staging_dir: base.join("staging"),
            archive_dir: base.join("archive"),
        }
    }

    pub fn dir_for(&self, branch: MemoryBranch) -> &Path {
        match branch {
            MemoryBranch::Main => &self.main_dir,
            MemoryBranch::Staging => &self.staging_dir,
            MemoryBranch::Archive => &self.archive_dir,
        }
    }

    /// Enforce strict isolation from the public Nession `knowledge` orphan branch.
    pub fn validate_isolation(&self) -> Result<(), MemoryError> {
        for (label, path) in [
            ("main_dir", &self.main_dir),
            ("staging_dir", &self.staging_dir),
            ("archive_dir", &self.archive_dir),
        ] {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if name.eq_ignore_ascii_case("knowledge") {
                    return Err(MemoryError::BranchPolicyViolation(format!(
                        "{label} must not target the isolated public 'knowledge' branch"
                    )));
                }
            }
        }
        Ok(())
    }
}

/// Outcome of promoting a validated Memory record onto `main` (`SC-03`).
#[derive(Debug, Clone, PartialEq)]
pub enum PromoteOutcome {
    Activated {
        record: MemoryRecord,
        path: PathBuf,
    },
    Unchanged {
        record: MemoryRecord,
        path: PathBuf,
    },
    Contested {
        incoming: MemoryRecord,
        conflicted_ids: Vec<String>,
        updated_records: Vec<MemoryRecord>,
        conflict_proposal_path: PathBuf,
    },
}

/// Explicit conflict resolution request creating `version + 1` (`SC-03`).
#[derive(Debug, Clone)]
pub struct ResolveConflictRequest {
    pub claim_key: String,
    pub scope: MemoryScope,
    pub project_id: Option<String>,
    pub new_memory_id: String,
    pub kind: MemoryKind,
    pub provenance: Vec<MemoryProvenance>,
    pub tags: Vec<String>,
    pub title: Option<String>,
    pub body_md: String,
    pub resolved_at: DateTime<Utc>,
}

/// Result of resolving a contested/active claim into a new active version.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolutionOutcome {
    pub resolved_record: MemoryRecord,
    pub superseded_records: Vec<MemoryRecord>,
    pub resolved_path: PathBuf,
}

/// Explicit logical retraction request creating an audit tombstone (`SC-04`).
#[derive(Debug, Clone)]
pub struct RetractRecordRequest {
    pub memory_id: String,
    pub reason: String,
    pub retracted_by: String,
    pub retracted_at: DateTime<Utc>,
    pub purge_scheduled_at: Option<DateTime<Utc>>,
    pub scrub_body: bool,
}

/// Result of logically retracting a record on `main` (`SC-04`).
#[derive(Debug, Clone, PartialEq)]
pub struct RetractionOutcome {
    pub tombstone_record: MemoryRecord,
    pub main_path: PathBuf,
    pub archive_path: PathBuf,
}

/// Audit receipt emitted when a retracted record is physically purged (`SC-04`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhysicalPurgeReceipt {
    pub memory_id: String,
    pub claim_key: String,
    pub version: u64,
    pub purged_at: DateTime<Utc>,
    pub main_file_removed: bool,
    pub staging_files_removed: usize,
    pub receipt_path: String,
}

/// Local filesystem-backed curated Memory store enforcing P1 branch invariants.
#[derive(Clone)]
pub struct CuratedMemoryStore {
    layout: MemoryBranchLayout,
    redaction_gate: RedactionGate,
}

impl CuratedMemoryStore {
    pub fn new(
        layout: MemoryBranchLayout,
        redaction_gate: RedactionGate,
    ) -> Result<Self, MemoryError> {
        layout.validate_isolation()?;
        for dir in [&layout.main_dir, &layout.staging_dir, &layout.archive_dir] {
            fs::create_dir_all(dir).map_err(|e| MemoryError::io("create memory branch dir", e))?;
        }
        Ok(Self {
            layout,
            redaction_gate,
        })
    }

    pub fn layout(&self) -> &MemoryBranchLayout {
        &self.layout
    }

    /// Stage a candidate memory record on `staging` (never returned by default queries).
    pub fn stage_candidate(&self, record: &MemoryRecord) -> Result<PathBuf, MemoryError> {
        let rendered =
            record.render_and_validate_for_branch(MemoryBranch::Staging, &self.redaction_gate)?;
        let rel = record.relative_path(MemoryBranch::Staging)?;
        let full_path = self.layout.staging_dir.join(rel);
        atomic_write_str(&full_path, &rendered)?;
        Ok(full_path)
    }

    /// Promote a record onto `main` following SC-02 validation and SC-03
    /// non-destructive conflict transitions.
    pub fn promote_to_main(
        &self,
        mut incoming: MemoryRecord,
        now: DateTime<Utc>,
    ) -> Result<PromoteOutcome, MemoryError> {
        if incoming.status != MemoryStatus::Active {
            return Err(MemoryError::BranchPolicyViolation(format!(
                "promote_to_main requires incoming status 'active', got '{}'",
                incoming.status.as_str()
            )));
        }
        if !incoming.conflicts_with.is_empty() {
            return Err(MemoryError::BranchPolicyViolation(
                "new active record promoted to main must not pre-declare conflicts_with".into(),
            ));
        }

        // Validate schema, non-empty provenance, <350 KiB cap, and fail-closed redaction.
        let initial_rendered =
            incoming.render_and_validate_for_branch(MemoryBranch::Main, &self.redaction_gate)?;

        let existing_all = self.load_branch_records(MemoryBranch::Main)?;
        if let Some(existing) = existing_all
            .iter()
            .find(|r| r.memory_id == incoming.memory_id)
        {
            let same_content = existing.claim_key == incoming.claim_key
                && existing.scope == incoming.scope
                && existing.project_id == incoming.project_id
                && existing.kind == incoming.kind
                && existing.version == incoming.version
                && existing.body_md == incoming.body_md;
            if same_content {
                let path = self
                    .layout
                    .main_dir
                    .join(existing.relative_path(MemoryBranch::Main)?);
                return Ok(PromoteOutcome::Unchanged {
                    record: existing.clone(),
                    path,
                });
            }
            return Err(MemoryError::ConflictState(format!(
                "memory_id '{}' already exists on main with different content; use a new memory_id or resolve_conflict",
                incoming.memory_id
            )));
        }

        let competing: Vec<MemoryRecord> = existing_all
            .into_iter()
            .filter(|r| {
                r.claim_key == incoming.claim_key
                    && r.scope == incoming.scope
                    && r.project_id == incoming.project_id
                    && matches!(r.status, MemoryStatus::Active | MemoryStatus::Contested)
            })
            .collect();

        if competing.is_empty() {
            let rel = incoming.relative_path(MemoryBranch::Main)?;
            let path = self.layout.main_dir.join(rel);
            atomic_write_str(&path, &initial_rendered)?;
            return Ok(PromoteOutcome::Activated {
                record: incoming,
                path,
            });
        }

        // Deterministic bidirectional conflict transition (never silently overwrite).
        let mut all_ids: BTreeSet<String> = competing.iter().map(|r| r.memory_id.clone()).collect();
        all_ids.insert(incoming.memory_id.clone());

        incoming.status = MemoryStatus::Contested;
        incoming.updated_at = now;
        incoming.conflicts_with = all_ids
            .iter()
            .filter(|id| *id != &incoming.memory_id)
            .cloned()
            .collect();

        let mut prepared_writes: Vec<(PathBuf, String)> = Vec::with_capacity(competing.len() + 1);
        let mut updated_records: Vec<MemoryRecord> = Vec::with_capacity(competing.len());

        for mut existing in competing {
            let mut peers: BTreeSet<String> = existing.conflicts_with.into_iter().collect();
            for id in &all_ids {
                if id != &existing.memory_id {
                    peers.insert(id.clone());
                }
            }
            existing.status = MemoryStatus::Contested;
            existing.updated_at = now;
            existing.conflicts_with = peers.into_iter().collect();

            let rendered = existing
                .render_and_validate_for_branch(MemoryBranch::Main, &self.redaction_gate)?;
            let path = self
                .layout
                .main_dir
                .join(existing.relative_path(MemoryBranch::Main)?);
            prepared_writes.push((path, rendered));
            updated_records.push(existing);
        }

        let incoming_rendered =
            incoming.render_and_validate_for_branch(MemoryBranch::Main, &self.redaction_gate)?;
        let incoming_path = self
            .layout
            .main_dir
            .join(incoming.relative_path(MemoryBranch::Main)?);
        prepared_writes.push((incoming_path, incoming_rendered));

        // Prepare staging conflict proposal before mutating main.
        let claim_digest = hex::encode(Sha256::digest(incoming.claim_key.as_bytes()));
        let short_digest = claim_digest.get(..12).unwrap_or("claim");
        let conflict_proposal_path = self
            .layout
            .staging_dir
            .join("conflicts")
            .join(format!("{short_digest}-{}.md", incoming.memory_id));
        let staging_rendered =
            incoming.render_and_validate_for_branch(MemoryBranch::Staging, &self.redaction_gate)?;

        for (path, content) in prepared_writes {
            atomic_write_str(&path, &content)?;
        }
        atomic_write_str(&conflict_proposal_path, &staging_rendered)?;

        let conflicted_ids = incoming.conflicts_with.clone();
        Ok(PromoteOutcome::Contested {
            incoming,
            conflicted_ids,
            updated_records,
            conflict_proposal_path,
        })
    }

    /// Explicitly resolve contested/active records sharing `(claim_key, scope, project_id)`
    /// into a new `version = max + 1` active record while marking all prior versions
    /// `superseded` and archiving snapshots (`SC-03`).
    pub fn resolve_conflict(
        &self,
        req: ResolveConflictRequest,
    ) -> Result<ResolutionOutcome, MemoryError> {
        validate_path_safe_id("new_memory_id", &req.new_memory_id)?;
        let existing_all = self.load_branch_records(MemoryBranch::Main)?;
        if existing_all
            .iter()
            .any(|r| r.memory_id == req.new_memory_id)
        {
            return Err(MemoryError::ConflictState(format!(
                "new_memory_id '{}' already exists on main",
                req.new_memory_id
            )));
        }

        let mut priors: Vec<MemoryRecord> = existing_all
            .into_iter()
            .filter(|r| {
                r.claim_key == req.claim_key
                    && r.scope == req.scope
                    && r.project_id == req.project_id
                    && matches!(r.status, MemoryStatus::Active | MemoryStatus::Contested)
            })
            .collect();

        if priors.is_empty() {
            return Err(MemoryError::ConflictState(format!(
                "no active or contested records found for claim_key '{}'",
                req.claim_key
            )));
        }

        priors.sort_by(|a, b| {
            b.version
                .cmp(&a.version)
                .then_with(|| a.memory_id.cmp(&b.memory_id))
        });
        let primary_prior = priors
            .first()
            .ok_or_else(|| MemoryError::ConflictState("missing prior claim record".into()))?;
        let next_version = priors
            .iter()
            .map(|r| r.version)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        let mut superseded_ids: Vec<String> = priors.iter().map(|r| r.memory_id.clone()).collect();
        superseded_ids.sort();
        superseded_ids.dedup();

        let resolved_record = MemoryRecord {
            schema_version: MEMORY_RECORD_SCHEMA_VERSION,
            memory_id: req.new_memory_id,
            kind: req.kind,
            scope: req.scope,
            project_id: req.project_id,
            claim_key: req.claim_key,
            version: next_version,
            supersedes: Some(primary_prior.memory_id.clone()),
            superseded_ids,
            status: MemoryStatus::Active,
            provenance: req.provenance,
            conflicts_with: Vec::new(),
            tags: req.tags,
            title: req.title,
            created_at: req.resolved_at,
            updated_at: req.resolved_at,
            retraction: None,
            body_md: req.body_md,
        };

        // Fail-closed validation of new resolved record BEFORE mutating priors.
        let resolved_rendered = resolved_record
            .render_and_validate_for_branch(MemoryBranch::Main, &self.redaction_gate)?;
        let resolved_path = self
            .layout
            .main_dir
            .join(resolved_record.relative_path(MemoryBranch::Main)?);

        let mut prepared_priors: Vec<(PathBuf, String, PathBuf, String, MemoryRecord)> =
            Vec::with_capacity(priors.len());
        for mut prior in priors {
            prior.status = MemoryStatus::Superseded;
            prior.updated_at = req.resolved_at;
            let main_rendered =
                prior.render_and_validate_for_branch(MemoryBranch::Main, &self.redaction_gate)?;
            let archive_rendered = prior
                .render_and_validate_for_branch(MemoryBranch::Archive, &self.redaction_gate)?;
            let main_path = self
                .layout
                .main_dir
                .join(prior.relative_path(MemoryBranch::Main)?);
            let archive_path = self
                .layout
                .archive_dir
                .join(prior.relative_path(MemoryBranch::Archive)?);
            prepared_priors.push((
                main_path,
                main_rendered,
                archive_path,
                archive_rendered,
                prior,
            ));
        }

        let mut superseded_records = Vec::with_capacity(prepared_priors.len());
        for (main_path, main_rendered, archive_path, archive_rendered, prior) in prepared_priors {
            atomic_write_str(&archive_path, &archive_rendered)?;
            atomic_write_str(&main_path, &main_rendered)?;
            superseded_records.push(prior);
        }
        atomic_write_str(&resolved_path, &resolved_rendered)?;

        Ok(ResolutionOutcome {
            resolved_record,
            superseded_records,
            resolved_path,
        })
    }

    /// Logically retract a record (`status: retracted`) preserving tombstone
    /// metadata on `main` and `archive` (`SC-04`).
    pub fn retract_record(
        &self,
        req: RetractRecordRequest,
    ) -> Result<RetractionOutcome, MemoryError> {
        validate_path_safe_id("memory_id", &req.memory_id)?;
        if req.reason.trim().is_empty() {
            return Err(MemoryError::Validation(
                "retraction reason must not be empty".into(),
            ));
        }
        if req.retracted_by.trim().is_empty() {
            return Err(MemoryError::Validation(
                "retraction retracted_by must not be empty".into(),
            ));
        }

        let mut record = self
            .get_record(&req.memory_id)?
            .ok_or_else(|| MemoryError::NotFound(format!("memory_id '{}'", req.memory_id)))?;
        if record.status == MemoryStatus::Retracted {
            return Err(MemoryError::ConflictState(format!(
                "memory_id '{}' is already retracted",
                req.memory_id
            )));
        }

        record.status = MemoryStatus::Retracted;
        record.updated_at = req.retracted_at;
        record.conflicts_with.clear();
        record.retraction = Some(RetractionMetadata {
            retracted_at: req.retracted_at,
            reason: req.reason,
            retracted_by: req.retracted_by.clone(),
            purge_scheduled_at: req.purge_scheduled_at,
            physical_purge_required: true,
        });
        if req.scrub_body {
            record.body_md = format!(
                "[RETRACTED at {} by {}]\n",
                req.retracted_at.to_rfc3339(),
                req.retracted_by
            );
        }

        let main_rendered =
            record.render_and_validate_for_branch(MemoryBranch::Main, &self.redaction_gate)?;
        let archive_rendered =
            record.render_and_validate_for_branch(MemoryBranch::Archive, &self.redaction_gate)?;

        let main_path = self
            .layout
            .main_dir
            .join(record.relative_path(MemoryBranch::Main)?);
        let archive_path = self
            .layout
            .archive_dir
            .join(record.relative_path(MemoryBranch::Archive)?);

        atomic_write_str(&archive_path, &archive_rendered)?;
        atomic_write_str(&main_path, &main_rendered)?;

        Ok(RetractionOutcome {
            tombstone_record: record,
            main_path,
            archive_path,
        })
    }

    /// Physically remove a retracted record file from `main` (and matching
    /// `staging` files) and write a non-sensitive purge receipt under `archive/purges/`.
    ///
    /// Fails closed if the record is not yet logically `retracted`.
    pub fn physical_purge_record(
        &self,
        memory_id: &str,
        purged_at: DateTime<Utc>,
    ) -> Result<PhysicalPurgeReceipt, MemoryError> {
        validate_path_safe_id("memory_id", memory_id)?;
        let record = self
            .get_record(memory_id)?
            .ok_or_else(|| MemoryError::NotFound(format!("memory_id '{memory_id}'")))?;
        if record.status != MemoryStatus::Retracted {
            return Err(MemoryError::ConflictState(format!(
                "cannot physically purge non-retracted memory_id '{memory_id}' (status: {})",
                record.status.as_str()
            )));
        }

        let main_rel = record.relative_path(MemoryBranch::Main)?;
        let main_path = self.layout.main_dir.join(main_rel);
        let mut main_file_removed = false;
        if main_path.is_file() {
            fs::remove_file(&main_path)
                .map_err(|e| MemoryError::io("remove purged main memory file", e))?;
            main_file_removed = true;
        }

        let mut staging_files_removed = 0usize;
        let staging_rel = record.relative_path(MemoryBranch::Staging)?;
        let staging_path = self.layout.staging_dir.join(staging_rel);
        if staging_path.is_file() {
            fs::remove_file(&staging_path)
                .map_err(|e| MemoryError::io("remove purged staging memory file", e))?;
            staging_files_removed += 1;
        }

        let receipt_rel = format!("purges/{memory_id}.json");
        let receipt_path = self.layout.archive_dir.join(&receipt_rel);
        let receipt = PhysicalPurgeReceipt {
            memory_id: record.memory_id,
            claim_key: record.claim_key,
            version: record.version,
            purged_at,
            main_file_removed,
            staging_files_removed,
            receipt_path: receipt_rel,
        };
        let bytes = serde_json::to_vec_pretty(&receipt)
            .map_err(|e| MemoryError::Storage(format!("serialize physical purge receipt: {e}")))?;
        atomic_write_bytes(&receipt_path, &bytes)?;
        Ok(receipt)
    }

    /// Deterministically load all curated Markdown records from `branch`.
    pub fn load_branch_records(
        &self,
        branch: MemoryBranch,
    ) -> Result<Vec<MemoryRecord>, MemoryError> {
        let root = self.layout.dir_for(branch);
        let files = collect_markdown_files_sorted(root)?;
        let mut records = Vec::with_capacity(files.len());
        let mut seen_ids: BTreeMap<String, String> = BTreeMap::new();

        for (rel, full_path) in files {
            let bytes =
                fs::read(&full_path).map_err(|e| MemoryError::io("read memory record file", e))?;
            if branch == MemoryBranch::Main && bytes.len() >= CURATED_FILE_MAX_BYTES {
                return Err(MemoryError::CuratedFileTooLarge {
                    actual_bytes: bytes.len(),
                    max_bytes: CURATED_FILE_MAX_BYTES,
                    path: rel,
                });
            }
            let text = String::from_utf8(bytes).map_err(|_| {
                MemoryError::Validation(format!("memory file '{rel}' is not valid UTF-8"))
            })?;
            let record = MemoryRecord::from_markdown_frontmatter(&text)?;
            record.validate_schema()?;
            if branch == MemoryBranch::Main && record.provenance.is_empty() {
                return Err(MemoryError::Validation(format!(
                    "ungrounded record on main: '{rel}' has empty provenance[]"
                )));
            }
            if branch == MemoryBranch::Main {
                if let Some(prev_rel) = seen_ids.insert(record.memory_id.clone(), rel.clone()) {
                    return Err(MemoryError::ConflictState(format!(
                        "duplicate memory_id '{}' on main: '{prev_rel}' and '{rel}'",
                        record.memory_id
                    )));
                }
            }
            records.push(record);
        }
        Ok(records)
    }

    /// Return only authoritative `active` records from `main`.
    pub fn list_active_records(&self) -> Result<Vec<MemoryRecord>, MemoryError> {
        Ok(self
            .load_branch_records(MemoryBranch::Main)?
            .into_iter()
            .filter(|r| r.status == MemoryStatus::Active)
            .collect())
    }

    /// Look up one record on `main` by exact `memory_id`.
    pub fn get_record(&self, memory_id: &str) -> Result<Option<MemoryRecord>, MemoryError> {
        Ok(self
            .load_branch_records(MemoryBranch::Main)?
            .into_iter()
            .find(|r| r.memory_id == memory_id))
    }

    /// List all logical tombstone records (`status == retracted`) currently on `main`.
    pub fn list_tombstones(&self) -> Result<Vec<MemoryRecord>, MemoryError> {
        Ok(self
            .load_branch_records(MemoryBranch::Main)?
            .into_iter()
            .filter(|r| r.status == MemoryStatus::Retracted)
            .collect())
    }
}

/// Verify every provenance anchor in `record` against a P0 [`MemoryStorageAdapter`]
/// by checking segment existence (`head_segment`) and exact `source_sha256` equality.
pub async fn verify_provenance_anchors(
    record: &MemoryRecord,
    adapter: &dyn MemoryStorageAdapter,
    fallback_year: i32,
    fallback_month: u32,
) -> Result<(), MemoryError> {
    if record.provenance.is_empty() {
        return Err(MemoryError::Validation(
            "ungrounded record: provenance[] must not be empty".into(),
        ));
    }
    for (idx, prov) in record.provenance.iter().enumerate() {
        prov.validate()?;
        let year = prov.year.unwrap_or_else(|| {
            let y = prov.extracted_at.year();
            if y > 0 {
                y
            } else {
                fallback_year
            }
        });
        let month = prov.month.unwrap_or_else(|| {
            let m = prov.extracted_at.month();
            if (1..=12).contains(&m) {
                m
            } else {
                fallback_month
            }
        });
        let locator = SegmentLocator {
            identity: prov.conversation_identity.clone(),
            source_generation: prov.source_generation,
            segment_seq: prov.segment_seq,
            year,
            month,
            expected_sha256: Some(prov.source_sha256.clone()),
        };
        let Some(head) = adapter.head_segment(&locator).await? else {
            return Err(MemoryError::Validation(format!(
                "provenance[{idx}] anchor segment missing in P0 storage for '{}'",
                prov.conversation_identity.conversation_id
            )));
        };
        if head.logical_sha256 != prov.source_sha256 {
            return Err(MemoryError::Validation(format!(
                "provenance[{idx}] source_sha256 mismatch for '{}'",
                prov.conversation_identity.conversation_id
            )));
        }
    }
    Ok(())
}

/// Recursively collect `.md` files beneath `root`, returned in deterministic
/// sorted relative-path order.
pub(crate) fn collect_markdown_files_sorted(
    root: &Path,
) -> Result<Vec<(String, PathBuf)>, MemoryError> {
    let mut out = Vec::new();
    if !root.exists() {
        return Ok(out);
    }
    walk_markdown_dir(root, root, &mut out)?;
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

fn walk_markdown_dir(
    base: &Path,
    dir: &Path,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), MemoryError> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| MemoryError::io("read memory directory", e))?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| MemoryError::io("read memory directory entry", e))?;
    entries.sort();

    for path in entries {
        if path.is_dir() {
            walk_markdown_dir(base, &path, out)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("md") {
            let rel = path
                .strip_prefix(base)
                .map_err(|_| {
                    MemoryError::Validation("failed to relativize memory file path".into())
                })?
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, path));
        }
    }
    Ok(())
}

fn atomic_write_str(path: &Path, content: &str) -> Result<(), MemoryError> {
    atomic_write_bytes(path, content.as_bytes())
}

fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> Result<(), MemoryError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| MemoryError::io("create memory parent dir", e))?;
    }
    let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4().simple()));
    fs::write(&tmp, bytes).map_err(|e| MemoryError::io("write memory temp file", e))?;
    fs::rename(&tmp, path).map_err(|e| MemoryError::io("rename memory temp file", e))?;
    Ok(())
}
