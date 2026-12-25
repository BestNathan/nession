//! Resource-first conversation lookup (#4767).
//!
//! A Claude conversation is a persisted provider resource, not a property of a
//! Nession Session. This module is the one owner of "where may this Agent read
//! Claude transcripts, and which file is this conversation id". It deliberately
//! does **not** consult a Session binding, the pane cwd or transcript recency:
//! a conversation stays readable after its Session was deleted, after the shell
//! moved, and when no Session is named at all.
//!
//! ## Authorized roots, not caller paths
//!
//! Roots come from the effective user's Claude configuration and, when a
//! Session is named, that Session's own observed `HOME`/`CLAUDE_CONFIG_DIR`.
//! No MCP argument supplies a filesystem root; an arbitrary path is never
//! opened. A named Session's environment is trusted as that Session's own
//! provider scope — the same environment that selects the Session's Claude
//! configuration — not as a caller-provided root parameter. Every candidate is
//! canonicalized and required to stay inside the canonical projects directory,
//! so a symlink that leaves the root is refused.
//!
//! ## Identity, duplicates and unreadable roots
//!
//! The transcript's own `sessionId` is the join key. The same id in two
//! authorized roots is reported as **ambiguous**, never first-match guessing.
//! A root that exists but cannot be read is `unavailable`; "I could not look"
//! is not the same claim as "it is not there".

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::conversation::{self, Discovered, TranscriptKind};
use crate::session_context::SessionClaudeConfig;

/// The most conversations one resource listing page may carry.
pub const ITEM_CEILING: u32 = 200;

/// The page size when the caller names none.
pub const DEFAULT_ITEM_LIMIT: u32 = 50;

/// One authorized conversation root (its `projects` directory).
#[derive(Debug, Clone)]
struct Root {
    /// The canonical `<config_dir>/projects` directory.
    ///
    /// Canonicalized once so a provider root that is itself a symlink is
    /// authorized at its real location; a symlink *inside* it (a project or a
    /// transcript) is still resolved and required to stay inside.
    projects: PathBuf,
}

/// The authorized provider roots of one read.
#[derive(Debug, Clone, Default)]
pub struct ProviderRoots {
    roots: Vec<Root>,
}

impl ProviderRoots {
    /// Roots implied by the MCP host's effective user context.
    ///
    /// When a Session is named, its observed `HOME`/`CLAUDE_CONFIG_DIR` are
    /// added (and win on duplicates): a Session may legitimately run with a
    /// different Claude configuration, including inside a Sandbox whose
    /// filesystem boundary the Agent can read. An unobservable Session config
    /// adds nothing; it never turns into a guessed default.
    pub fn effective(session: Option<&SessionClaudeConfig>) -> Self {
        let mut config_dirs = process_config_dirs();
        if let Some(session) = session {
            if let Some(home) = session
                .home
                .as_deref()
                .map(str::trim)
                .filter(|home| !home.is_empty())
                .map(PathBuf::from)
            {
                config_dirs.push(home.join(".claude"));
            }
            if let Some(config_dir) = session
                .config_dir
                .as_deref()
                .map(str::trim)
                .filter(|dir| !dir.is_empty())
                .map(PathBuf::from)
            {
                // A relative config dir cannot be authorized: its meaning
                // depends on a cwd this read deliberately does not trust.
                if config_dir.is_absolute() {
                    config_dirs.push(config_dir);
                }
            }
        }
        Self::from_config_dirs(config_dirs)
    }

    /// Scope reads to one exact authorized Claude config directory (never
    /// consulting ambient `HOME` or `CLAUDE_CONFIG_DIR`). Used by the common
    /// Coding Agent history adapter after the host validates a sealed scope.
    pub(crate) fn from_single_config_dir(config_dir: PathBuf) -> Self {
        Self::from_config_dirs([config_dir])
    }

    /// Explicit config directories, canonicalized and deduplicated.
    ///
    /// Crate-internal: production reaches this only through
    /// [`Self::effective`], whose inputs are the host's effective user/Session
    /// configuration. No MCP caller can supply a filesystem root.
    fn from_config_dirs(config_dirs: impl IntoIterator<Item = PathBuf>) -> Self {
        let mut seen = BTreeSet::new();
        let mut roots = Vec::new();
        for config_dir in config_dirs {
            if !config_dir.is_absolute() {
                continue;
            }
            let canonical = match config_dir.canonicalize() {
                Ok(canonical) => canonical,
                // A root that does not exist contributes no conversations and
                // is not an error: Claude simply has not written there.
                Err(_) => config_dir,
            };
            if !seen.insert(canonical.clone()) {
                continue;
            }
            let projects = canonical.join("projects");
            let projects = projects.canonicalize().unwrap_or(projects);
            roots.push(Root { projects });
        }
        Self { roots }
    }

