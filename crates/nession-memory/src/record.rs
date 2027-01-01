//! Canonical Memory P1 structured record schema, mandatory P0 provenance,
//! YAML-frontmatter Markdown codec, strict `<350 KiB` file cap, and fail-closed
//! secret-redaction enforcement (`SC-02`).

use std::fmt::Write as _;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::MemoryError;
use crate::identity::CanonicalConversationIdentity;
use crate::redaction::{RedactionGate, RedactionReport};

/// Current canonical P1 curated memory record schema version.
pub const MEMORY_RECORD_SCHEMA_VERSION: u32 = 1;

/// Strict hard cap for curated Markdown files on `main` (350 KiB, Blackbird limit).
///
/// Enforced strictly as `file_bytes < CURATED_FILE_MAX_BYTES`; files with
/// `>= 358_400` bytes are rejected.
pub const CURATED_FILE_MAX_BYTES: usize = 350 * 1024;

/// Recommended lower bound for curated Memory file target size (2 KiB).
pub const CURATED_FILE_TARGET_MIN_BYTES: usize = 2 * 1024;

/// Recommended upper bound for curated Memory file target size (50 KiB).
pub const CURATED_FILE_TARGET_MAX_BYTES: usize = 50 * 1024;

/// Six first-class durable Memory record kinds (`SC-02`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryKind {
    Fact,
    Preference,
    TechnicalDecision,
    DomainKnowledge,
    Concept,
    Experience,
}

impl MemoryKind {
    pub const ALL: [Self; 6] = [
        Self::Fact,
        Self::Preference,
        Self::TechnicalDecision,
        Self::DomainKnowledge,
        Self::Concept,
        Self::Experience,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fact => "fact",
            Self::Preference => "preference",
            Self::TechnicalDecision => "technical_decision",
            Self::DomainKnowledge => "domain_knowledge",
            Self::Concept => "concept",
            Self::Experience => "experience",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, MemoryError> {
        match raw.trim() {
            "fact" => Ok(Self::Fact),
            "preference" => Ok(Self::Preference),
            "technical_decision" => Ok(Self::TechnicalDecision),
            "domain_knowledge" => Ok(Self::DomainKnowledge),
            "concept" => Ok(Self::Concept),
            "experience" => Ok(Self::Experience),
            other => Err(MemoryError::Validation(format!(
                "unknown memory kind: '{other}'"
            ))),
        }
    }
}

/// Authority scope of a durable Memory record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryScope {
    Project,
    User,
    Global,
}

impl MemoryScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::User => "user",
            Self::Global => "global",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, MemoryError> {
        match raw.trim() {
            "project" => Ok(Self::Project),
            "user" => Ok(Self::User),
            "global" => Ok(Self::Global),
            other => Err(MemoryError::Validation(format!(
                "unknown memory scope: '{other}'"
            ))),
        }
    }
}

/// Lifecycle status of a versioned Memory record (`SC-03`, `SC-04`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryStatus {
    Active,
    Superseded,
    Contested,
    Retracted,
}

impl MemoryStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Superseded => "superseded",
            Self::Contested => "contested",
            Self::Retracted => "retracted",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, MemoryError> {
        match raw.trim() {
            "active" => Ok(Self::Active),
            "superseded" => Ok(Self::Superseded),
            "contested" => Ok(Self::Contested),
            "retracted" => Ok(Self::Retracted),
            other => Err(MemoryError::Validation(format!(
                "unknown memory status: '{other}'"
            ))),
        }
    }
}

/// Logical branch roles in a private Memory repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryBranch {
    Main,
    Staging,
    Archive,
}

impl MemoryBranch {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Staging => "staging",
            Self::Archive => "archive",
        }
    }
}

/// 1-indexed inclusive line range within a sealed P0 JSONL segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordRange {
    pub start_line: u64,
    pub end_line: u64,
}

impl RecordRange {
    pub fn validate(self) -> Result<(), MemoryError> {
        if self.start_line == 0 {
            return Err(MemoryError::Validation(
                "provenance record_range.start_line must be >= 1".into(),
            ));
        }
        if self.end_line < self.start_line {
            return Err(MemoryError::Validation(
                "provenance record_range.end_line must be >= start_line".into(),
            ));
        }
        Ok(())
    }
}

fn default_source_generation() -> u64 {
    1
}

/// Mandatory source provenance entry anchored to a sealed P0 segment (`SC-02`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryProvenance {
    pub conversation_identity: CanonicalConversationIdentity,
    #[serde(default = "default_source_generation")]
    pub source_generation: u64,
    pub segment_seq: u32,
    pub record_range: RecordRange,
    pub source_sha256: String,
    pub extracted_at: DateTime<Utc>,
    pub extractor_version: String,
    pub confidence: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub month: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shard_name: Option<String>,
}

