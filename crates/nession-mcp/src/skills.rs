//! First-party product Skills published over MCP (`#4579`, SEP-2640).
//!
//! A Tool is an operational interface; a **Skill is the capability's cognitive
//! entry point**. Nession MCP therefore publishes one product Skill per
//! capability owner — exactly `nession` from the core, plus at most one Skill
//! per registered capability Extension (today `nession-claude`) — and never one
//! Skill per Tool, feature, Agent, Session or project. The number of Tools a
//! provider contributes says nothing about the number of Skills it owns.
//!
//! ## Ownership
//!
//! This module owns the *package contract*: the immutable bytes of one Skill,
//! their validation, the derived manifest (frontmatter, file index, digests,
//! sizes) and the SEP-2640 wire shapes. It does not own the prose. Each owner
//! keeps its own Skill source and its own embedding site:
//!
//! * the core bundle lives in [`crate::skill_assets`] (source `skills/nession/`),
//! * the Claude bundle is owned by `nession-claude-code` and reaches the catalog
//!   through its [`crate::provider::McpToolProvider`] exactly like its Tools do.
//!
//! A contribution is a [`McpSkillContribution`]: the owner's stable identity plus
//! the **bytes it declares approved**. Everything the wire advertises —
//! frontmatter, every URI, every `sha256:` digest and byte size — is derived
//! from those bytes here, so an advertised manifest cannot drift from the
//! packaged content, and no separately maintained manifest can disagree with it.
//!
//! ## Fail-closed packaging
//!
//! [`McpSkillContribution::validate`] is the only way a bundle becomes an
//! [`McpSkillPackage`]. It rejects an unsafe or malformed bundle rather than
//! serving a partial one: a name that does not match its directory, a missing or
//! malformed frontmatter, a nested `SKILL.md`, a path that could escape the
//! package root (absolute, `..`, `\`, `%`-encoded, empty or dot segment), a
//! duplicate path, non-UTF-8 content, a non-Markdown file, more than
//! [`MAX_SKILL_FILES`] files or more than [`MAX_SKILL_BYTES`] bytes.
//!
//! Runtime reads come **only** from the registered immutable byte map. There is
//! no filesystem access, no caller-supplied path, no directory scan and no
//! alternate-owner fallback on a request path.
//!
//! ## Catalog policy
//!
//! [`compose`] turns the providers' declared bundles into one generation's
//! Skill catalog:
//!
//! * an **invalid** bundle is a rejected candidate: [`compose`] returns `Err` so
//!   the host keeps its previous valid generation — never a half-published one;
//! * **identical** bundles from several Agents (same owner, version and bytes)
//!   deduplicate to one Skill, because a Skill describes a capability, not a
//!   node;
//! * **conflicting** claims of one root (same name, different bytes) publish
//!   neither and record an explicit [`McpSkillExclusion`], while the core bundle
//!   and every Tool keep working. There is no last-writer-wins and no serving a
//!   stale package as current.
//!
//! The `sha256:` digest is an *integrity* claim: it lets a client prove the bytes
//! it read are the bytes the manifest advertised. It is not source trust or
//! execution authorization. Only registered first-party bundles are served at
//! all, and every handler stays behind the endpoint's existing authentication.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use nession_protocol::contracts::mcp::v1::{
    McpSkillAnnouncement, McpSkillPackageFile, McpSkillPackagePayload, McpSkillPackageReply,
};

use rmcp::model::{
    is_sha256_digest, sha256_digest, GetSkillResult, ListResourcesResult, ListSkillsResult,
    Resource, ResourceContents, Skill, SkillFrontmatter, SkillResource, SkillResources,
};
use serde_json::{json, Value};

/// The SEP-2640 URI scheme of a published Skill file.
const SKILL_SCHEME: &str = "skill://";

/// The name of a Skill entry point, and the only path allowed to carry it.
const SKILL_MD: &str = "SKILL.md";

/// The MIME type every packaged file is advertised and served as. First-party
/// bundles are Markdown only; no other content type is publishable.
pub const SKILL_MIME_TYPE: &str = "text/markdown";

/// The SEP-2640 ceiling on the files of one Skill.
pub const MAX_SKILL_FILES: usize = 512;

/// The SEP-2640 ceiling on the total packaged bytes of one Skill.
pub const MAX_SKILL_BYTES: u64 = 16 * 1024 * 1024;

/// The largest package the internal JSON transfer lanes can carry in one
/// message (`#4768`).
///
/// [`MAX_SKILL_BYTES`] is the validator's structural ceiling, but a transferred
/// package travels base64-encoded inside one WebSocket text message and the
/// transport refuses an incoming frame above 16 MiB. Eleven MiB of raw bytes
/// encode to ~14.7 MiB, leaving room for the envelope; a larger package is
/// outside today's transfer contract and is refused with a named diagnostic
/// instead of producing an oversized message that fails in the transport.
pub const MAX_TRANSFER_BYTES: u64 = 11 * 1024 * 1024;

/// The largest serialized message the internal transfer lanes may emit.
///
/// The transport refuses an incoming WebSocket frame above 16 MiB. The bound is
/// checked against the **actual serialized reply**, because paths, base64 and
/// JSON escaping — not only packaged bytes — make up the frame.
pub const MAX_TRANSFER_MESSAGE_BYTES: usize = 15 * 1024 * 1024;

/// The longest path one packaged file may carry.
///
/// A first-party Markdown bundle's paths are short; the cap keeps the encoded
/// transfer bounded independently of file contents.
const MAX_PATH_BYTES: usize = 1024;

/// The longest owner id or owner version an announcement may carry.
const MAX_ANNOUNCED_IDENTITY_CHARS: usize = 128;

/// The Agent Skills ceiling on a Skill name.
const MAX_NAME_CHARS: usize = 64;

/// The Agent Skills ceiling on a Skill description.
const MAX_DESCRIPTION_CHARS: usize = 1024;

/// The `#4579` routing budget for one entry point, in lines. An entry is a map,
/// not an encyclopedia: the detail belongs in the references it routes to.
pub const MAX_ENTRY_LINES: usize = 500;

/// Why a verified package does not satisfy the announcement that requested it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AnnouncementMismatch {
    /// The identity (owner, root or version) differs from the announcement.
    #[error("package identity {actual} does not match the announced {expected}")]
    Identity { expected: String, actual: String },
    /// The bytes digest to something other than the announced value.
    #[error("package digest {actual} does not match the announced {expected}")]
    Digest { expected: String, actual: String },
    /// The file count differs from the announcement.
    #[error("package has {actual} files, the announcement says {announced}")]
    FileCount { announced: u32, actual: usize },
    /// The total byte size differs from the announcement.
    #[error("package is {actual} bytes, the announcement says {announced}")]
    ByteSize { announced: u64, actual: u64 },
}

/// Why a declared bundle could not become a publishable package.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SkillPackageError {
    /// The declared root name is not a valid Agent Skills directory name.
    #[error("skill root {0:?} is not a lowercase hyphenated directory name")]
    MalformedRoot(String),
    /// The owner identity or version is unusable for binding and diagnostics.
    #[error("skill owner field `{field}` must not be empty")]
    MissingOwner { field: &'static str },
    /// A bundle with no files advertises nothing.
    #[error("skill `{root}` declares no files")]
    Empty { root: String },
    /// A path is not a safe, relative, unambiguous file under the root.
    #[error("skill `{root}` declares an unsafe path {path:?}")]
    UnsafePath { root: String, path: String },
    /// The same relative path is declared twice.
    #[error("skill `{root}` declares path {path:?} twice")]
    DuplicatePath { root: String, path: String },
    /// A nested `SKILL.md` would turn one bundle into two Skill roots.
    #[error("skill `{root}` declares a nested Skill entry point {path:?}")]
    NestedRoot { root: String, path: String },
    /// Only Markdown may be published as capability knowledge.
    #[error("skill `{root}` declares non-Markdown file {path:?}")]
    UnsupportedFile { root: String, path: String },
    /// `SKILL.md` is missing, so the bundle cannot be discovered or activated.
    #[error("skill `{root}` has no {SKILL_MD}")]
    MissingEntry { root: String },
    /// The published content is not UTF-8 text.
    #[error("skill `{root}` file {path:?} is not valid UTF-8")]
    NotText { root: String, path: String },
    /// The `SKILL.md` frontmatter block is missing, unclosed or unreadable.
    #[error("skill `{root}` has malformed frontmatter: {reason}")]
    MalformedFrontmatter { root: String, reason: String },
    /// The frontmatter name must equal the declared root name.
    #[error("skill `{root}` frontmatter declares name {name:?}")]
    NameMismatch { root: String, name: String },
    /// The bundle exceeds the file-count ceiling.
    #[error("skill `{root}` declares {count} files, the limit is {MAX_SKILL_FILES}")]
    TooManyFiles { root: String, count: usize },
    /// The bundle exceeds the byte ceiling.
    #[error("skill `{root}` declares {bytes} bytes, the limit is {MAX_SKILL_BYTES}")]
    TooLarge { root: String, bytes: u64 },
    /// The entry point exceeds the routing budget.
    #[error("skill `{root}` entry point has {lines} lines, the limit is {MAX_ENTRY_LINES}")]
    EntryTooLong { root: String, lines: usize },
    /// A reference points outside the package or at a file it does not contain.
    #[error("skill `{root}` file {from:?} references {target:?}, which is not a packaged file")]
    UnsafeReference {
        root: String,
        from: String,
        target: String,
    },
    /// A transferred package could not be decoded into declared files.
    #[error("skill `{root}` transfer is malformed: {reason}")]
    MalformedTransfer { root: String, reason: String },
}