    fn projects_dirs(&self) -> Vec<&Path> {
        self.roots
            .iter()
            .map(|root| root.projects.as_path())
            .collect()
    }

    /// Whether `canonical` stays inside one of the authorized projects roots.
    fn contains(&self, canonical: &Path) -> bool {
        self.roots
            .iter()
            .any(|root| canonical.starts_with(&root.projects))
    }
}

/// The MCP host process's effective Claude directories.
fn process_config_dirs() -> Vec<PathBuf> {
    #[cfg(test)]
    if let Some(roots) = PROCESS_ROOTS.with(|roots| roots.borrow().clone()) {
        return roots;
    }
    if let Some(config_dir) = std::env::var_os("CLAUDE_CONFIG_DIR") {
        let config_dir = PathBuf::from(config_dir);
        if config_dir.is_absolute() {
            return vec![config_dir];
        }
    }
    dirs::home_dir()
        .map(|home| vec![home.join(".claude")])
        .unwrap_or_default()
}

#[cfg(test)]
thread_local! {
    /// The process-level roots a test thread observes, instead of HOME/env.
    ///
    /// Thread-local for the same reason [`crate::conversation`]'s test root is:
    /// HOME is process-wide and mutating it would change every other test in
    /// the binary.
    static PROCESS_ROOTS: std::cell::RefCell<Option<Vec<PathBuf>>> =
        const { std::cell::RefCell::new(None) };
}

/// Points process-level root discovery at a test tree for its lifetime.
#[cfg(test)]
pub(crate) struct ProcessRootsForTest(Option<Vec<PathBuf>>);

#[cfg(test)]
impl ProcessRootsForTest {
    pub(crate) fn set(roots: Vec<PathBuf>) -> Self {
        PROCESS_ROOTS.with(|cell| Self(cell.replace(Some(roots))))
    }
}

#[cfg(test)]
impl Drop for ProcessRootsForTest {
    fn drop(&mut self) {
        let previous = self.0.take();
        PROCESS_ROOTS.with(|cell| {
            cell.replace(previous);
        });
    }
}

/// The outcome of resolving one conversation identity.
#[derive(Debug)]
pub enum ResolvedConversation {
    /// Exactly one authorized transcript records this id.
    Found(Box<Discovered>),
    /// No authorized root holds this id.
    NotFound,
    /// More than one authorized root holds a transcript for this id.
    Ambiguous {
        /// How many distinct transcripts claimed the identity.
        matches: usize,
    },
    /// At least one authorized root could not be read, and no match was found.
    Unavailable {
        /// A bounded, path-free reason.
        detail: String,
    },
}

/// Validate a conversation identity before it is used as a filename.
///
/// The identity is Claude's UUID; anything that could escape a filename (a
/// separator, a traversal, an empty/all-dot name) is not an id this module will
/// look up.
pub fn valid_identity(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        && !id.chars().all(|c| c == '.')
}