impl MemoryProvenance {
    pub fn validate(&self) -> Result<(), MemoryError> {
        let _ = CanonicalConversationIdentity::new(
            &self.conversation_identity.provider_id,
            &self.conversation_identity.storage_scope_id,
            &self.conversation_identity.conversation_id,
        )?;
        if self.source_generation == 0 {
            return Err(MemoryError::Validation(
                "provenance source_generation must be >= 1".into(),
            ));
        }
        self.record_range.validate()?;
        if !is_lowercase_sha256_hex(&self.source_sha256) {
            return Err(MemoryError::Validation(
                "provenance source_sha256 must be a 64-character lowercase hex digest".into(),
            ));
        }
        if self.extractor_version.trim().is_empty() {
            return Err(MemoryError::Validation(
                "provenance extractor_version must not be empty".into(),
            ));
        }
        if !self.confidence.is_finite() || !(0.0..=1.0).contains(&self.confidence) {
            return Err(MemoryError::Validation(
                "provenance confidence must be finite and within 0.0..=1.0".into(),
            ));
        }
        if let Some(month) = self.month {
            if !(1..=12).contains(&month) {
                return Err(MemoryError::Validation(format!(
                    "provenance month must be 1..=12, got {month}"
                )));
            }
        }
        Ok(())
    }
}

/// Tombstone audit metadata stored on retracted records (`SC-04`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetractionMetadata {
    pub retracted_at: DateTime<Utc>,
    pub reason: String,
    pub retracted_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purge_scheduled_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub physical_purge_required: bool,
}

impl RetractionMetadata {
    pub fn validate(&self) -> Result<(), MemoryError> {
        if self.reason.trim().is_empty() {
            return Err(MemoryError::Validation(
                "retraction reason must not be empty".into(),
            ));
        }
        if self.retracted_by.trim().is_empty() {
            return Err(MemoryError::Validation(
                "retraction retracted_by must not be empty".into(),
            ));
        }
        Ok(())
    }
}