/// One approved file of a bundle, exactly as its owner packaged it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpSkillFile {
    /// Path relative to the Skill root, e.g. `references/upgrade.md`.
    pub path: String,
    /// The exact packaged bytes.
    pub bytes: Arc<[u8]>,
}

impl McpSkillFile {
    /// One declared file from owned bytes.
    pub fn new(path: impl Into<String>, bytes: impl Into<Arc<[u8]>>) -> Self {
        Self {
            path: path.into(),
            bytes: bytes.into(),
        }
    }
}

/// What one capability owner declares it publishes as its product Skill.
///
/// `owner_id` must be the same stable identity that owner uses for its
/// contributed Tools, so a host binds one immutable package to one provider and
/// one set of Tools.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpSkillContribution {
    /// The stable capability owner, e.g. `nession` or `claude-code`.
    pub owner_id: String,
    /// The owner build version that packaged these bytes.
    pub owner_version: String,
    /// The Skill root directory name, e.g. `nession` or `nession-claude`.
    pub root_name: String,
    /// The files the owner approves for publication, in any order.
    pub approved_files: Vec<McpSkillFile>,
}

impl McpSkillContribution {
    /// A bundle from an explicit allowlist of embedded path/byte pairs.
    ///
    /// This is the packaging entry point every owner uses: the allowlist is the
    /// approval, `include_bytes!` the source, and the digest of the actual bytes
    /// the published manifest — never a hand-written file list.
    pub fn from_static(
        owner_id: impl Into<String>,
        owner_version: impl Into<String>,
        root_name: impl Into<String>,
        files: &[(&'static str, &'static [u8])],
    ) -> Self {
        Self {
            owner_id: owner_id.into(),
            owner_version: owner_version.into(),
            root_name: root_name.into(),
            approved_files: files
                .iter()
                .map(|(path, bytes)| McpSkillFile::new(*path, bytes.to_vec()))
                .collect(),
        }
    }

    /// Validate the bundle and derive its manifest from the actual bytes.
    ///
    /// An error means the *candidate* is invalid: the caller rejects the whole
    /// catalog generation and keeps its previous one, rather than publishing a
    /// bundle whose manifest cannot be trusted.
    pub fn validate(&self) -> Result<McpSkillPackage, SkillPackageError> {
        if self.owner_id.trim().is_empty() {
            return Err(SkillPackageError::MissingOwner { field: "owner_id" });
        }
        if self.owner_version.trim().is_empty() {
            return Err(SkillPackageError::MissingOwner {
                field: "owner_version",
            });
        }
        let root = self.root_name.as_str();
        if !is_skill_name(root) {
            return Err(SkillPackageError::MalformedRoot(self.root_name.clone()));
        }
        if self.approved_files.is_empty() {
            return Err(SkillPackageError::Empty {
                root: root.to_string(),
            });
        }
        if self.approved_files.len() > MAX_SKILL_FILES {
            return Err(SkillPackageError::TooManyFiles {
                root: root.to_string(),
                count: self.approved_files.len(),
            });
        }

        let mut files: BTreeMap<String, McpSkillEntry> = BTreeMap::new();
        let mut declared: BTreeSet<String> = BTreeSet::new();
        let mut total: u64 = 0;
        for file in &self.approved_files {
            let path =
                safe_relative_path(&file.path).ok_or_else(|| SkillPackageError::UnsafePath {
                    root: root.to_string(),
                    path: file.path.clone(),
                })?;
            if path != SKILL_MD && !path.ends_with(".md") {
                return Err(SkillPackageError::UnsupportedFile {
                    root: root.to_string(),
                    path,
                });
            }
            if path != SKILL_MD && path.ends_with(SKILL_MD) {
                return Err(SkillPackageError::NestedRoot {
                    root: root.to_string(),
                    path,
                });
            }
            if !declared.insert(path.clone()) {
                return Err(SkillPackageError::DuplicatePath {
                    root: root.to_string(),
                    path,
                });
            }
            total = total.saturating_add(file.bytes.len() as u64);
            if total > MAX_SKILL_BYTES {
                return Err(SkillPackageError::TooLarge {
                    root: root.to_string(),
                    bytes: total,
                });
            }
            std::str::from_utf8(&file.bytes).map_err(|_| SkillPackageError::NotText {
                root: root.to_string(),
                path: path.clone(),
            })?;
            files.insert(
                path.clone(),
                McpSkillEntry {
                    uri: format!("{SKILL_SCHEME}{root}/{path}"),
                    path,
                    digest: sha256_digest(&file.bytes),
                    size: file.bytes.len() as u64,
                    bytes: Arc::clone(&file.bytes),
                },
            );
        }

        let entry = files
            .get(SKILL_MD)
            .ok_or_else(|| SkillPackageError::MissingEntry {
                root: root.to_string(),
            })?;
        let text = std::str::from_utf8(&entry.bytes).map_err(|_| SkillPackageError::NotText {
            root: root.to_string(),
            path: SKILL_MD.to_string(),
        })?;
        let line_count = text.lines().count();
        if line_count > MAX_ENTRY_LINES {
            return Err(SkillPackageError::EntryTooLong {
                root: root.to_string(),
                lines: line_count,
            });
        }
        let frontmatter =
            parse_frontmatter(text).map_err(|reason| SkillPackageError::MalformedFrontmatter {
                root: root.to_string(),
                reason,
            })?;
        if frontmatter.name != root {
            return Err(SkillPackageError::NameMismatch {
                root: root.to_string(),
                name: frontmatter.name,
            });
        }

        // Reference closure: every local link and every backticked
        // `references/…md` route must resolve to a packaged file. A published
        // bundle that points at a file it does not contain would send a client
        // to knowledge it can never read, and a link that escapes the root would
        // make the package incomplete on its own.
        let packaged: BTreeSet<&str> = files.keys().map(String::as_str).collect();
        for (path, file) in &files {
            let text =
                std::str::from_utf8(&file.bytes).map_err(|_| SkillPackageError::NotText {
                    root: root.to_string(),
                    path: path.clone(),
                })?;
            for target in local_references(text) {
                let resolved = resolve_reference(&target).ok_or_else(|| {
                    SkillPackageError::UnsafeReference {
                        root: root.to_string(),
                        from: path.clone(),
                        target: target.clone(),
                    }
                })?;
                if !packaged.contains(resolved.as_str()) {
                    return Err(SkillPackageError::UnsafeReference {
                        root: root.to_string(),
                        from: path.clone(),
                        target,
                    });
                }
            }
        }

        Ok(McpSkillPackage {
            owner_id: self.owner_id.clone(),
            owner_version: self.owner_version.clone(),
            root_name: root.to_string(),
            entry_uri: entry.uri.clone(),
            frontmatter,
            files,
        })
    }
}

/// One packaged file, with the digest and size derived from its own bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpSkillEntry {
    /// The canonical `skill://<root>/<path>` URI of this file.
    pub uri: String,
    /// The validated path relative to the Skill root.
    pub path: String,
    /// `sha256:<64 lowercase hex>` of [`McpSkillEntry::bytes`].
    pub digest: String,
    /// The exact byte length of the packaged content.
    pub size: u64,
    /// The immutable packaged bytes.
    pub bytes: Arc<[u8]>,
}