/// Resolve one conversation id against the authorized roots.
///
/// The exact-id read scans each root's project directories for `<id>.jsonl`;
/// it does not enumerate every conversation or subagent. The transcript's own
/// `sessionId` must equal the id, and the canonical file must stay inside the
/// canonical projects directory.
pub fn resolve_conversation_id(id: &str, roots: &ProviderRoots) -> ResolvedConversation {
    if !valid_identity(id) {
        return ResolvedConversation::NotFound;
    }
    let mut matches: Vec<Discovered> = Vec::new();
    let mut seen_paths = BTreeSet::new();
    let mut unreadable_roots = 0usize;
    let mut unreadable_candidates = 0usize;

    for projects in roots.projects_dirs() {
        let canonical_projects = match projects.canonicalize() {
            Ok(canonical) => canonical,
            Err(_) => {
                if projects.exists() {
                    unreadable_roots += 1;
                }
                continue;
            }
        };
        let entries = match std::fs::read_dir(projects) {
            Ok(entries) => entries,
            Err(_) => {
                unreadable_roots += 1;
                continue;
            }
        };
        for project in entries.flatten() {
            let project_path = project.path();
            let candidate = project_path.join(format!("{id}.jsonl"));
            let Ok(canonical) = candidate.canonicalize() else {
                continue;
            };
            if !canonical.starts_with(&canonical_projects) || !roots.contains(&canonical) {
                continue;
            }
            if !canonical.is_file() || !seen_paths.insert(canonical.clone()) {
                continue;
            }
            match conversation::head_session_id(&canonical) {
                Some(found_id) if found_id == id => {
                    if let Some(found) = conversation::inspect_identity(&canonical, id, "") {
                        matches.push(found);
                    } else {
                        // The id matched but the file could not be read far
                        // enough to be a page source.
                        unreadable_candidates += 1;
                    }
                }
                Some(_) => {
                    // This file records another conversation; it is not the
                    // id the caller named, and not an unreadable match.
                }
                None => {
                    // Empty, truncated or unreadable head: a partial write or
                    // an inaccessible file, not a confident absence.
                    unreadable_candidates += 1;
                }
            }
        }
    }

    match matches.len() {
        0 if unreadable_candidates > 0 => ResolvedConversation::Unavailable {
            detail: format!(
                "{unreadable_candidates} candidate transcript(s) for this id could not be \
                 validated"
            ),
        },
        0 if unreadable_roots > 0 => ResolvedConversation::Unavailable {
            detail: format!(
                "{unreadable_roots} authorized Claude provider root(s) could not be read"
            ),
        },
        0 => ResolvedConversation::NotFound,
        1 => match matches.pop() {
            Some(found) => ResolvedConversation::Found(Box::new(found)),
            // Unreachable: the arm is selected by `matches.len() == 1`.
            None => ResolvedConversation::NotFound,
        },
        matches => ResolvedConversation::Ambiguous { matches },
    }
}

/// Why a listing continuation could not be served.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListingError {
    /// The caller's cursor does not name a position in this listing.
    InvalidCursor,
    /// The listing changed since the cursor was issued.
    ListingChanged,
}

/// One page of a resource-first conversation listing.
#[derive(Debug)]
pub struct ResourceListing {
    /// The page, newest first.
    pub items: Vec<Discovered>,
    /// Opaque continuation, when more conversations exist.
    pub next_cursor: Option<String>,
    /// Whether more conversations exist beyond this page.
    pub has_more: bool,
    /// The listing revision this cursor was issued at.
    pub revision: String,
    /// Existing locations that could not be read. A non-empty value means the
    /// listing may be partial; it is never silently claimed as complete.
    pub unreadable_locations: usize,
}