/// Canonical versioned, provenance-backed durable Memory record (`#5861`).
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryRecord {
    pub schema_version: u32,
    pub memory_id: String,
    pub kind: MemoryKind,
    pub scope: MemoryScope,
    pub project_id: Option<String>,
    pub claim_key: String,
    pub version: u64,
    pub supersedes: Option<String>,
    pub superseded_ids: Vec<String>,
    pub status: MemoryStatus,
    pub provenance: Vec<MemoryProvenance>,
    pub conflicts_with: Vec<String>,
    pub tags: Vec<String>,
    pub title: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub retraction: Option<RetractionMetadata>,
    pub body_md: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FrontmatterDto {
    schema_version: u32,
    memory_id: String,
    kind: MemoryKind,
    scope: MemoryScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project_id: Option<String>,
    claim_key: String,
    version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    supersedes: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    superseded_ids: Vec<String>,
    status: MemoryStatus,
    #[serde(default)]
    provenance: Vec<MemoryProvenance>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    conflicts_with: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retraction: Option<RetractionMetadata>,
}

impl MemoryRecord {
    /// Validate canonical schema invariants without imposing branch-specific rules.
    pub fn validate_schema(&self) -> Result<(), MemoryError> {
        if self.schema_version != MEMORY_RECORD_SCHEMA_VERSION {
            return Err(MemoryError::Validation(format!(
                "unsupported schema_version {}, expected {MEMORY_RECORD_SCHEMA_VERSION}",
                self.schema_version
            )));
        }
        validate_path_safe_id("memory_id", &self.memory_id)?;
        if self.claim_key.trim().is_empty() {
            return Err(MemoryError::Validation(
                "claim_key must not be empty".into(),
            ));
        }
        if self.version == 0 {
            return Err(MemoryError::Validation("version must be >= 1".into()));
        }

        match self.scope {
            MemoryScope::Project => {
                let Some(ref project_id) = self.project_id else {
                    return Err(MemoryError::Validation(
                        "project_id is required when scope is 'project'".into(),
                    ));
                };
                validate_path_safe_id("project_id", project_id)?;
            }
            MemoryScope::User => {
                if let Some(ref project_id) = self.project_id {
                    validate_path_safe_id("project_id", project_id)?;
                }
            }
            MemoryScope::Global => {
                if self.project_id.is_some() {
                    return Err(MemoryError::Validation(
                        "project_id must be omitted when scope is 'global'".into(),
                    ));
                }
            }
        }

        if let Some(ref supersedes) = self.supersedes {
            validate_path_safe_id("supersedes", supersedes)?;
            if supersedes == &self.memory_id {
                return Err(MemoryError::Validation(
                    "memory record cannot supersede itself".into(),
                ));
            }
        }
        for sup_id in &self.superseded_ids {
            validate_path_safe_id("superseded_ids entry", sup_id)?;
            if sup_id == &self.memory_id {
                return Err(MemoryError::Validation(
                    "superseded_ids cannot contain memory_id itself".into(),
                ));
            }
        }

        for conflict_id in &self.conflicts_with {
            validate_path_safe_id("conflicts_with entry", conflict_id)?;
            if conflict_id == &self.memory_id {
                return Err(MemoryError::Validation(
                    "conflicts_with cannot reference memory_id itself".into(),
                ));
            }
        }
        if self.status == MemoryStatus::Contested && self.conflicts_with.is_empty() {
            return Err(MemoryError::Validation(
                "contested record must declare at least one conflicts_with entry".into(),
            ));
        }

        match self.status {
            MemoryStatus::Retracted => {
                let Some(ref retraction) = self.retraction else {
                    return Err(MemoryError::Validation(
                        "retracted record must include retraction tombstone metadata".into(),
                    ));
                };
                retraction.validate()?;
            }
            MemoryStatus::Active | MemoryStatus::Superseded | MemoryStatus::Contested => {
                if self.retraction.is_some() {
                    return Err(MemoryError::Validation(
                        "non-retracted record must not include retraction metadata".into(),
                    ));
                }
                if self.body_md.trim().is_empty() {
                    return Err(MemoryError::Validation(
                        "body_md must not be empty for non-retracted records".into(),
                    ));
                }
            }
        }

        for prov in &self.provenance {
            prov.validate()?;
        }

        Ok(())
    }

    /// Return a deterministically redacted copy of text fields using P0's
    /// fail-closed [`RedactionGate`]. Fails closed on redactor errors or
    /// residual secret matches.
    pub fn sanitize_for_storage(
        &self,
        gate: &RedactionGate,
    ) -> Result<(Self, RedactionReport), MemoryError> {
        let mut sanitized = self.clone();
        let mut total = RedactionReport::default();

        let body_res = gate.sanitize_segment(sanitized.body_md.as_bytes())?;
        sanitized.body_md = String::from_utf8(body_res.bytes).map_err(|_| {
            MemoryError::FailClosedRedactorError {
                reason: "redacted body_md is not valid UTF-8".into(),
            }
        })?;
        merge_redaction_report(&mut total, &body_res.report);

        if let Some(title) = sanitized.title.take() {
            let res = gate.sanitize_segment(title.as_bytes())?;
            sanitized.title = Some(String::from_utf8(res.bytes).map_err(|_| {
                MemoryError::FailClosedRedactorError {
                    reason: "redacted title is not valid UTF-8".into(),
                }
            })?);
            merge_redaction_report(&mut total, &res.report);
        }

        let claim_res = gate.sanitize_segment(sanitized.claim_key.as_bytes())?;
        sanitized.claim_key = String::from_utf8(claim_res.bytes).map_err(|_| {
            MemoryError::FailClosedRedactorError {
                reason: "redacted claim_key is not valid UTF-8".into(),
            }
        })?;
        merge_redaction_report(&mut total, &claim_res.report);

        let mut next_tags = Vec::with_capacity(sanitized.tags.len());
        for tag in sanitized.tags {
            let res = gate.sanitize_segment(tag.as_bytes())?;
            next_tags.push(String::from_utf8(res.bytes).map_err(|_| {
                MemoryError::FailClosedRedactorError {
                    reason: "redacted tag is not valid UTF-8".into(),
                }
            })?);
            merge_redaction_report(&mut total, &res.report);
        }
        sanitized.tags = next_tags;

        if let Some(ref mut retraction) = sanitized.retraction {
            let res = gate.sanitize_segment(retraction.reason.as_bytes())?;
            retraction.reason =
                String::from_utf8(res.bytes).map_err(|_| MemoryError::FailClosedRedactorError {
                    reason: "redacted retraction reason is not valid UTF-8".into(),
                })?;
            merge_redaction_report(&mut total, &res.report);
        }

        Ok((sanitized, total))
    }

    /// Validate schema, branch provenance rules, strict `<350 KiB` cap on `main`,
    /// and fail-closed absence of unredacted secret material before rendering
    /// the deterministic Markdown + YAML-frontmatter representation.
    pub fn render_and_validate_for_branch(
        &self,
        branch: MemoryBranch,
        gate: &RedactionGate,
    ) -> Result<String, MemoryError> {
        self.validate_schema()?;

        if branch == MemoryBranch::Main && self.provenance.is_empty() {
            return Err(MemoryError::Validation(
                "ungrounded record: provenance[] must not be empty for main".into(),
            ));
        }

        let rendered = self.to_markdown_frontmatter()?;
        if branch == MemoryBranch::Main && rendered.len() >= CURATED_FILE_MAX_BYTES {
            return Err(MemoryError::CuratedFileTooLarge {
                actual_bytes: rendered.len(),
                max_bytes: CURATED_FILE_MAX_BYTES,
                path: self.relative_path(branch)?,
            });
        }

        let scanned = gate.sanitize_segment(rendered.as_bytes())?;
        if scanned.report.total_redactions > 0 {
            return Err(MemoryError::RedactionBlocked {
                reason: "unredacted secret material rejected before memory branch write".into(),
            });
        }

        Ok(rendered)
    }

    /// Deterministic repository-relative file path for this record on `branch`.
    pub fn relative_path(&self, branch: MemoryBranch) -> Result<String, MemoryError> {
        validate_path_safe_id("memory_id", &self.memory_id)?;
        let scope_dir = match self.scope {
            MemoryScope::Project => {
                let project_id = self.project_id.as_deref().ok_or_else(|| {
                    MemoryError::Validation("project_id missing for project-scoped record".into())
                })?;
                validate_path_safe_id("project_id", project_id)?;
                format!("project/{project_id}")
            }
            MemoryScope::User => "user".to_string(),
            MemoryScope::Global => "global".to_string(),
        };
        let path = match branch {
            MemoryBranch::Main => {
                format!(
                    "memory/{}/{scope_dir}/{}.md",
                    self.kind.as_str(),
                    self.memory_id
                )
            }
            MemoryBranch::Staging => {
                format!(
                    "staging/{}/{scope_dir}/{}.md",
                    self.kind.as_str(),
                    self.memory_id
                )
            }
            MemoryBranch::Archive => {
                format!(
                    "archive/{}/{scope_dir}/{}-v{}.md",
                    self.kind.as_str(),
                    self.memory_id,
                    self.version
                )
            }
        };
        Ok(path)
    }

    /// Serialize this record deterministically as YAML-frontmatter Markdown.
    pub fn to_markdown_frontmatter(&self) -> Result<String, MemoryError> {
        let dto = FrontmatterDto {
            schema_version: self.schema_version,
            memory_id: self.memory_id.clone(),
            kind: self.kind,
            scope: self.scope,
            project_id: self.project_id.clone(),
            claim_key: self.claim_key.clone(),
            version: self.version,
            supersedes: self.supersedes.clone(),
            superseded_ids: self.superseded_ids.clone(),
            status: self.status,
            provenance: self.provenance.clone(),
            conflicts_with: self.conflicts_with.clone(),
            tags: self.tags.clone(),
            title: self.title.clone(),
            created_at: self.created_at,
            updated_at: self.updated_at,
            retraction: self.retraction.clone(),
        };

        let mut out = String::from("---\n");
        let _ = writeln!(out, "schema_version: {}", dto.schema_version);
        let _ = writeln!(out, "memory_id: {}", yaml_quote(&dto.memory_id)?);
        let _ = writeln!(out, "kind: {}", dto.kind.as_str());
        let _ = writeln!(out, "scope: {}", dto.scope.as_str());
        if let Some(ref project_id) = dto.project_id {
            let _ = writeln!(out, "project_id: {}", yaml_quote(project_id)?);
        }
        let _ = writeln!(out, "claim_key: {}", yaml_quote(&dto.claim_key)?);
        let _ = writeln!(out, "version: {}", dto.version);
        if let Some(ref supersedes) = dto.supersedes {
            let _ = writeln!(out, "supersedes: {}", yaml_quote(supersedes)?);
        }
        write_string_list(&mut out, "superseded_ids", &dto.superseded_ids)?;
        let _ = writeln!(out, "status: {}", dto.status.as_str());
        write_provenance_list(&mut out, &dto.provenance)?;
        write_string_list(&mut out, "conflicts_with", &dto.conflicts_with)?;
        write_string_list(&mut out, "tags", &dto.tags)?;
        if let Some(ref title) = dto.title {
            let _ = writeln!(out, "title: {}", yaml_quote(title)?);
        }
        let _ = writeln!(
            out,
            "created_at: {}",
            yaml_quote(&dto.created_at.to_rfc3339())?
        );
        let _ = writeln!(
            out,
            "updated_at: {}",
            yaml_quote(&dto.updated_at.to_rfc3339())?
        );
        if let Some(ref retraction) = dto.retraction {
            out.push_str("retraction:\n");
            let _ = writeln!(
                out,
                "  retracted_at: {}",
                yaml_quote(&retraction.retracted_at.to_rfc3339())?
            );
            let _ = writeln!(out, "  reason: {}", yaml_quote(&retraction.reason)?);
            let _ = writeln!(
                out,
                "  retracted_by: {}",
                yaml_quote(&retraction.retracted_by)?
            );
            if let Some(purge_at) = retraction.purge_scheduled_at {
                let _ = writeln!(
                    out,
                    "  purge_scheduled_at: {}",
                    yaml_quote(&purge_at.to_rfc3339())?
                );
            }
            let _ = writeln!(
                out,
                "  physical_purge_required: {}",
                retraction.physical_purge_required
            );
        }
        out.push_str("---\n");
        out.push_str(&self.body_md);
        Ok(out)
    }

    /// Parse a YAML-frontmatter Markdown document into a [`MemoryRecord`].
    ///
    /// Splits strictly on the opening `---\n` and the first subsequent `\n---`
    /// delimiter so horizontal rules (`---`) inside `body_md` are preserved.
    pub fn from_markdown_frontmatter(input: &str) -> Result<Self, MemoryError> {
        let rest = input.strip_prefix("---\n").ok_or_else(|| {
            MemoryError::Validation("memory file must start with YAML frontmatter '---\\n'".into())
        })?;

        let (yaml_text, body_md) = if let Some(after_empty) = rest.strip_prefix("---\n") {
            ("", after_empty)
        } else if let Some(pos) = rest.find("\n---\n") {
            let yaml = rest.get(..pos).unwrap_or("");
            let body = rest.get(pos + 5..).unwrap_or("");
            (yaml, body)
        } else if let Some(yaml) = rest.strip_suffix("\n---") {
            (yaml, "")
        } else {
            return Err(MemoryError::Validation(
                "memory file missing closing YAML frontmatter delimiter '---'".into(),
            ));
        };

        let value = parse_yaml_subset(yaml_text)?;
        let dto: FrontmatterDto = serde_json::from_value(value).map_err(|e| {
            MemoryError::Validation(format!("invalid memory frontmatter schema: {e}"))
        })?;

        Ok(Self {
            schema_version: dto.schema_version,
            memory_id: dto.memory_id,
            kind: dto.kind,
            scope: dto.scope,
            project_id: dto.project_id,
            claim_key: dto.claim_key,
            version: dto.version,
            supersedes: dto.supersedes,
            superseded_ids: dto.superseded_ids,
            status: dto.status,
            provenance: dto.provenance,
            conflicts_with: dto.conflicts_with,
            tags: dto.tags,
            title: dto.title,
            created_at: dto.created_at,
            updated_at: dto.updated_at,
            retraction: dto.retraction,
            body_md: body_md.to_string(),
        })
    }
}

/// Validate a path-safe identifier (no empty strings, slashes, NULs, or `..`).
pub(crate) fn validate_path_safe_id(label: &str, value: &str) -> Result<(), MemoryError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(MemoryError::Validation(format!(
            "{label} must not be empty"
        )));
    }
    if trimmed == "." || trimmed == ".." || trimmed.contains("..") {
        return Err(MemoryError::Validation(format!(
            "{label} must not contain traversal segments"
        )));
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains('\0') {
        return Err(MemoryError::Validation(format!(
            "{label} must not contain path separators or NUL bytes"
        )));
    }
    Ok(())
}