/// A validated, immutable product Skill package.
///
/// Cloning is cheap: the bytes are shared. A host holds one per capability owner
/// inside an advertised generation, and an in-flight read keeps that generation's
/// snapshot, so a later reconfiguration cannot change the bytes behind a digest a
/// client already saw.
#[derive(Debug, Clone, PartialEq)]
pub struct McpSkillPackage {
    owner_id: String,
    owner_version: String,
    root_name: String,
    entry_uri: String,
    frontmatter: SkillFrontmatter,
    files: BTreeMap<String, McpSkillEntry>,
}

impl McpSkillPackage {
    /// The stable capability owner that packaged these bytes.
    pub fn owner_id(&self) -> &str {
        &self.owner_id
    }

    /// The owner build version that produced these bytes.
    pub fn owner_version(&self) -> &str {
        &self.owner_version
    }

    /// The Skill root directory name.
    pub fn root_name(&self) -> &str {
        &self.root_name
    }

    /// The canonical URI of the `SKILL.md` entry point.
    pub fn entry_uri(&self) -> &str {
        &self.entry_uri
    }

    /// The packaged file count, including the entry point.
    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    /// The total packaged bytes.
    pub fn byte_size(&self) -> u64 {
        self.files.values().map(|file| file.size).sum()
    }

    /// The entry point frontmatter, parsed from the packaged bytes.
    pub fn frontmatter(&self) -> &SkillFrontmatter {
        &self.frontmatter
    }

    /// Every packaged file, in deterministic path order.
    pub fn entries(&self) -> impl Iterator<Item = &McpSkillEntry> {
        self.files.values()
    }

    /// The packaged file at this exact URI, when this package serves it.
    pub fn entry(&self, uri: &str) -> Option<&McpSkillEntry> {
        self.files.values().find(|file| file.uri == uri)
    }

    /// The SEP-2640 entry this package advertises.
    ///
    /// `skills/list` and `skills/get` both answer with this one function, so the
    /// two shapes cannot disagree.
    pub fn advertised(&self) -> Skill {
        Skill::new(
            self.entry_uri.clone(),
            self.frontmatter.clone(),
            SkillResources::Files(
                self.files
                    .values()
                    .map(|file| {
                        SkillResource::new(file.uri.clone(), file.digest.clone(), file.size)
                    })
                    .collect(),
            ),
        )
    }

    /// The base Resources entries this package implies.
    pub fn resources(&self) -> Vec<Resource> {
        self.files
            .values()
            .map(|file| {
                Resource::new(file.uri.clone(), file.path.clone()).with_mime_type(SKILL_MIME_TYPE)
            })
            .collect()
    }

    /// The result of `skills/get` for this package.
    pub fn get_result(&self) -> GetSkillResult {
        GetSkillResult::new(self.advertised())
    }

    /// The `resources/read` result for one packaged URI.
    pub fn read_result(&self, uri: &str) -> Option<Vec<ResourceContents>> {
        let file = self.entry(uri)?;
        let text = std::str::from_utf8(&file.bytes).ok()?;
        Some(vec![
            ResourceContents::text(text, file.uri.clone()).with_mime_type(SKILL_MIME_TYPE)
        ])
    }

    /// Every `nession_*` Tool name the packaged knowledge mentions.
    ///
    /// The owner asserts that this set is exactly its supported inventory; the
    /// product Skill must never teach a Tool the capability does not serve.
    /// A token that continues another identifier is not a Tool reference: tmux
    /// options (`@nession_instance_id`), flags and namespaced words share the
    /// prefix without naming a Tool.
    pub fn tool_references(&self) -> Vec<String> {
        let mut names: BTreeSet<String> = BTreeSet::new();
        for file in self.files.values() {
            let Ok(text) = std::str::from_utf8(&file.bytes) else {
                continue;
            };
            let mut rest = text;
            while let Some(open) = rest.find("nession_") {
                let candidate = &rest[open..];
                let end = candidate
                    .find(|char: char| {
                        !(char.is_ascii_lowercase() || char.is_ascii_digit() || char == '_')
                    })
                    .unwrap_or(candidate.len());
                let name = &candidate[..end];
                let starts_a_token = rest[..open].chars().next_back().is_none_or(|before| {
                    !(before.is_alphanumeric() || matches!(before, '_' | '@' | '-' | '.'))
                });
                // A trailing underscore is a written wildcard (`nession_env_*`),
                // not a Tool name; it must not be asserted against the inventory.
                if starts_a_token && name.len() > "nession_".len() && !name.ends_with('_') {
                    names.insert(name.to_string());
                }
                rest = &candidate[end..];
            }
        }
        names.into_iter().collect()
    }

    /// Whether these bytes are exactly the package one announcement claims.
    ///
    /// Identity, byte digest, file count and total size must all agree. This is
    /// the one owner of that comparison: a fetcher, a Server cache and a
    /// standalone host all decide "is this the announced package?" here rather
    /// than each comparing a slightly different subset.
    pub fn satisfies(
        &self,
        announcement: &McpSkillAnnouncement,
    ) -> Result<(), AnnouncementMismatch> {
        if self.owner_id != announcement.owner_id
            || self.root_name != announcement.root_name
            || self.owner_version != announcement.owner_version
        {
            return Err(AnnouncementMismatch::Identity {
                expected: format!(
                    "{}@{} ({})",
                    announcement.root_name, announcement.owner_version, announcement.owner_id
                ),
                actual: format!(
                    "{}@{} ({})",
                    self.root_name, self.owner_version, self.owner_id
                ),
            });
        }
        let digest = self.content_digest();
        if digest != announcement.content_digest {
            return Err(AnnouncementMismatch::Digest {
                expected: announcement.content_digest.clone(),
                actual: digest,
            });
        }
        if u32::try_from(self.file_count()).unwrap_or(u32::MAX) != announcement.file_count {
            return Err(AnnouncementMismatch::FileCount {
                announced: announcement.file_count,
                actual: self.file_count(),
            });
        }
        if self.byte_size() != announcement.byte_size {
            return Err(AnnouncementMismatch::ByteSize {
                announced: announcement.byte_size,
                actual: self.byte_size(),
            });
        }
        Ok(())
    }

    /// This package as the declared bundle it came from.
    ///
    /// A host that already holds verified bytes carries them back through the
    /// one registration seam instead of inventing a second provider shape.
    pub fn to_contribution(&self) -> McpSkillContribution {
        McpSkillContribution {
            owner_id: self.owner_id.clone(),
            owner_version: self.owner_version.clone(),
            root_name: self.root_name.clone(),
            approved_files: self
                .files
                .values()
                .map(|entry| McpSkillFile::new(entry.path.clone(), entry.bytes.to_vec()))
                .collect(),
        }
    }

    /// The package as it travels between hosts (`#4768`).
    pub fn to_payload(&self) -> McpSkillPackagePayload {
        use base64::Engine as _;
        McpSkillPackagePayload {
            owner_id: self.owner_id.clone(),
            root_name: self.root_name.clone(),
            owner_version: self.owner_version.clone(),
            content_digest: self.content_digest(),
            files: self
                .files
                .values()
                .map(|entry| McpSkillPackageFile {
                    path: entry.path.clone(),
                    content_base64: base64::engine::general_purpose::STANDARD
                        .encode(entry.bytes.as_ref()),
                })
                .collect(),
        }
    }

    /// Decode a received payload into a declared bundle.
    ///
    /// Decoding proves nothing about identity or integrity; the caller validates
    /// the bundle and compares [`McpSkillPackage::content_digest`] with the
    /// identity it announced before publishing anything.
    pub fn from_payload(
        payload: &McpSkillPackagePayload,
    ) -> Result<McpSkillContribution, SkillPackageError> {
        use base64::Engine as _;
        let root = payload.root_name.clone();
        let mut files = Vec::with_capacity(payload.files.len());
        for file in &payload.files {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(file.content_base64.as_bytes())
                .map_err(|error| SkillPackageError::MalformedTransfer {
                    root: root.clone(),
                    reason: format!("{}: {error}", file.path),
                })?;
            files.push(McpSkillFile::new(file.path.clone(), bytes));
        }
        Ok(McpSkillContribution {
            owner_id: payload.owner_id.clone(),
            owner_version: payload.owner_version.clone(),
            root_name: root,
            approved_files: files,
        })
    }