/// List every primary conversation in the authorized roots (#4767).
///
/// `cwd` is an optional explicit filter over the transcript's recorded cwd —
/// never the access scope. Sidechains are not conversations and are not listed
/// here; the internal transcript Units still expose them to the Web/App raw
/// inspector.
pub fn list_conversations(
    roots: &ProviderRoots,
    cwd: Option<&str>,
    cursor: Option<&str>,
    limit: Option<u32>,
) -> Result<ResourceListing, ListingError> {
    let mut found: Vec<Discovered> = Vec::new();
    let mut seen_ids = BTreeSet::new();
    let mut unreadable_locations = 0usize;
    for projects in roots.projects_dirs() {
        let Ok(canonical_projects) = projects.canonicalize() else {
            continue;
        };
        let entries = match std::fs::read_dir(projects) {
            Ok(entries) => entries,
            Err(_) => {
                if projects.exists() {
                    unreadable_locations += 1;
                }
                continue;
            }
        };
        for project in entries.flatten() {
            // A project directory or file that is a symlink out of the
            // authorized root is not a provider conversation this listing may
            // expose. Canonicalize before reading, exactly as the exact-id
            // path does.
            let Ok(canonical_project) = project.path().canonicalize() else {
                continue;
            };
            if !canonical_project.starts_with(&canonical_projects) || !canonical_project.is_dir() {
                continue;
            }
            let files = match std::fs::read_dir(&canonical_project) {
                Ok(files) => files,
                Err(_) => {
                    unreadable_locations += 1;
                    continue;
                }
            };
            for file in files.flatten() {
                let Ok(path) = file.path().canonicalize() else {
                    continue;
                };
                if !path.starts_with(&canonical_projects) || !path.is_file() {
                    continue;
                }
                if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
                    continue;
                }
                let Some(found_one) = conversation::inspect_any(&path) else {
                    continue;
                };
                if found_one.kind != TranscriptKind::Primary {
                    continue;
                }
                if let Some(cwd) = cwd {
                    if found_one.cwd != cwd {
                        continue;
                    }
                }
                if !seen_ids.insert(found_one.claude_session_id.clone()) {
                    continue;
                }
                found.push(found_one);
            }
        }
    }
    // Newest first, with a stable identity tie-break: the same listing must
    // order two equal timestamps identically across pages and hosts.
    found.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.claude_session_id.cmp(&b.claude_session_id))
    });

    let revision = listing_revision(&found);
    let start = match cursor {
        Some(raw) => {
            let Some((cursor_revision, offset)) = raw.rsplit_once(':') else {
                return Err(ListingError::InvalidCursor);
            };
            if cursor_revision != revision {
                return Err(ListingError::ListingChanged);
            }
            offset
                .parse::<usize>()
                .map_err(|_| ListingError::InvalidCursor)?
        }
        None => 0,
    };
    if start > found.len() {
        return Err(ListingError::InvalidCursor);
    }
    let limit = limit.unwrap_or(DEFAULT_ITEM_LIMIT).clamp(1, ITEM_CEILING) as usize;
    let end = start.saturating_add(limit).min(found.len());
    let items: Vec<Discovered> = found.get(start..end).unwrap_or_default().to_vec();
    let has_more = end < found.len();
    Ok(ResourceListing {
        items,
        next_cursor: has_more.then(|| format!("{revision}:{end}")),
        has_more,
        revision,
        unreadable_locations,
    })
}