/// Returns true iff `value` is a 64-character lowercase hexadecimal SHA-256 digest.
pub(crate) fn is_lowercase_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn merge_redaction_report(target: &mut RedactionReport, delta: &RedactionReport) {
    target.total_redactions = target
        .total_redactions
        .saturating_add(delta.total_redactions);
    for (k, v) in &delta.counts_by_kind {
        *target.counts_by_kind.entry(k.clone()).or_insert(0) += *v;
    }
}

fn yaml_quote(s: &str) -> Result<String, MemoryError> {
    serde_json::to_string(s)
        .map_err(|e| MemoryError::Validation(format!("failed to quote YAML string: {e}")))
}

fn write_string_list(out: &mut String, key: &str, items: &[String]) -> Result<(), MemoryError> {
    if items.is_empty() {
        let _ = writeln!(out, "{key}: []");
        return Ok(());
    }
    let _ = writeln!(out, "{key}:");
    for item in items {
        let _ = writeln!(out, "  - {}", yaml_quote(item)?);
    }
    Ok(())
}

fn write_provenance_list(out: &mut String, items: &[MemoryProvenance]) -> Result<(), MemoryError> {
    if items.is_empty() {
        out.push_str("provenance: []\n");
        return Ok(());
    }
    out.push_str("provenance:\n");
    for prov in items {
        out.push_str("  - conversation_identity:\n");
        let _ = writeln!(
            out,
            "      provider_id: {}",
            yaml_quote(&prov.conversation_identity.provider_id)?
        );
        let _ = writeln!(
            out,
            "      storage_scope_id: {}",
            yaml_quote(&prov.conversation_identity.storage_scope_id)?
        );
        let _ = writeln!(
            out,
            "      conversation_id: {}",
            yaml_quote(&prov.conversation_identity.conversation_id)?
        );
        let _ = writeln!(out, "    source_generation: {}", prov.source_generation);
        let _ = writeln!(out, "    segment_seq: {}", prov.segment_seq);
        out.push_str("    record_range:\n");
        let _ = writeln!(out, "      start_line: {}", prov.record_range.start_line);
        let _ = writeln!(out, "      end_line: {}", prov.record_range.end_line);
        let _ = writeln!(
            out,
            "    source_sha256: {}",
            yaml_quote(&prov.source_sha256)?
        );
        let _ = writeln!(
            out,
            "    extracted_at: {}",
            yaml_quote(&prov.extracted_at.to_rfc3339())?
        );
        let _ = writeln!(
            out,
            "    extractor_version: {}",
            yaml_quote(&prov.extractor_version)?
        );
        let _ = writeln!(out, "    confidence: {}", prov.confidence);
        if let Some(year) = prov.year {
            let _ = writeln!(out, "    year: {year}");
        }
        if let Some(month) = prov.month {
            let _ = writeln!(out, "    month: {month}");
        }
        if let Some(ref shard_name) = prov.shard_name {
            let _ = writeln!(out, "    shard_name: {}", yaml_quote(shard_name)?);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Minimal indentation-aware YAML 1.2 subset parser (zero extra dependencies)
// ---------------------------------------------------------------------------

struct YamlLine<'a> {
    indent: usize,
    content: &'a str,
}

fn parse_yaml_subset(input: &str) -> Result<Value, MemoryError> {
    let mut lines = Vec::new();
    for raw_line in input.lines() {
        let stripped = raw_line.trim_end_matches('\r');
        let trimmed_start = stripped.trim_start_matches(' ');
        if trimmed_start.is_empty() || trimmed_start.starts_with('#') {
            continue;
        }
        if stripped.starts_with('\t') {
            return Err(MemoryError::Validation(
                "YAML frontmatter must use spaces for indentation, not tabs".into(),
            ));
        }
        let indent = stripped.len() - trimmed_start.len();
        lines.push(YamlLine {
            indent,
            content: trimmed_start.trim_end(),
        });
    }

    if lines.is_empty() {
        return Ok(Value::Object(Map::new()));
    }

    let mut pos = 0usize;
    let first_indent = lines.first().map_or(0, |l| l.indent);
    let value = parse_yaml_mapping(&lines, &mut pos, first_indent)?;
    if pos < lines.len() {
        return Err(MemoryError::Validation(format!(
            "unexpected trailing YAML frontmatter line: '{}'",
            lines.get(pos).map_or("", |l| l.content)
        )));
    }
    Ok(value)
}

fn parse_yaml_mapping(
    lines: &[YamlLine<'_>],
    pos: &mut usize,
    expected_indent: usize,
) -> Result<Value, MemoryError> {
    let mut map = Map::new();
    while let Some(line) = lines.get(*pos) {
        if line.indent < expected_indent {
            break;
        }
        if line.indent > expected_indent {
            return Err(MemoryError::Validation(format!(
                "unexpected YAML indentation at '{}'",
                line.content
            )));
        }
        if line.content.starts_with("- ") || line.content == "-" {
            break;
        }
        let (key, rest) = split_key_value(line.content)?;
        *pos += 1;
        let value = match rest {
            Some(inline) => parse_yaml_scalar_or_inline(inline)?,
            None => match lines.get(*pos) {
                Some(next) if next.indent > expected_indent => {
                    let next_indent = next.indent;
                    if next.content.starts_with("- ") || next.content == "-" {
                        parse_yaml_sequence(lines, pos, next_indent)?
                    } else {
                        parse_yaml_mapping(lines, pos, next_indent)?
                    }
                }
                _ => Value::Null,
            },
        };
        map.insert(key, value);
    }
    Ok(Value::Object(map))
}

fn parse_yaml_sequence(
    lines: &[YamlLine<'_>],
    pos: &mut usize,
    expected_indent: usize,
) -> Result<Value, MemoryError> {
    let mut items = Vec::new();
    while let Some(line) = lines.get(*pos) {
        if line.indent < expected_indent {
            break;
        }
        if line.indent > expected_indent {
            return Err(MemoryError::Validation(format!(
                "unexpected YAML sequence indentation at '{}'",
                line.content
            )));
        }
        let after_dash = if let Some(s) = line.content.strip_prefix("- ") {
            s.trim_start()
        } else if line.content == "-" {
            ""
        } else {
            break;
        };
        *pos += 1;

        if after_dash.is_empty() {
            let item = match lines.get(*pos) {
                Some(next) if next.indent > expected_indent => {
                    let next_indent = next.indent;
                    if next.content.starts_with("- ") || next.content == "-" {
                        parse_yaml_sequence(lines, pos, next_indent)?
                    } else {
                        parse_yaml_mapping(lines, pos, next_indent)?
                    }
                }
                _ => Value::Null,
            };
            items.push(item);
            continue;
        }

        if looks_like_mapping_entry(after_dash) {
            let mut map = Map::new();
            let (first_key, first_rest) = split_key_value(after_dash)?;
            let item_indent = expected_indent + 2;
            let first_val = match first_rest {
                Some(inline) => parse_yaml_scalar_or_inline(inline)?,
                None => match lines.get(*pos) {
                    Some(next) if next.indent > item_indent => {
                        let next_indent = next.indent;
                        if next.content.starts_with("- ") || next.content == "-" {
                            parse_yaml_sequence(lines, pos, next_indent)?
                        } else {
                            parse_yaml_mapping(lines, pos, next_indent)?
                        }
                    }
                    _ => Value::Null,
                },
            };
            map.insert(first_key, first_val);

            while let Some(next) = lines.get(*pos) {
                if next.indent < item_indent {
                    break;
                }
                if next.indent == item_indent
                    && !(next.content.starts_with("- ") || next.content == "-")
                {
                    if let Value::Object(more) = parse_yaml_mapping(lines, pos, item_indent)? {
                        for (k, v) in more {
                            map.insert(k, v);
                        }
                    }
                } else {
                    break;
                }
            }
            items.push(Value::Object(map));
        } else {
            items.push(parse_yaml_scalar_or_inline(after_dash)?);
        }
    }
    Ok(Value::Array(items))
}

fn looks_like_mapping_entry(text: &str) -> bool {
    if text.starts_with('"')
        || text.starts_with('\'')
        || text.starts_with('[')
        || text.starts_with('{')
    {
        return false;
    }
    if let Some(colon_idx) = text.find(':') {
        let key = text.get(..colon_idx).unwrap_or("");
        if key.is_empty() || key.contains(' ') {
            return false;
        }
        let after = text.get(colon_idx + 1..).unwrap_or("");
        return after.is_empty() || after.starts_with(' ');
    }
    false
}

fn split_key_value(content: &str) -> Result<(String, Option<&str>), MemoryError> {
    let Some(colon_idx) = content.find(':') else {
        return Err(MemoryError::Validation(format!(
            "expected 'key: value' in YAML frontmatter, got '{content}'"
        )));
    };
    let raw_key = content.get(..colon_idx).unwrap_or("").trim();
    if raw_key.is_empty() {
        return Err(MemoryError::Validation(
            "YAML frontmatter key must not be empty".into(),
        ));
    }
    let after = content.get(colon_idx + 1..).unwrap_or("");
    if !after.is_empty() && !after.starts_with(' ') {
        return Err(MemoryError::Validation(format!(
            "expected space after ':' in YAML frontmatter line '{content}'"
        )));
    }
    let trimmed_val = after.trim();
    let val = if trimmed_val.is_empty() {
        None
    } else {
        Some(trimmed_val)
    };
    Ok((raw_key.to_string(), val))
}

fn parse_yaml_scalar_or_inline(raw: &str) -> Result<Value, MemoryError> {
    let s = raw.trim();
    if s == "[]" {
        return Ok(Value::Array(Vec::new()));
    }
    if s == "{}" {
        return Ok(Value::Object(Map::new()));
    }
    if s.starts_with('"') {
        let parsed: String = serde_json::from_str(s).map_err(|e| {
            MemoryError::Validation(format!("invalid double-quoted YAML string: {e}"))
        })?;
        return Ok(Value::String(parsed));
    }
    if let Some(inner) = s.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
        return Ok(Value::String(inner.replace("''", "'")));
    }
    match s {
        "null" | "~" => return Ok(Value::Null),
        "true" => return Ok(Value::Bool(true)),
        "false" => return Ok(Value::Bool(false)),
        _ => {}
    }
    if let Ok(i) = s.parse::<i64>() {
        return Ok(Value::from(i));
    }
    if let Ok(u) = s.parse::<u64>() {
        return Ok(Value::from(u));
    }
    if let Ok(f) = s.parse::<f64>() {
        if f.is_finite() {
            if let Some(num) = serde_json::Number::from_f64(f) {
                return Ok(Value::Number(num));
            }
        }
    }
    Ok(Value::String(s.to_string()))
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;
    use crate::identity::sha256_hex;

    fn sample_prov() -> Result<MemoryProvenance, MemoryError> {
        let ts = Utc
            .with_ymd_and_hms(2026, 12, 20, 12, 0, 0)
            .single()
            .ok_or_else(|| MemoryError::Validation("invalid timestamp".into()))?;
        Ok(MemoryProvenance {
            conversation_identity: CanonicalConversationIdentity::new(
                "claude-code",
                "scope-demo",
                "conv-001",
            )?,
            source_generation: 1,
            segment_seq: 0,
            record_range: RecordRange {
                start_line: 1,
                end_line: 12,
            },
            source_sha256: sha256_hex(b"synthetic segment"),
            extracted_at: ts,
            extractor_version: "p1-test-1".into(),
            confidence: 0.95,
            year: Some(2026),
            month: Some(12),
            shard_name: Some("nession-memory-raw-2026H2".into()),
        })
    }

    fn sample_record(kind: MemoryKind, body_md: &str) -> Result<MemoryRecord, MemoryError> {
        let ts = Utc
            .with_ymd_and_hms(2026, 12, 21, 9, 30, 0)
            .single()
            .ok_or_else(|| MemoryError::Validation("invalid timestamp".into()))?;
        Ok(MemoryRecord {
            schema_version: MEMORY_RECORD_SCHEMA_VERSION,
            memory_id: format!("mem-{}", kind.as_str()),
            kind,
            scope: MemoryScope::Project,
            project_id: Some("nession".into()),
            claim_key: format!("claim.{}", kind.as_str()),
            version: 1,
            supersedes: None,
            superseded_ids: Vec::new(),
            status: MemoryStatus::Active,
            provenance: vec![sample_prov()?],
            conflicts_with: Vec::new(),
            tags: vec!["memory".into(), "中文标签".into()],
            title: Some("Mixed 标题 Title".into()),
            created_at: ts,
            updated_at: ts,
            retraction: None,
            body_md: body_md.to_string(),
        })
    }

    #[test]
    fn roundtrips_all_six_kinds_with_cjk_and_markdown_hr() -> Result<(), Box<dyn std::error::Error>>
    {
        let gate = RedactionGate::new();
        let body = "English rationale\n\n---\n\n中文结论与细节：保持增量同步。\n";
        for kind in MemoryKind::ALL {
            let rec = sample_record(kind, body)?;
            let rendered = rec.render_and_validate_for_branch(MemoryBranch::Main, &gate)?;
            let parsed = MemoryRecord::from_markdown_frontmatter(&rendered)?;
            assert_eq!(parsed, rec);
        }
        Ok(())
    }

    #[test]
    fn enforces_strict_350_kib_cap_on_main() -> Result<(), Box<dyn std::error::Error>> {
        let gate = RedactionGate::new();
        let mut rec = sample_record(MemoryKind::Fact, "seed")?;
        let base_len = rec.to_markdown_frontmatter()?.len() - "seed".len();

        let exact_minus_one = "a".repeat(CURATED_FILE_MAX_BYTES - 1 - base_len);
        rec.body_md = exact_minus_one;
        let ok_rendered = rec.render_and_validate_for_branch(MemoryBranch::Main, &gate)?;
        assert_eq!(ok_rendered.len(), CURATED_FILE_MAX_BYTES - 1);

        let exact_cap = "a".repeat(CURATED_FILE_MAX_BYTES - base_len);
        rec.body_md = exact_cap;
        let err = rec.render_and_validate_for_branch(MemoryBranch::Main, &gate);
        assert!(matches!(err, Err(MemoryError::CuratedFileTooLarge { .. })));
        Ok(())
    }

    #[test]
    fn rejects_ungrounded_and_unredacted_records_from_main(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let gate = RedactionGate::new();
        let mut ungrounded = sample_record(MemoryKind::Concept, "no source")?;
        ungrounded.provenance.clear();
        assert!(matches!(
            ungrounded.render_and_validate_for_branch(MemoryBranch::Main, &gate),
            Err(MemoryError::Validation(_))
        ));

        let fake_pat = ["ghp", "_SyntheticTestToken00000000000000"].concat();
        let secret_rec = sample_record(MemoryKind::Fact, &format!("leaked {fake_pat}"))?;
        let err = secret_rec.render_and_validate_for_branch(MemoryBranch::Main, &gate);
        match err {
            Err(MemoryError::RedactionBlocked { reason }) => {
                assert!(!reason.contains(&fake_pat));
            }
            other => return Err(format!("expected RedactionBlocked, got {other:?}").into()),
        }

        let (sanitized, report) = secret_rec.sanitize_for_storage(&gate)?;
        assert!(report.total_redactions > 0);
        assert!(!sanitized.body_md.contains(&fake_pat));
        let _ = sanitized.render_and_validate_for_branch(MemoryBranch::Main, &gate)?;
        Ok(())
    }
}