    /// A digest over every packaged byte and path.
    ///
    /// A host uses it to prove that the package it holds is exactly the one an
    /// owner advertised, without transferring the package itself.
    pub fn content_digest(&self) -> String {
        let mut joined: Vec<u8> = Vec::new();
        for file in self.files.values() {
            joined.extend_from_slice(file.path.as_bytes());
            joined.push(0);
            joined.extend_from_slice(&file.bytes);
            joined.push(0);
        }
        sha256_digest(&joined)
    }
}

/// Why a declared root was not published in this generation.
///
/// A conflict is a content decision the catalog itself can see, so it is reported
/// rather than silently dropped. It never removes the core bundle or any Tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpSkillExclusion {
    /// The contested Skill root.
    pub root_name: String,
    /// The owners that claimed it, deduplicated and in order.
    pub owners: Vec<String>,
    /// The stable reason code.
    pub reason: &'static str,
}

/// The stable reason code for a contested root.
pub const EXCLUSION_REASON_CONFLICT: &str = "conflicting-claims";

/// One generation's published Skills.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct McpSkillCatalog {
    packages: Vec<McpSkillPackage>,
    exclusions: Vec<McpSkillExclusion>,
}

impl McpSkillCatalog {
    /// A catalog with no Skills, which advertises no Skills extension.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Whether the endpoint may advertise the Skills extension at all.
    pub fn is_empty(&self) -> bool {
        self.packages.is_empty()
    }

    /// The number of published Skills.
    pub fn len(&self) -> usize {
        self.packages.len()
    }

    /// Every published package, in deterministic entry-URI order.
    pub fn packages(&self) -> &[McpSkillPackage] {
        &self.packages
    }

    /// The roots that were declared but not published, and why.
    pub fn exclusions(&self) -> &[McpSkillExclusion] {
        &self.exclusions
    }

    /// The published package with this root name.
    pub fn package(&self, root_name: &str) -> Option<&McpSkillPackage> {
        self.packages
            .iter()
            .find(|package| package.root_name() == root_name)
    }

    /// The package that serves this exact URI.
    pub fn package_for_uri(&self, uri: &str) -> Option<&McpSkillPackage> {
        self.packages
            .iter()
            .find(|package| package.entry(uri).is_some())
    }

    /// One page of `skills/list`, plus the cursor to the next page.
    ///
    /// Pages are slices of one deterministic order, so an arbitrarily small page
    /// size enumerates every Skill with no duplicate and no omission.
    pub fn skill_page(
        &self,
        revision: u64,
        cursor: Option<&str>,
        page_size: usize,
    ) -> Result<ListSkillsResult, SkillCursorError> {
        let page_size = page_size.max(1);
        let start = resolve_cursor(cursor, revision)?;
        let window: Vec<Skill> = self
            .packages
            .iter()
            .skip(start)
            .take(page_size)
            .map(McpSkillPackage::advertised)
            .collect();
        let mut result = ListSkillsResult::with_all_items(window);
        if start + page_size < self.packages.len() {
            result.next_cursor = Some(encode_cursor(revision, start + page_size));
        }
        Ok(result)
    }

    /// One page of the base `resources/list` obligation this endpoint takes on
    /// when it publishes Skills, plus the cursor to the next page.
    pub fn resource_page(
        &self,
        revision: u64,
        cursor: Option<&str>,
        page_size: usize,
    ) -> Result<ListResourcesResult, SkillCursorError> {
        self.resource_page_with(revision, cursor, page_size, true, Vec::new())
    }

    pub(crate) fn resource_page_with(
        &self,
        revision: u64,
        cursor: Option<&str>,
        page_size: usize,
        include_skills: bool,
        mut additional: Vec<Resource>,
    ) -> Result<ListResourcesResult, SkillCursorError> {
        let page_size = page_size.max(1);
        let start = resolve_cursor(cursor, revision)?;
        if include_skills {
            additional.extend(self.packages.iter().flat_map(McpSkillPackage::resources));
        }
        let all = additional;
        let window: Vec<Resource> = all.iter().skip(start).take(page_size).cloned().collect();
        let mut result = ListResourcesResult::with_all_items(window);
        if start + page_size < all.len() {
            result.next_cursor = Some(encode_cursor(revision, start + page_size));
        }
        Ok(result)
    }

    /// The `_meta` payload that makes a non-publication observable, or `None`
    /// when every declared bundle was published.
    pub fn exclusion_meta(&self) -> Option<Value> {
        if self.exclusions.is_empty() {
            return None;
        }
        Some(Value::Array(
            self.exclusions
                .iter()
                .map(|exclusion| {
                    json!({
                        "root": exclusion.root_name,
                        "owners": exclusion.owners,
                        "reason": exclusion.reason,
                    })
                })
                .collect(),
        ))
    }
}

/// A cursor that does not belong to the generation being read.
///
/// A page must never mix two catalog generations, so a cursor issued by an older
/// one is refused rather than silently skipping or repeating entries.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SkillCursorError {
    /// The cursor is not a well-formed offset for any generation.
    #[error("malformed pagination cursor {0:?}")]
    Malformed(String),
    /// The cursor came from generation `issued`, but this catalog is generation
    /// `current`; the client restarts the enumeration from the beginning.
    #[error(
        "pagination cursor is from catalog revision {issued}, the current revision is {current}; \
         restart the listing without a cursor"
    )]
    Stale {
        /// The revision the cursor was issued for.
        issued: u64,
        /// The revision being read now.
        current: u64,
    },
}

/// An opaque `{revision}:{offset}` cursor.
fn encode_cursor(revision: u64, offset: usize) -> String {
    format!("{revision}:{offset}")
}

/// Resolve a cursor against the generation being read.
fn resolve_cursor(cursor: Option<&str>, revision: u64) -> Result<usize, SkillCursorError> {
    let Some(raw) = cursor
        .map(str::trim)
        .filter(|value: &&str| !value.is_empty())
    else {
        return Ok(0);
    };
    let Some((issued, offset)) = raw.split_once(':') else {
        return Err(SkillCursorError::Malformed(raw.to_string()));
    };
    let issued: u64 = issued
        .parse()
        .map_err(|_| SkillCursorError::Malformed(raw.to_string()))?;
    let offset: usize = offset
        .parse()
        .map_err(|_| SkillCursorError::Malformed(raw.to_string()))?;
    if issued != revision {
        return Err(SkillCursorError::Stale {
            issued,
            current: revision,
        });
    }
    Ok(offset)
}

/// Bind declared bundles to one generation's published catalog.
///
/// Every bundle is validated first, so an invalid candidate is reported before
/// any root is bound and the caller keeps its previous generation. Identical
/// bundles collapse to one package; a contested root publishes nothing and
/// carries an explicit [`McpSkillExclusion`].
pub fn compose(
    contributions: &[McpSkillContribution],
) -> Result<McpSkillCatalog, SkillPackageError> {
    // Validate everything first, then order by a key derived from the packages
    // themselves. The outcome therefore never depends on the order the host
    // happened to enumerate its providers in, and two same-named bundles with
    // different bytes still have a defined first and second.
    let mut ordered: Vec<McpSkillPackage> = contributions
        .iter()
        .map(McpSkillContribution::validate)
        .collect::<Result<_, _>>()?;
    ordered.sort_by(|left, right| {
        (
            left.root_name(),
            left.owner_id(),
            left.owner_version(),
            left.content_digest(),
        )
            .cmp(&(
                right.root_name(),
                right.owner_id(),
                right.owner_version(),
                right.content_digest(),
            ))
    });

    let mut packages: BTreeMap<String, McpSkillPackage> = BTreeMap::new();
    let mut owners: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut conflicted: BTreeSet<String> = BTreeSet::new();

    for package in ordered {
        let root = package.root_name().to_string();
        owners
            .entry(root.clone())
            .or_default()
            .push(package.owner_id().to_string());
        if conflicted.contains(&root) {
            continue;
        }
        match packages.get(&root) {
            // The same capability from another node: one Skill, not one per Agent.
            Some(existing) if *existing == package => {}
            Some(_) => {
                // Two different packages claim one root. Publishing either would
                // be last-writer-wins, so neither is published.
                packages.remove(&root);
                conflicted.insert(root);
            }
            None => {
                packages.insert(root, package);
            }
        }
    }

    let mut catalog = McpSkillCatalog {
        packages: packages
            .into_values()
            .map(|package| (package.entry_uri().to_string(), package))
            .collect::<BTreeMap<_, _>>()
            .into_values()
            .collect(),
        exclusions: conflicted
            .into_iter()
            .map(|root| {
                let mut claimants = owners.get(&root).cloned().unwrap_or_default();
                claimants.sort();
                claimants.dedup();
                McpSkillExclusion {
                    root_name: root,
                    owners: claimants,
                    reason: EXCLUSION_REASON_CONFLICT,
                }
            })
            .collect(),
    };
    catalog
        .exclusions
        .sort_by(|left, right| left.root_name.cmp(&right.root_name));
    Ok(catalog)
}