/// A revision over the listing's identity and ordering facts.
fn listing_revision(items: &[Discovered]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for item in items {
        for byte in item
            .claude_session_id
            .bytes()
            .chain([0])
            .chain(item.updated_at.as_deref().unwrap_or("").bytes())
            .chain([0])
        {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> tempfile::TempDir {
        tempfile::tempdir().expect("temp root")
    }

    fn transcript(root: &Path, project: &str, id: &str, cwd: &str, last: &str) -> PathBuf {
        let dir = root.join(project);
        std::fs::create_dir_all(&dir).expect("project dir");
        let path = dir.join(format!("{id}.jsonl"));
        std::fs::write(
            &path,
            format!(
                "{}\n",
                serde_json::json!({
                    "type": "user",
                    "uuid": "u",
                    "timestamp": last,
                    "cwd": cwd,
                    "sessionId": id,
                    "message": { "role": "user", "content": "hi" }
                })
            ),
        )
        .expect("transcript");
        path
    }

    fn roots(config_dirs: &[&Path]) -> ProviderRoots {
        ProviderRoots::from_config_dirs(config_dirs.iter().map(|dir| dir.to_path_buf()))
    }

    #[test]
    fn an_exact_id_resolves_with_no_session_cwd_or_binding() {
        let root = root();
        let config = root.path().join("config");
        transcript(
            &config.join("projects"),
            "-elsewhere",
            "conv-1",
            "/drifted",
            "2026-01-01T00:00:01Z",
        );
        let resolved = resolve_conversation_id("conv-1", &roots(&[&config]));
        let ResolvedConversation::Found(found) = resolved else {
            panic!("expected one match");
        };
        assert_eq!(found.claude_session_id, "conv-1");
        assert_eq!(found.cwd, "/drifted");
    }

    #[test]
    fn the_same_id_in_two_roots_is_explicitly_ambiguous() {
        let first = root();
        let second = root();
        let a = first.path().join("config");
        let b = second.path().join("config");
        transcript(
            &a.join("projects"),
            "-p",
            "conv-1",
            "/w",
            "2026-01-01T00:00:01Z",
        );
        transcript(
            &b.join("projects"),
            "-p",
            "conv-1",
            "/w",
            "2026-01-01T00:00:02Z",
        );
        match resolve_conversation_id("conv-1", &roots(&[&a, &b])) {
            ResolvedConversation::Ambiguous { matches } => assert_eq!(matches, 2),
            other => panic!("expected ambiguity, got {other:?}"),
        }
    }

    #[test]
    fn an_unvalidatable_candidate_is_unavailable_not_a_confident_absence() {
        let root = root();
        let config = root.path().join("config");
        let project = config.join("projects").join("-p");
        std::fs::create_dir_all(&project).expect("project");
        std::fs::write(project.join("conv-1.jsonl"), "{not json\n").expect("partial");
        match resolve_conversation_id("conv-1", &roots(&[&config])) {
            ResolvedConversation::Unavailable { detail } => {
                assert!(detail.contains("could not be validated"), "{detail}")
            }
            other => panic!("expected unavailable, got {other:?}"),
        }
    }

    #[test]
    fn a_transcript_recording_another_id_is_not_the_requested_conversation() {
        let root = root();
        let config = root.path().join("config");
        transcript(
            &config.join("projects"),
            "-p",
            "other",
            "/w",
            "2026-01-01T00:00:01Z",
        );
        assert!(matches!(
            resolve_conversation_id("conv-1", &roots(&[&config])),
            ResolvedConversation::NotFound
        ));
    }

    #[test]
    fn traversal_and_empty_identities_never_reach_the_filesystem() {
        let root = root();
        let config = root.path().join("config");
        transcript(
            &config.join("projects"),
            "-p",
            "conv-1",
            "/w",
            "2026-01-01T00:00:01Z",
        );
        for id in ["", "..", "../conv-1", "a/b", "a\\b", "..."] {
            assert!(
                matches!(
                    resolve_conversation_id(id, &roots(&[&config])),
                    ResolvedConversation::NotFound
                ),
                "{id}"
            );
        }
    }

    #[test]
    fn a_symlink_that_leaves_the_root_is_not_read() {
        let root = root();
        let config = root.path().join("config");
        let outside = root.path().join("outside");
        std::fs::create_dir_all(outside.join("-p")).expect("outside");
        std::fs::write(
            outside.join("-p").join("conv-1.jsonl"),
            serde_json::json!({
                "type": "user",
                "uuid": "u",
                "cwd": "/w",
                "sessionId": "conv-1",
                "message": { "role": "user", "content": "hi" }
            })
            .to_string(),
        )
        .expect("outside transcript");
        let project = config.join("projects").join("-p");
        std::fs::create_dir_all(&project).expect("project");
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            outside.join("-p").join("conv-1.jsonl"),
            project.join("conv-1.jsonl"),
        )
        .expect("symlink");
        assert!(matches!(
            resolve_conversation_id("conv-1", &roots(&[&config])),
            ResolvedConversation::NotFound
        ));
    }

    #[test]
    fn listing_filters_only_when_cwd_is_explicit_and_pages_stably() {
        let root = root();
        let config = root.path().join("config");
        let projects = config.join("projects");
        transcript(&projects, "-w", "a", "/w", "2026-01-01T00:00:01Z");
        transcript(&projects, "-w", "b", "/w", "2026-01-01T00:00:03Z");
        transcript(&projects, "-other", "c", "/other", "2026-01-01T00:00:02Z");
        let roots = roots(&[&config]);

        let all = list_conversations(&roots, None, None, Some(2)).expect("list");
        let ids: Vec<&str> = all
            .items
            .iter()
            .map(|item| item.claude_session_id.as_str())
            .collect();
        assert_eq!(ids, vec!["b", "c"]);
        assert!(all.has_more);

        let filtered = list_conversations(&roots, Some("/w"), None, Some(10)).expect("filtered");
        let ids: Vec<&str> = filtered
            .items
            .iter()
            .map(|item| item.claude_session_id.as_str())
            .collect();
        assert_eq!(ids, vec!["b", "a"]);
    }

    #[test]
    fn a_symlinked_projects_root_is_authorized_consistently_for_get_and_list() {
        let root = root();
        let real = root.path().join("real-config");
        let projects = real.join("projects");
        transcript(&projects, "-p", "conv-1", "/w", "2026-01-01T00:00:01Z");
        let linked = root.path().join("linked-config");
        std::fs::create_dir_all(&linked).expect("linked config");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&projects, linked.join("projects")).expect("symlink");
        let roots = roots(&[&linked]);

        let resolved = resolve_conversation_id("conv-1", &roots);
        assert!(
            matches!(resolved, ResolvedConversation::Found(_)),
            "the exact-id read refused a symlinked projects root: {resolved:?}"
        );
        let listing = list_conversations(&roots, None, None, None).expect("listing");
        assert_eq!(
            listing
                .items
                .iter()
                .map(|item| item.claude_session_id.as_str())
                .collect::<Vec<_>>(),
            vec!["conv-1"],
            "the listing and exact-id read disagree about a symlinked projects root"
        );
    }

    #[test]
    fn a_symlinked_project_directory_outside_the_root_is_not_listed() {
        let root = root();
        let config = root.path().join("config");
        let projects = config.join("projects");
        std::fs::create_dir_all(&projects).expect("projects");
        let outside = root.path().join("outside-project");
        std::fs::create_dir_all(&outside).expect("outside");
        transcript(
            &outside,
            "nested",
            "conv-outside",
            "/w",
            "2026-01-01T00:00:01Z",
        );
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, projects.join("-linked")).expect("symlink");
        let listing = list_conversations(&roots(&[&config]), None, None, None).expect("listing");
        assert!(
            listing.items.is_empty(),
            "a symlinked project escaped the authorized root: {:?}",
            listing
                .items
                .iter()
                .map(|item| item.claude_session_id.as_str())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_cursor_from_another_listing_revision_is_refused() {
        let root = root();
        let config = root.path().join("config");
        let projects = config.join("projects");
        transcript(&projects, "-w", "a", "/w", "2026-01-01T00:00:01Z");
        transcript(&projects, "-w", "b", "/w", "2026-01-01T00:00:02Z");
        let roots = roots(&[&config]);
        let first = list_conversations(&roots, None, None, Some(1)).expect("first");
        let cursor = first.next_cursor.expect("more");
        transcript(&projects, "-w", "c", "/w", "2026-01-01T00:00:03Z");
        assert_eq!(
            list_conversations(&roots, None, Some(&cursor), Some(1)).expect_err("changed"),
            ListingError::ListingChanged
        );
    }

    #[test]
    fn a_missing_root_is_an_empty_listing_not_an_error() {
        let root = root();
        let absent = root.path().join("absent");
        let listing = list_conversations(&roots(&[&absent]), None, None, None).expect("listing");
        assert!(listing.items.is_empty());
        assert!(!listing.has_more);
    }
}

#[cfg(test)]
mod extension_tests {
    use super::*;
    use crate::conversation_reader::{ResourceMessagesRequest, ResourceReadState};
    use crate::session_context::{SessionClaudeConfig, SessionContext};
    use async_trait::async_trait;
    use std::sync::Arc;

    /// A Session whose cwd, binding, history and verified activity are all
    /// unobservable, but whose observed Claude config dir names the transcript
    /// root. This is the #4767 shape: an expired/missing cache must not hide a
    /// persisted conversation.
    struct ConfigOnlyHost {
        config_dir: PathBuf,
    }

    #[async_trait]
    impl SessionContext for ConfigOnlyHost {
        async fn session_cwd(&self, _: &str) -> Option<String> {
            None
        }
        async fn session_claude_config(&self, _: &str) -> Option<SessionClaudeConfig> {
            Some(SessionClaudeConfig {
                home: None,
                config_dir: Some(self.config_dir.to_string_lossy().into_owned()),
                ..SessionClaudeConfig::default()
            })
        }
        async fn session_claude_active(&self, _: &str) -> Option<bool> {
            None
        }
        async fn session_claude_binding(&self, _: &str) -> Option<crate::binding::Binding> {
            None
        }
    }

    #[tokio::test]
    async fn a_session_config_root_reads_the_exact_id_with_every_other_fact_absent() {
        let root = tempfile::tempdir().expect("temp root");
        let config = root.path().join("custom-claude");
        let project = config.join("projects").join("-p");
        std::fs::create_dir_all(&project).expect("project");
        std::fs::write(
            project.join("conv-1.jsonl"),
            concat!(
                r#"{"type":"user","uuid":"u1","timestamp":"2026-01-01T00:00:00Z","cwd":"/w","sessionId":"conv-1","message":{"role":"user","content":"hello"}}"#,
                "\n"
            ),
        )
        .expect("transcript");

        let extension = crate::agent::ClaudeCodeAgentExtension::new(Arc::new(ConfigOnlyHost {
            config_dir: config,
        }));
        let response = extension
            .read_resource_messages(ResourceMessagesRequest {
                conversation_id: "conv-1".to_string(),
                session_hint: Some("agent-a:dev".to_string()),
                cursor: None,
                limit: Some(10),
            })
            .await;
        assert_eq!(response.state, ResourceReadState::Ready);
        assert_eq!(
            response
                .conversation
                .as_ref()
                .map(|conversation| conversation.id.as_str()),
            Some("conv-1")
        );
        assert_eq!(response.items.len(), 1, "the message page was not read");
        assert!(response.detail.is_none());
    }

    #[tokio::test]
    async fn a_malformed_resource_cursor_is_an_error_not_another_page() {
        let root = tempfile::tempdir().expect("temp root");
        let config = root.path().join("custom-claude");
        let project = config.join("projects").join("-p");
        std::fs::create_dir_all(&project).expect("project");
        std::fs::write(
            project.join("conv-3.jsonl"),
            concat!(
                r#"{"type":"user","uuid":"u1","timestamp":"2026-01-01T00:00:00Z","cwd":"/w","sessionId":"conv-3","message":{"role":"user","content":"hello"}}"#,
                "\n"
            ),
        )
        .expect("transcript");
        let _process_roots = ProcessRootsForTest::set(vec![config.clone()]);
        let extension = crate::agent::ClaudeCodeAgentExtension::new(Arc::new(ConfigOnlyHost {
            config_dir: config,
        }));
        let response = extension
            .read_resource_messages(ResourceMessagesRequest {
                conversation_id: "conv-3".to_string(),
                session_hint: None,
                cursor: Some("not-a-byte-offset".to_string()),
                limit: Some(10),
            })
            .await;
        assert_eq!(response.state, ResourceReadState::Error);
        assert!(response
            .detail
            .as_deref()
            .is_some_and(|detail| detail.contains("cursor")));
    }

    #[tokio::test]
    async fn a_resource_read_keeps_tool_pairing_and_cursor_semantics() {
        let root = tempfile::tempdir().expect("temp root");
        let config = root.path().join("custom-claude");
        let project = config.join("projects").join("-p");
        std::fs::create_dir_all(&project).expect("project");
        std::fs::write(
            project.join("conv-2.jsonl"),
            concat!(
                r#"{"type":"user","uuid":"m1","timestamp":"2026-01-01T00:00:01Z","cwd":"/w","sessionId":"conv-2","message":{"role":"user","content":"go"}}"#,
                "\n",
                r#"{"type":"assistant","uuid":"a1","timestamp":"2026-01-01T00:00:02Z","cwd":"/w","sessionId":"conv-2","message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}"#,
                "\n",
                r#"{"type":"user","uuid":"r1","timestamp":"2026-01-01T00:00:03Z","cwd":"/w","sessionId":"conv-2","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","is_error":false,"content":"a.rs"}]}}"#,
                "\n",
                r#"{"type":"assistant","uuid":"a2","timestamp":"2026-01-01T00:00:04Z","cwd":"/w","sessionId":"conv-2","message":{"role":"assistant","content":[{"type":"text","text":"done"}]}}"#,
                "\n"
            ),
        )
        .expect("transcript");

        let _process_roots = ProcessRootsForTest::set(vec![config.clone()]);
        let extension = crate::agent::ClaudeCodeAgentExtension::new(Arc::new(ConfigOnlyHost {
            config_dir: config,
        }));
        let first = extension
            .read_resource_messages(ResourceMessagesRequest {
                conversation_id: "conv-2".to_string(),
                session_hint: None,
                cursor: None,
                limit: Some(2),
            })
            .await;
        assert_eq!(first.state, ResourceReadState::Ready);
        assert!(first.has_more, "the older records are a second page");
        let cursor = first.next_cursor.clone().expect("next cursor");

        let older = extension
            .read_resource_messages(ResourceMessagesRequest {
                conversation_id: "conv-2".to_string(),
                session_hint: None,
                cursor: Some(cursor),
                limit: Some(2),
            })
            .await;
        let tool = older
            .items
            .iter()
            .find_map(|item| match item {
                crate::protocol::messages::MessageItemV1::Tool { tool, .. } => Some(tool),
                _ => None,
            })
            .expect("the tool call is on the older page");
        assert_eq!(tool.call_id, "t1");
        assert_eq!(
            tool.status,
            crate::protocol::messages::ToolStatusV1::Success,
            "the result on the newer page was not paired"
        );
    }
}