/// Whether `name` is a valid Agent Skills directory name.
fn is_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_CHARS
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
        && name
            .chars()
            .all(|char| char.is_ascii_lowercase() || char.is_ascii_digit() || char == '-')
}

/// Whether an announcement can be a legitimate Skill claim (`#4768`).
///
/// An announcement is untrusted manifest input: an Agent can send any strings.
/// Before the Server asks anyone for bytes — or echoes the values into a
/// request — the identity, digest and shape must be usable, and the core
/// bundle must not be contestable: it is baseline knowledge, not a package an
/// Agent can claim.
pub fn valid_announcement(announcement: &McpSkillAnnouncement) -> Result<(), String> {
    if !is_skill_name(&announcement.root_name) {
        return Err(format!(
            "`{}` is not a valid Skill root name",
            announcement.root_name
        ));
    }
    if announcement.owner_id.is_empty()
        || announcement.owner_id.len() > MAX_ANNOUNCED_IDENTITY_CHARS
    {
        return Err("the owner id is empty or too long".to_string());
    }
    if announcement.owner_version.is_empty()
        || announcement.owner_version.len() > MAX_ANNOUNCED_IDENTITY_CHARS
    {
        return Err("the owner version is empty or too long".to_string());
    }
    if !is_valid_digest(&announcement.content_digest) {
        return Err(format!(
            "`{}` is not a sha256 content digest",
            announcement.content_digest
        ));
    }
    if announcement.file_count as usize > MAX_SKILL_FILES {
        return Err(format!(
            "{} files is above the {MAX_SKILL_FILES} file limit",
            announcement.file_count
        ));
    }
    if announcement.byte_size > MAX_SKILL_BYTES {
        return Err(format!(
            "{} bytes is above the {MAX_SKILL_BYTES} byte limit",
            announcement.byte_size
        ));
    }
    if announcement.root_name == crate::skill_assets::CORE_SKILL_ROOT
        || announcement.owner_id == crate::skill_assets::CORE_SKILL_OWNER
    {
        return Err("the core bundle is baseline knowledge, not a transferable claim".to_string());
    }
    Ok(())
}

/// A package reply bounded to what one internal transfer message can carry.
///
/// The size is measured on the serialized reply — the exact bytes the lane
/// emits — so an oversized envelope becomes a named refusal instead of a frame
/// the peer's transport tears the connection down over.
pub fn bounded_transfer_reply(reply: McpSkillPackageReply) -> McpSkillPackageReply {
    bounded_transfer_reply_within(reply, MAX_TRANSFER_MESSAGE_BYTES)
}

fn bounded_transfer_reply_within(
    reply: McpSkillPackageReply,
    max_bytes: usize,
) -> McpSkillPackageReply {
    match serde_json::to_vec(&reply) {
        Ok(bytes) if bytes.len() <= max_bytes => reply,
        Ok(bytes) => McpSkillPackageReply::failure(
            "unavailable",
            format!(
                "the package reply is {} bytes, above the {max_bytes} byte internal message bound",
                bytes.len()
            ),
        ),
        Err(_) => {
            McpSkillPackageReply::failure("backend", "the package reply could not be serialized")
        }
    }
}

/// Normalize and check a declared path, or `None` when it is unsafe.
///
/// Encoded or ambiguous spellings are rejected rather than resolved: a published
/// URI must have exactly one spelling, so `%`, `\`, spaces and non-ASCII bytes
/// have no place in a packaged path.
fn safe_relative_path(path: &str) -> Option<String> {
    if path.is_empty()
        || path.len() > MAX_PATH_BYTES
        || path.starts_with('/')
        || path.ends_with('/')
        || path.contains("//")
        || path.contains('\\')
        || path.contains(':')
        || path.contains('%')
        || path.contains('.')
            && path
                .split('/')
                .any(|segment| segment.starts_with('.') || segment.contains(".."))
    {
        return None;
    }
    let segments: Vec<&str> = path.split('/').collect();
    if segments.iter().any(|segment| {
        !segment
            .chars()
            .all(|char| char.is_ascii_alphanumeric() || matches!(char, '-' | '_' | '.'))
    }) {
        return None;
    }
    // A bundle is an entry point plus its references; a bare name is still the
    // entry point, so one segment is the minimum legal path.
    (!segments.is_empty()).then(|| segments.join("/"))
}

/// Parse the YAML frontmatter block of a `SKILL.md`.
///
/// This is deliberately the narrow subset the Agent Skills specification puts on
/// a first-party bundle: top-level `key: value` scalars and one-level block
/// sequences. Anything richer is a hard error, because the parsed name and
/// description are what the wire advertises and what a client activates on.
fn parse_frontmatter(text: &str) -> Result<SkillFrontmatter, String> {
    let normalized = text.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.lines().collect();
    if lines.first() != Some(&"---") {
        return Err("the file does not open with a `---` delimiter".to_string());
    }
    let Some(close) = lines
        .iter()
        .skip(1)
        .position(|line| line.trim_end() == "---")
    else {
        return Err("the frontmatter block is not closed by a `---` line".to_string());
    };
    let block: Vec<&str> = lines.iter().skip(1).take(close).copied().collect();

    let mut name: Option<String> = None;
    let mut description: Option<String> = None;
    let mut extra: Vec<(String, Value)> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();

    let mut index = 0;
    while let Some(&line) = block.get(index) {
        index += 1;
        if line.trim().is_empty() {
            continue;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            return Err(format!(
                "indented frontmatter line {line:?} is not supported"
            ));
        }
        let (key, value) = line
            .split_once(':')
            .ok_or_else(|| format!("frontmatter line {line:?} is not a `key: value` pair"))?;
        let key = key.trim();
        if key.is_empty()
            || !key
                .chars()
                .all(|char| char.is_ascii_alphanumeric() || matches!(char, '_' | '-'))
        {
            return Err(format!("frontmatter key {key:?} is not a plain identifier"));
        }
        if !seen.insert(key.to_string()) {
            return Err(format!("frontmatter key {key:?} appears twice"));
        }
        let value = value.trim();
        if value.is_empty() {
            let mut items: Vec<Value> = Vec::new();
            while let Some(item) = block.get(index).and_then(|line| line.strip_prefix("  - ")) {
                items.push(Value::String(unquote(item.trim())));
                index += 1;
            }
            if items.is_empty() {
                return Err(format!("frontmatter key {key:?} has no value"));
            }
            if key == "name" || key == "description" {
                return Err(format!("frontmatter key {key:?} must be a single line"));
            }
            extra.push((key.to_string(), Value::Array(items)));
            continue;
        }
        let parsed = unquote(value);
        match key {
            "name" => name = Some(parsed),
            "description" => description = Some(parsed),
            other => extra.push((other.to_string(), Value::String(parsed))),
        }
    }

    let name = name.ok_or_else(|| "frontmatter has no `name`".to_string())?;
    let description = description.ok_or_else(|| "frontmatter has no `description`".to_string())?;
    if !is_skill_name(&name) {
        return Err(format!(
            "frontmatter name {name:?} is not a valid Skill name"
        ));
    }
    if description.is_empty() {
        return Err("frontmatter `description` is empty".to_string());
    }
    if description.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err(format!(
            "frontmatter `description` is {} characters, the limit is {MAX_DESCRIPTION_CHARS}",
            description.chars().count()
        ));
    }
    let mut frontmatter = SkillFrontmatter::new(name, description);
    for (key, value) in extra {
        frontmatter = frontmatter.with_field(key, value);
    }
    Ok(frontmatter)
}

fn unquote(value: &str) -> String {
    let quoted = value
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .or_else(|| {
            value
                .strip_prefix('\'')
                .and_then(|rest| rest.strip_suffix('\''))
        });
    quoted.map_or_else(|| value.to_string(), str::to_string)
}

/// Every local reference a packaged Markdown file makes.
///
/// Two shapes are treated as references, because that is what this bundle
/// family uses: an inline Markdown link `](target)`, and a backticked route such
/// as ``references/upgrade.md``. Remote URLs and in-page anchors are not local
/// references and are ignored here.
fn local_references(text: &str) -> Vec<String> {
    let mut out: BTreeSet<String> = BTreeSet::new();
    let mut rest = text;
    while let Some(open) = rest.find("](") {
        let after = &rest[open + 2..];
        let Some(close) = after.find(')') else { break };
        out.insert(after[..close].trim().to_string());
        rest = &after[close..];
    }
    let mut rest = text;
    while let Some(open) = rest.find('`') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('`') else { break };
        let token = after[..close].trim();
        // A concrete route, not prose about a set of routes: a glob or a
        // sentence is not a file this package can contain.
        if token.starts_with("references/")
            && token.ends_with(".md")
            && token
                .chars()
                .all(|char| char.is_ascii_alphanumeric() || matches!(char, '-' | '_' | '.' | '/'))
        {
            out.insert(token.to_string());
        }
        rest = &after[close..];
    }
    out.into_iter()
        .filter(|target| !is_remote_reference(target))
        .collect()
}

fn is_remote_reference(target: &str) -> bool {
    let lowered = target.to_ascii_lowercase();
    lowered.starts_with("http://")
        || lowered.starts_with("https://")
        || lowered.starts_with("mailto:")
        || target.starts_with('#')
}

/// Resolve one local reference to a path relative to the Skill root.
///
/// The Agent Skills contract resolves a bundled reference from the **Skill
/// directory** (the package root), not from the referring file, so
/// `references/session.md` means the same thing in `SKILL.md` and inside another
/// reference. `None` means the reference leaves the package or is spelled
/// ambiguously; the caller reports both the same way, because a published
/// package must have exactly one reading.
fn resolve_reference(target: &str) -> Option<String> {
    let without_suffix = target
        .split('#')
        .next()
        .unwrap_or_default()
        .split('?')
        .next()
        .unwrap_or_default();
    if without_suffix.is_empty()
        || without_suffix.starts_with('/')
        || without_suffix.contains('\\')
        || without_suffix.contains('%')
        || without_suffix.contains(':')
    {
        return None;
    }
    let mut resolved: Vec<&str> = Vec::new();
    for segment in without_suffix.split('/') {
        match segment {
            "" | "." => {}
            // There is no parent of the package root.
            ".." => return None,
            other => resolved.push(other),
        }
    }
    if resolved.is_empty() {
        return None;
    }
    Some(resolved.join("/"))
}

/// Whether `digest` is the exact `sha256:<64 lowercase hex>` form SEP-2640 needs.
pub fn is_valid_digest(digest: &str) -> bool {
    is_sha256_digest(digest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry_text(root: &str) -> String {
        format!(
            "---\nname: {root}\ndescription: Use the {root} capability correctly\n---\n\n# {root}\n\nStart here.\n"
        )
    }

    fn contribution(root: &str) -> McpSkillContribution {
        McpSkillContribution {
            owner_id: root.to_string(),
            owner_version: "1.2.3".to_string(),
            root_name: root.to_string(),
            approved_files: vec![
                McpSkillFile::new(SKILL_MD, entry_text(root).into_bytes()),
                McpSkillFile::new("references/refund.md", b"# Refunds\n".to_vec()),
            ],
        }
    }

    #[test]
    fn a_valid_bundle_derives_every_wire_field_from_its_bytes() {
        let package = contribution("nession").validate().expect("package");
        assert_eq!(package.entry_uri(), "skill://nession/SKILL.md");
        assert_eq!(package.file_count(), 2);
        let advertised = package.advertised();
        assert_eq!(advertised.name(), "nession");
        assert_eq!(advertised.validate(), Ok(()), "the SDK accepts our entry");
        let SkillResources::Files(files) = &advertised.resources else {
            panic!("a static bundle lists its files")
        };
        assert_eq!(files.len(), 2);
        for file in files {
            let entry = package.entry(&file.uri).expect("advertised uri");
            assert!(is_valid_digest(&file.digest));
            assert_eq!(entry.digest, file.digest);
            assert_eq!(entry.size, file.size);
            assert_eq!(file.digest, sha256_digest(&entry.bytes));
            assert_eq!(file.size, entry.bytes.len() as u64);
        }
    }

    #[test]
    fn list_and_get_return_the_identical_entry_shape() {
        let package = contribution("nession").validate().expect("package");
        assert_eq!(package.get_result().skill, package.advertised());
    }

    #[test]
    fn a_bundle_without_an_entry_point_is_rejected() {
        let mut bundle = contribution("nession");
        bundle.approved_files.retain(|file| file.path != SKILL_MD);
        assert_eq!(
            bundle.validate(),
            Err(SkillPackageError::MissingEntry {
                root: "nession".to_string()
            })
        );
    }

    #[test]
    fn an_unusable_owner_identity_is_rejected() {
        for blank in ["", "   "] {
            let mut missing_owner = contribution("nession");
            missing_owner.owner_id = blank.to_string();
            assert!(matches!(
                missing_owner.validate(),
                Err(SkillPackageError::MissingOwner { field: "owner_id" })
            ));
            let mut missing_version = contribution("nession");
            missing_version.owner_version = blank.to_string();
            assert!(matches!(
                missing_version.validate(),
                Err(SkillPackageError::MissingOwner {
                    field: "owner_version"
                })
            ));
        }
    }

    #[test]
    fn the_root_name_must_be_a_lowercase_hyphenated_directory() {
        for root in [
            "Nession",
            "nes sion",
            "-nession",
            "nession-",
            "ness--ion",
            "nession/",
            "",
            &"n".repeat(MAX_NAME_CHARS + 1),
        ] {
            let mut bundle = contribution("nession");
            bundle.root_name = root.to_string();
            assert!(bundle.validate().is_err(), "root {root:?} must not publish");
        }
    }

    #[test]
    fn a_frontmatter_name_must_match_the_root() {
        let mut bundle = contribution("nession");
        bundle.approved_files[0].bytes =
            Arc::from(b"---\nname: other\ndescription: x\n---\n\n# Other\n".to_vec());
        assert_eq!(
            bundle.validate(),
            Err(SkillPackageError::NameMismatch {
                root: "nession".to_string(),
                name: "other".to_string()
            })
        );
    }

    #[test]
    fn malformed_frontmatter_is_rejected() {
        for entry in [
            "# no frontmatter at all\n",
            "---\ndescription: the name is missing\n---\n",
            "---\nname: nession\n---\n",
            "---\nname: nession\ndescription: unclosed\n",
            "---\nname: nession\n  nested: true\ndescription: x\n---\n",
            "---\nname: nession\ndescription: x\ndescription: again\n---\n",
            "---\nname: nession\ndescription:\n---\n",
            "---\nname: Not A Name\ndescription: x\n---\n",
            "---\nname: nession\n",
        ] {
            let mut bundle = contribution("nession");
            bundle.approved_files[0].bytes = Arc::from(entry.as_bytes().to_vec());
            assert!(
                bundle.validate().is_err(),
                "frontmatter {entry:?} must not publish"
            );
        }
    }

    #[test]
    fn a_rich_but_valid_frontmatter_round_trips_its_extra_fields() {
        let mut bundle = contribution("nession");
        bundle.approved_files[0].bytes = Arc::from(
            b"---\nname: nession\ndescription: Operate Nession\nlicense: Apache-2.0\nallowed-tools:\n  - Read\n  - Bash\n---\n\n# Nession\n"
                .to_vec(),
        );
        let package = bundle.validate().expect("package");
        let advertised = serde_json::to_value(package.frontmatter()).expect("serializable");
        assert_eq!(advertised["license"], json!("Apache-2.0"));
        assert_eq!(advertised["allowed-tools"], json!(["Read", "Bash"]));
    }

    #[test]
    fn unsafe_paths_are_rejected() {
        for path in [
            "/etc/passwd",
            "../escape.md",
            "references/../escape.md",
            "references/./same.md",
            "references%2fescape.md",
            "%2e%2e/escape.md",
            "windows\\path.md",
            "absolute://scheme.md",
            "references//double.md",
            "trailing/",
            ".hidden.md",
            "references/spaced name.md",
            "references/emoji-\u{1f600}.md",
            "",
        ] {
            let mut bundle = contribution("nession");
            bundle
                .approved_files
                .push(McpSkillFile::new(path, b"# x\n".to_vec()));
            assert!(bundle.validate().is_err(), "path {path:?} must not publish");
        }

        // A path is data in the transfer envelope, so it is bounded like the
        // content rather than trusted to be short.
        let mut bundle = contribution("nession");
        bundle.approved_files.push(McpSkillFile::new(
            format!("references/{}.md", "a".repeat(MAX_PATH_BYTES)),
            b"# x\n".to_vec(),
        ));
        assert!(matches!(
            bundle.validate(),
            Err(SkillPackageError::UnsafePath { .. })
        ));
    }

    #[test]
    fn a_duplicate_path_is_rejected() {
        let mut bundle = contribution("nession");
        bundle.approved_files.push(McpSkillFile::new(
            "references/refund.md",
            b"# dup\n".to_vec(),
        ));
        assert_eq!(
            bundle.validate(),
            Err(SkillPackageError::DuplicatePath {
                root: "nession".to_string(),
                path: "references/refund.md".to_string()
            })
        );
    }

    #[test]
    fn a_nested_skill_root_is_rejected() {
        let mut bundle = contribution("nession");
        bundle.approved_files.push(McpSkillFile::new(
            "references/SKILL.md",
            entry_text("nested").into_bytes(),
        ));
        assert_eq!(
            bundle.validate(),
            Err(SkillPackageError::NestedRoot {
                root: "nession".to_string(),
                path: "references/SKILL.md".to_string()
            })
        );
    }

    #[test]
    fn only_markdown_is_publishable() {
        for path in [
            "assets/bundle.js",
            "assets/data.json",
            "run.sh",
            "SKILL.mdx",
        ] {
            let mut bundle = contribution("nession");
            bundle
                .approved_files
                .push(McpSkillFile::new(path, b"x".to_vec()));
            assert!(
                matches!(
                    bundle.validate(),
                    Err(SkillPackageError::UnsupportedFile { .. })
                ),
                "{path} must not publish"
            );
        }
    }

    #[test]
    fn non_utf8_content_is_rejected() {
        let mut bundle = contribution("nession");
        bundle
            .approved_files
            .push(McpSkillFile::new("references/broken.md", vec![0xff, 0xfe]));
        assert!(matches!(
            bundle.validate(),
            Err(SkillPackageError::NotText { .. })
        ));
    }

    #[test]
    fn the_file_count_and_byte_limits_are_enforced() {
        let mut bundle = contribution("nession");
        for index in 0..MAX_SKILL_FILES {
            bundle.approved_files.push(McpSkillFile::new(
                format!("references/extra-{index}.md"),
                b"# extra\n".to_vec(),
            ));
        }
        assert!(matches!(
            bundle.validate(),
            Err(SkillPackageError::TooManyFiles { .. })
        ));

        let mut oversized = contribution("nession");
        oversized.approved_files[0].bytes = Arc::from(vec![
            b'#';
            usize::try_from(MAX_SKILL_BYTES + 1)
                .expect("fits the test platform")
        ]);
        assert!(matches!(
            oversized.validate(),
            Err(SkillPackageError::TooLarge { .. })
        ));
    }

    #[test]
    fn the_transfer_bound_fits_one_internal_message() {
        // The lane carries base64 JSON in one WebSocket message, and the
        // transport refuses an incoming frame above 16 MiB. Keep the raw-byte
        // transfer bound inside that frame budget with room for the envelope.
        let encoded = MAX_TRANSFER_BYTES.div_ceil(3) * 4;
        assert!(
            encoded + 1024 * 1024 < 16 * 1024 * 1024,
            "the encoded package ({encoded} bytes) would not fit one frame"
        );
    }

    #[test]
    fn the_entry_point_stays_within_the_routing_budget() {
        let mut bundle = contribution("nession");
        let filler = "line\n".repeat(MAX_ENTRY_LINES);
        bundle.approved_files[0].bytes =
            Arc::from(format!("---\nname: nession\ndescription: x\n---\n{filler}").into_bytes());
        assert!(matches!(
            bundle.validate(),
            Err(SkillPackageError::EntryTooLong { .. })
        ));
    }

    #[test]
    fn identical_bundles_from_several_owners_publish_one_skill() {
        let catalog = compose(&[
            contribution("nession-claude"),
            contribution("nession-claude"),
        ])
        .expect("composed");
        assert_eq!(catalog.len(), 1);
        assert!(catalog.exclusions().is_empty());
        assert_eq!(catalog.exclusion_meta(), None);
    }

    #[test]
    fn conflicting_bundles_publish_neither_and_keep_the_rest() {
        let mut other = contribution("nession-claude");
        other.approved_files[1].bytes = Arc::from(b"# different\n".to_vec());
        let core = contribution("nession");
        let catalog = compose(&[core.clone(), other.clone(), contribution("nession-claude")])
            .expect("composed");
        assert_eq!(catalog.packages(), [core.validate().expect("core package")]);
        assert_eq!(
            catalog.exclusions(),
            [McpSkillExclusion {
                root_name: "nession-claude".to_string(),
                owners: vec!["nession-claude".to_string()],
                reason: EXCLUSION_REASON_CONFLICT,
            }]
        );
        let meta = catalog.exclusion_meta().expect("observable exclusion");
        assert_eq!(meta[0]["root"], json!("nession-claude"));
        assert_eq!(meta[0]["reason"], json!(EXCLUSION_REASON_CONFLICT));
        // A later identical claim cannot resurrect a conflicted root.
        let again = compose(&[
            contribution("nession-claude"),
            other.clone(),
            contribution("nession-claude"),
        ])
        .expect("composed");
        assert_eq!(again.len(), 0);
        assert_eq!(again.exclusions().len(), 1);
    }

    #[test]
    fn two_owners_cannot_share_one_root_name() {
        let mut foreign = contribution("nession-claude");
        foreign.owner_id = "someone-else".to_string();
        let catalog = compose(&[contribution("nession-claude"), foreign]).expect("composed");
        assert!(catalog.is_empty());
        assert_eq!(
            catalog.exclusions()[0].owners,
            ["nession-claude", "someone-else"]
        );
    }

    #[test]
    fn an_invalid_candidate_is_reported_rather_than_published() {
        let mut broken = contribution("nession-claude");
        broken.root_name = "Not A Root".to_string();
        assert_eq!(
            compose(&[contribution("nession"), broken]),
            Err(SkillPackageError::MalformedRoot("Not A Root".to_string()))
        );
    }

    #[test]
    fn composition_does_not_depend_on_provider_order() {
        let core = contribution("nession");
        let claude = contribution("nession-claude");
        let forward = compose(&[core.clone(), claude.clone()]).expect("forward");
        let reverse = compose(&[claude, core]).expect("reverse");
        assert_eq!(forward, reverse);
        assert_eq!(
            forward
                .packages()
                .iter()
                .map(McpSkillPackage::entry_uri)
                .collect::<Vec<_>>(),
            [
                "skill://nession-claude/SKILL.md",
                "skill://nession/SKILL.md"
            ]
        );
    }

    #[test]
    fn a_small_page_enumerates_every_skill_without_duplicate_or_omission() {
        let catalog =
            compose(&[contribution("nession"), contribution("nession-claude")]).expect("composed");
        let mut names: Vec<String> = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..10 {
            let page = catalog.skill_page(7, cursor.as_deref(), 1).expect("page");
            names.extend(page.skills.iter().map(|skill| skill.name().to_string()));
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        assert_eq!(names, ["nession-claude", "nession"]);
        // A past-the-end offset on the same generation is an empty final page, not
        // an error: the client already enumerated everything this cursor reaches.
        assert!(catalog
            .skill_page(7, Some("7:99"), 1)
            .expect("empty page")
            .skills
            .is_empty());
        assert!(catalog.skill_page(7, None, 5).expect("page").skills.len() == 2);
    }

    #[test]
    fn a_cursor_never_mixes_two_catalog_generations() {
        let catalog =
            compose(&[contribution("nession"), contribution("nession-claude")]).expect("composed");
        let first = catalog.skill_page(4, None, 1).expect("first page");
        let cursor = first.next_cursor.expect("more pages follow");
        assert_eq!(
            catalog.skill_page(5, Some(cursor.as_str()), 1),
            Err(SkillCursorError::Stale {
                issued: 4,
                current: 5
            })
        );
        assert!(matches!(
            catalog.skill_page(4, Some("not-a-cursor"), 1),
            Err(SkillCursorError::Malformed(_))
        ));
        assert!(matches!(
            catalog.resource_page(4, Some("4"), 1),
            Err(SkillCursorError::Malformed(_))
        ));
    }

    #[test]
    fn a_small_page_enumerates_every_resource_exactly_once() {
        let catalog =
            compose(&[contribution("nession"), contribution("nession-claude")]).expect("composed");
        let mut uris: Vec<String> = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..50 {
            let page = catalog
                .resource_page(1, cursor.as_deref(), 1)
                .expect("page");
            uris.extend(page.resources.iter().map(|resource| resource.uri.clone()));
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        assert_eq!(uris.len(), 4);
        let mut unique = uris.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), 4, "no resource is listed twice");
    }

    #[test]
    fn every_resource_uri_reads_back_the_packaged_bytes() {
        let catalog = compose(&[contribution("nession")]).expect("composed");
        let package = catalog.package("nession").expect("published");
        for resource in package.resources() {
            let contents = package.read_result(&resource.uri).expect("packaged bytes");
            let ResourceContents::TextResourceContents { uri, text, .. } = &contents[0] else {
                panic!("markdown is text content")
            };
            assert_eq!(uri, &resource.uri);
            assert_eq!(
                sha256_digest(text.as_bytes()),
                package.entry(&resource.uri).expect("entry").digest
            );
        }
        assert!(catalog
            .package_for_uri("skill://elsewhere/SKILL.md")
            .is_none());
        for resource in package.resources() {
            assert_eq!(
                catalog
                    .package_for_uri(&resource.uri)
                    .expect("every published uri resolves")
                    .root_name(),
                "nession"
            );
        }
    }

    #[test]
    fn an_unlisted_uri_belongs_to_no_package() {
        let catalog = compose(&[contribution("nession")]).expect("composed");
        assert!(catalog
            .package_for_uri("skill://nession/../escape.md")
            .is_none());
        assert!(catalog
            .package_for_uri("skill://nession-claude/SKILL.md")
            .is_none());
        assert!(catalog
            .package("nession")
            .expect("package")
            .read_result("skill://nession/references/missing.md")
            .is_none());
    }

    #[test]
    fn the_content_digest_tracks_the_exact_bytes() {
        let package = contribution("nession").validate().expect("package");
        let mut changed = contribution("nession");
        changed.approved_files[1].bytes = Arc::from(b"# changed\n".to_vec());
        assert_ne!(
            package.content_digest(),
            changed.validate().expect("package").content_digest()
        );
        // Renaming a file changes the package even at identical content.
        let mut renamed = contribution("nession");
        renamed.approved_files[1].path = "references/renamed.md".to_string();
        assert_ne!(
            package.content_digest(),
            renamed.validate().expect("package").content_digest()
        );
    }

    #[test]
    fn a_reference_must_resolve_inside_the_package() {
        // A local route to a file the package does not contain is a broken
        // bundle, not a broken link a client can work around: the manifest is
        // the complete set it may read.
        let mut missing = contribution("nession");
        missing.approved_files[1].bytes =
            Arc::from(b"# Refunds\n\nSee `references/missing.md`.\n".to_vec());
        assert_eq!(
            missing.validate(),
            Err(SkillPackageError::UnsafeReference {
                root: "nession".to_string(),
                from: "references/refund.md".to_string(),
                target: "references/missing.md".to_string(),
            })
        );

        // Escaping the package root is refused the same way.
        let mut escape = contribution("nession");
        escape.approved_files[1].bytes =
            Arc::from(b"# Refunds\n\nSee [elsewhere](../outside.md).\n".to_vec());
        assert!(matches!(
            escape.validate(),
            Err(SkillPackageError::UnsafeReference { .. })
        ));

        // A remote citation is not a local reference and is allowed.
        let mut remote = contribution("nession");
        remote.approved_files[1].bytes = Arc::from(
            b"# Refunds\n\nSee [the spec](https://agentskills.io/specification).\n".to_vec(),
        );
        assert!(remote.validate().is_ok());

        // A sibling route resolves from the Skill root, the way both the entry
        // point and a reference spell it.
        let mut sibling = contribution("nession");
        sibling.approved_files[1].bytes = Arc::from(
            b"# Refunds\n\nSee `references/refund.md` and [the entry](../../SKILL.md).\n".to_vec(),
        );
        let error = sibling
            .validate()
            .expect_err("the entry link escapes the root");
        assert!(matches!(error, SkillPackageError::UnsafeReference { .. }));
    }

    #[test]
    fn a_package_round_trips_through_its_transfer_payload() {
        let package = contribution("nession").validate().expect("package");
        let payload = package.to_payload();
        assert_eq!(payload.content_digest, package.content_digest());
        assert_eq!(payload.files.len(), package.file_count());
        let rebuilt = McpSkillPackage::from_payload(&payload)
            .expect("decoded")
            .validate()
            .expect("validated");
        assert_eq!(rebuilt, package);
    }

    #[test]
    fn a_transfer_with_broken_base64_is_refused() {
        let package = contribution("nession").validate().expect("package");
        let mut payload = package.to_payload();
        payload.files[0].content_base64 = "not base64!!".to_string();
        assert!(matches!(
            McpSkillPackage::from_payload(&payload),
            Err(SkillPackageError::MalformedTransfer { .. })
        ));
    }

    #[test]
    fn the_package_reports_the_tool_names_it_teaches() {
        let mut bundle = contribution("nession");
        bundle.approved_files[1].bytes = Arc::from(
            b"# Refunds\n\nCall `nession_agent_list_sessions` first; the tmux option \
              `@nession_instance_id` is not a Tool.\n"
                .to_vec(),
        );
        let package = bundle.validate().expect("package");
        assert_eq!(
            package.tool_references(),
            vec!["nession_agent_list_sessions".to_string()]
        );
    }

    #[test]
    fn an_announcement_must_carry_a_usable_identity() {
        let package = contribution("nession-claude").validate().expect("package");
        let good = McpSkillAnnouncement {
            owner_id: "claude-code".to_string(),
            owner_version: "1.1.0".to_string(),
            root_name: "nession-claude".to_string(),
            content_digest: package.content_digest(),
            file_count: u32::try_from(package.file_count()).expect("fits"),
            byte_size: package.byte_size(),
        };
        assert_eq!(valid_announcement(&good), Ok(()));

        let mut bad_digest = good.clone();
        bad_digest.content_digest = "not-a-digest".to_string();
        assert!(valid_announcement(&bad_digest).is_err());

        let mut bad_root = good.clone();
        bad_root.root_name = "Nession Claude".to_string();
        assert!(valid_announcement(&bad_root).is_err());

        let mut empty_owner = good.clone();
        empty_owner.owner_id.clear();
        assert!(valid_announcement(&empty_owner).is_err());

        let mut too_many = good.clone();
        too_many.file_count = u32::try_from(MAX_SKILL_FILES + 1).expect("fits");
        assert!(valid_announcement(&too_many).is_err());

        // The core bundle is baseline knowledge: no Agent may claim it and
        // thereby contest the Skill every host always publishes.
        let mut core = good.clone();
        core.root_name = crate::skill_assets::CORE_SKILL_ROOT.to_string();
        assert!(valid_announcement(&core).is_err());
        let mut core_owner = good;
        core_owner.owner_id = crate::skill_assets::CORE_SKILL_OWNER.to_string();
        assert!(valid_announcement(&core_owner).is_err());
    }

    #[test]
    fn an_oversized_reply_is_a_named_refusal() {
        let reply = || {
            McpSkillPackageReply::delivered(McpSkillPackagePayload {
                owner_id: "claude-code".to_string(),
                root_name: "nession-claude".to_string(),
                owner_version: "1.1.0".to_string(),
                content_digest: format!("sha256:{}", "0".repeat(64)),
                files: vec![McpSkillPackageFile {
                    path: "SKILL.md".to_string(),
                    content_base64: "A".repeat(256),
                }],
            })
        };
        let refused = bounded_transfer_reply_within(reply(), 64);
        assert!(!refused.success);
        assert!(refused
            .error
            .expect("a named refusal")
            .message
            .contains("internal message bound"));

        let delivered = bounded_transfer_reply_within(reply(), 1024);
        assert!(delivered.success, "a fitting reply is delivered unchanged");
        assert!(delivered.package.is_some());
    }

    #[test]
    fn an_empty_catalog_advertises_nothing() {
        let catalog = McpSkillCatalog::empty();
        assert!(catalog.is_empty());
        assert_eq!(catalog.exclusion_meta(), None);
        assert!(catalog
            .skill_page(1, None, 10)
            .expect("page")
            .skills
            .is_empty());
        assert!(catalog
            .resource_page(1, None, 10)
            .expect("page")
            .resources
            .is_empty());
        assert_eq!(catalog.package("nession"), None);
    }
}
