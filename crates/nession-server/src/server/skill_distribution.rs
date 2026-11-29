//! Distributed product Skill package acquisition (`#4768`).
//!
//! The Server stays capability-agnostic: it never links an Extension crate and
//! never reads a package from a filesystem, a URL or a manually copied
//! directory. An Agent advertises an immutable package in its contribution
//! manifest (owner identity, root, version, digest, file count, size); the
//! Server asks exactly that Agent for exactly those bytes over the canonical
//! authenticated Agent command lane, verifies them, caches them by content
//! identity, and publishes only complete verified packages.
//!
//! ## What "verified" means here
//!
//! A received package is publishable only when **all** of these hold:
//!
//! * the payload identity (`owner_id`, `root_name`, `owner_version`) equals the
//!   announcement it is satisfying;
//! * the payload's declared `content_digest` equals the announced digest;
//! * the decoded bytes digest to that same value, so a reply cannot carry a
//!   different package under the right label;
//! * the file count and byte size equal the announcement's numbers;
//! * the shared package validator accepts the bundle (paths, frontmatter,
//!   Markdown-only, nested roots, limits, reference closure).
//!
//! A digest alone is never treated as trust: it is an integrity claim about
//! bytes that arrived on an authenticated lane from the owner that announced
//! them, and the structural validator runs on every package regardless.
//!
//! ## Bounds
//!
//! Transfers are bounded by the existing package limits ([`MAX_SKILL_FILES`] /
//! [`MAX_SKILL_BYTES`]), the cache by [`MAX_CACHED_PACKAGES`] and
//! [`MAX_CACHED_BYTES`], each request by [`SKILL_FETCH_TIMEOUT`], and a claim is
//! attempted at most [`FETCH_ATTEMPTS`] times with a bounded backoff before the
//! attempt is abandoned with a diagnostic. Concurrent callers never duplicate a
//! fetch for one content identity.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nession_mcp::skills::{
    AnnouncementMismatch, McpSkillPackage, MAX_SKILL_BYTES, MAX_SKILL_FILES, MAX_TRANSFER_BYTES,
};
use nession_protocol::contracts::mcp::v1::{
    McpSkillAnnouncement, McpSkillPackagePayload, McpSkillPackageReply,
};
use serde_json::json;
use tokio::time::timeout;
use tracing::{debug, info, warn};

use crate::server::command_broker::CommandBroker;

/// How long the Server waits for one Agent to deliver a package.
pub const SKILL_FETCH_TIMEOUT: Duration = Duration::from_secs(20);

/// Attempts per claim before the attempt is abandoned with a diagnostic.
pub const FETCH_ATTEMPTS: usize = 3;

/// Backoff between attempts (the last value repeats).
const RETRY_BACKOFF: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(6)];

/// Cache bounds. Both are generous for the one-Skill-per-capability model and
/// still bounded, so a misbehaving fleet cannot grow Server memory without limit.
pub const MAX_CACHED_PACKAGES: usize = 32;
pub const MAX_CACHED_BYTES: u64 = 64 * 1024 * 1024;

/// The identity and integrity one announced package claims.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SkillClaimKey {
    /// The stable capability owner.
    pub owner_id: String,
    /// The Skill root directory name.
    pub root_name: String,
    /// The owner build version that packaged the bytes.
    pub owner_version: String,
    /// `sha256:<64 lowercase hex>` over every packaged path and byte.
    pub content_digest: String,
}

impl SkillClaimKey {
    /// The key one announcement claims.
    pub fn of(announcement: &McpSkillAnnouncement) -> Self {
        Self {
            owner_id: announcement.owner_id.clone(),
            root_name: announcement.root_name.clone(),
            owner_version: announcement.owner_version.clone(),
            content_digest: announcement.content_digest.clone(),
        }
    }

    /// A short diagnostic label.
    pub fn describe(&self) -> String {
        format!(
            "{}@{} ({})",
            self.root_name, self.owner_version, self.content_digest
        )
    }
}

/// The announcement's own shape, which the received bytes must reproduce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkillClaimSize {
    /// Declared file count, including `SKILL.md`.
    pub file_count: u32,
    /// Declared total packaged bytes.
    pub byte_size: u64,
}

impl SkillClaimSize {
    /// The size one announcement claims.
    pub fn of(announcement: &McpSkillAnnouncement) -> Self {
        Self {
            file_count: announcement.file_count,
            byte_size: announcement.byte_size,
        }
    }
}

/// One package identity claimed by at least one registered Agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillClaim {
    /// The claimed identity.
    pub key: SkillClaimKey,
    /// The claimed shape.
    pub size: SkillClaimSize,
    /// Every Agent that advertises this exact identity, in deterministic order.
    pub agents: BTreeSet<String>,
}

impl SkillClaim {
    /// The announcement this claim is the projection of.
    ///
    /// Verification compares a received package against an announcement, so the
    /// Server's internal claim is projected back into that one canonical shape
    /// instead of growing a second comparison of its own.
    pub fn announcement(&self) -> McpSkillAnnouncement {
        McpSkillAnnouncement {
            owner_id: self.key.owner_id.clone(),
            owner_version: self.key.owner_version.clone(),
            root_name: self.key.root_name.clone(),
            content_digest: self.key.content_digest.clone(),
            file_count: self.size.file_count,
            byte_size: self.size.byte_size,
        }
    }
}

/// Why a received package was not publishable.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SkillPayloadError {
    /// The reply declared a different identity than the announcement.
    #[error("package identity does not match the announcement: {0}")]
    IdentityMismatch(String),
    /// The reply's declared digest differs from the announced one.
    #[error("package digest {actual} does not match the announced {expected}")]
    DigestMismatch { expected: String, actual: String },
    /// The bytes digest to something other than the announced value.
    #[error("package bytes digest to {actual}, the announcement says {expected}")]
    ContentMismatch { expected: String, actual: String },
    /// The announced file count or size differs from the delivered package.
    #[error("package shape is {files} files / {bytes} bytes, the announcement says {expected_files} / {expected_bytes}")]
    ShapeMismatch {
        files: usize,
        bytes: u64,
        expected_files: u32,
        expected_bytes: u64,
    },
    /// The bundled files failed the shared package validator.
    #[error("package is not publishable: {0}")]
    Invalid(#[from] nession_mcp::skills::SkillPackageError),
    /// The Agent answered with a stable refusal.
    #[error("{kind}: {message}")]
    Refused { kind: String, message: String },
    /// The Agent did not answer in time.
    #[error("the owning Agent did not answer within {0:?}")]
    Timeout(Duration),
    /// The Agent could not be reached or has no catalog.
    #[error("{0}")]
    Unavailable(String),
}

/// A bounded, content-addressed cache of verified packages plus the set of
/// in-flight fetches.
///
/// The cache is keyed by the full content identity, so two Agents advertising
/// the same bytes share one entry and a version change is a different entry
/// rather than an overwrite.
#[derive(Default)]
pub struct SkillStore {
    inner: Mutex<SkillStoreInner>,
}

#[derive(Default)]
struct SkillStoreInner {
    packages: BTreeMap<SkillClaimKey, Arc<McpSkillPackage>>,
    /// The contributors of each in-flight transfer, shared with late arrivals so
    /// a claim registered while a transfer runs is still tried by it.
    in_flight: BTreeMap<SkillClaimKey, Arc<Mutex<BTreeSet<String>>>>,
    bytes: u64,
}

/// The exclusive right to fetch one package identity, released on drop.
///
/// A future can be cancelled at an await point (a closed connection drops the
/// handler's task, a request deadline aborts it). Without an owner-bound
/// release, that would leave the in-flight marker set forever and permanently
/// block the identity. The guard makes cancellation release the claim too.
pub struct FetchGuard {
    store: Arc<SkillStore>,
    key: SkillClaimKey,
    agents: Arc<Mutex<BTreeSet<String>>>,
    armed: bool,
}

impl FetchGuard {
    /// Every contributor that has joined this transfer so far, in order.
    pub fn agents(&self) -> Vec<String> {
        match self.agents.lock() {
            Ok(agents) => agents.iter().cloned().collect(),
            Err(poisoned) => poisoned.into_inner().iter().cloned().collect(),
        }
    }

    /// Cache the verified package and release the transfer claim.
    pub fn finish(mut self, package: Arc<McpSkillPackage>) {
        self.armed = false;
        self.store.finish_fetch(&self.key, package);
    }
}

impl Drop for FetchGuard {
    fn drop(&mut self) {
        if self.armed {
            self.store.abort_fetch(&self.key);
        }
    }
}

impl SkillStore {
    /// The cached package for this exact identity.
    pub fn package(&self, key: &SkillClaimKey) -> Option<Arc<McpSkillPackage>> {
        let inner = self.lock();
        inner.packages.get(key).cloned()
    }

    /// The cached packages for these identities, in key order.
    pub fn packages(&self, keys: &BTreeSet<SkillClaimKey>) -> Vec<Arc<McpSkillPackage>> {
        let inner = self.lock();
        keys.iter()
            .filter_map(|key| inner.packages.get(key).cloned())
            .collect()
    }

    /// Claim the exclusive right to fetch one identity.
    ///
    /// Returns `None` when the package is cached or another caller owns the
    /// fetch; in the latter case this claim's contributors join the running
    /// transfer, so an Agent that registers mid-flight is still tried.
    pub fn begin_fetch(self: &Arc<Self>, claim: &SkillClaim) -> Option<FetchGuard> {
        let mut inner = self.lock();
        if inner.packages.contains_key(&claim.key) {
            return None;
        }
        if let Some(agents) = inner.in_flight.get(&claim.key) {
            match agents.lock() {
                Ok(mut agents) => agents.extend(claim.agents.iter().cloned()),
                Err(poisoned) => poisoned.into_inner().extend(claim.agents.iter().cloned()),
            }
            return None;
        }
        let agents = Arc::new(Mutex::new(claim.agents.clone()));
        inner
            .in_flight
            .insert(claim.key.clone(), Arc::clone(&agents));
        Some(FetchGuard {
            store: Arc::clone(self),
            key: claim.key.clone(),
            agents,
            armed: true,
        })
    }

    /// Store a verified package and release its fetch claim.
    ///
    /// A package is cached only while it fits the cache bounds; retention is
    /// bounded, and an over-budget package is reported rather than evicting a
    /// different capability's verified knowledge silently.
    pub fn finish_fetch(&self, key: &SkillClaimKey, package: Arc<McpSkillPackage>) {
        let mut inner = self.lock();
        inner.in_flight.remove(key);
        let size = package.byte_size();
        if inner.packages.len() >= MAX_CACHED_PACKAGES
            || inner.bytes.saturating_add(size) > MAX_CACHED_BYTES
        {
            warn!(
                skill = %key.describe(),
                cached = inner.packages.len(),
                cached_bytes = inner.bytes,
                "MCP verified a package but the bounded Skill cache is full; not publishing it"
            );
            return;
        }
        if let Some(previous) = inner.packages.insert(key.clone(), package) {
            inner.bytes = inner.bytes.saturating_sub(previous.byte_size());
        }
        inner.bytes = inner.bytes.saturating_add(size);
    }

    /// Release a fetch claim without caching anything.
    pub fn abort_fetch(&self, key: &SkillClaimKey) {
        self.lock().in_flight.remove(key);
    }

    /// Drop every cached package no longer claimed by a current registration.
    ///
    /// This is what makes removal immediate: an uninstall or an Agent deletion
    /// revokes publication even though the bytes were cached and verified.
    pub fn retain(&self, keys: &BTreeSet<SkillClaimKey>) -> usize {
        let mut inner = self.lock();
        let stale: Vec<SkillClaimKey> = inner
            .packages
            .keys()
            .filter(|key| !keys.contains(*key))
            .cloned()
            .collect();
        for key in &stale {
            if let Some(package) = inner.packages.remove(key) {
                inner.bytes = inner.bytes.saturating_sub(package.byte_size());
            }
        }
        stale.len()
    }

    /// The number of verified cached packages.
    pub fn len(&self) -> usize {
        self.lock().packages.len()
    }

    /// Whether the cache holds no verified package.
    pub fn is_empty(&self) -> bool {
        self.lock().packages.is_empty()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SkillStoreInner> {
        match self.inner.lock() {
            Ok(inner) => inner,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

/// Ask one Agent for the exact package its announcement claims.
///
/// The request names the Agent explicitly, exactly like a contributed Tool call;
/// there is no fallback to another Agent and no filesystem or URL source.
pub async fn fetch_from_agent(
    broker: &CommandBroker,
    agent_id: &str,
    claim: &SkillClaim,
) -> Result<McpSkillPackagePayload, SkillPayloadError> {
    let request_id = uuid::Uuid::new_v4().to_string();
    let payload = json!({
        "request_id": request_id,
        "agent_id": agent_id,
        "owner_id": claim.key.owner_id,
        "root_name": claim.key.root_name,
        "owner_version": claim.key.owner_version,
        "content_digest": claim.key.content_digest,
    });
    let receiver = broker
        .send_command(agent_id, "agent.mcp.skill.fetch", &request_id, payload)
        .await;
    let response = match timeout(SKILL_FETCH_TIMEOUT, receiver).await {
        Ok(Ok(response)) => response,
        Ok(Err(_)) => {
            return Err(SkillPayloadError::Unavailable(format!(
                "Agent '{agent_id}' disconnected before delivering the package"
            )))
        }
        Err(_) => {
            broker.expire_pending(agent_id, &request_id).await;
            return Err(SkillPayloadError::Timeout(SKILL_FETCH_TIMEOUT));
        }
    };
    let reply: McpSkillPackageReply = serde_json::from_value(response).map_err(|error| {
        SkillPayloadError::Unavailable(format!(
            "Agent '{agent_id}' answered outside the package contract: {error}"
        ))
    })?;
    match (reply.success, reply.package, reply.error) {
        (true, Some(package), _) => Ok(package),
        (false, _, Some(error)) => Err(SkillPayloadError::Refused {
            kind: error.kind,
            message: error.message,
        }),
        (true, None, _) => Err(SkillPayloadError::Unavailable(format!(
            "Agent '{agent_id}' reported success without a package"
        ))),
        (false, _, None) => Err(SkillPayloadError::Refused {
            kind: "backend".to_string(),
            message: format!("Agent '{agent_id}' refused the package without a reason"),
        }),
    }
}

/// Verify a received payload against the announcement that requested it.
pub fn verify_payload(
    payload: &McpSkillPackagePayload,
    claim: &SkillClaim,
) -> Result<Arc<McpSkillPackage>, SkillPayloadError> {
    // The reply's own declaration must name the claimed identity before its
    // bytes are worth decoding; whether the decoded bytes *are* that package is
    // decided by the one comparator every fetcher and host shares.
    if payload.content_digest != claim.key.content_digest {
        return Err(SkillPayloadError::DigestMismatch {
            expected: claim.key.content_digest.clone(),
            actual: payload.content_digest.clone(),
        });
    }
    let package = McpSkillPackage::from_payload(payload)?.validate()?;
    let files = package.file_count();
    let bytes = package.byte_size();
    if files > MAX_SKILL_FILES || bytes > MAX_SKILL_BYTES {
        return Err(SkillPayloadError::ShapeMismatch {
            files,
            bytes,
            expected_files: claim.size.file_count,
            expected_bytes: claim.size.byte_size,
        });
    }
    package
        .satisfies(&claim.announcement())
        .map_err(|mismatch| match mismatch {
            AnnouncementMismatch::Identity { actual, .. } => {
                SkillPayloadError::IdentityMismatch(actual)
            }
            AnnouncementMismatch::Digest { expected, actual } => {
                SkillPayloadError::ContentMismatch { expected, actual }
            }
            AnnouncementMismatch::FileCount { .. } | AnnouncementMismatch::ByteSize { .. } => {
                SkillPayloadError::ShapeMismatch {
                    files,
                    bytes,
                    expected_files: claim.size.file_count,
                    expected_bytes: claim.size.byte_size,
                }
            }
        })?;
    Ok(Arc::new(package))
}

/// Fetch, verify and cache one claim, retrying a bounded number of times.
///
/// Every Agent that advertises the identity is tried in deterministic order on
/// each attempt, so one offline contributor does not prevent a verified package
/// from an identical online one. The store's in-flight marker is always
/// released, including on failure, so a later registration can try again.
pub async fn acquire_claim(
    broker: Arc<CommandBroker>,
    guard: FetchGuard,
    claim: SkillClaim,
    attempts: usize,
) -> Option<Arc<McpSkillPackage>> {
    // A package above the transfer bound cannot traverse the internal lane in
    // one message; asking for it would kill the peer's connection instead of
    // producing a diagnosis. Refuse it here, where the claim is already known.
    // The guard's drop releases the in-flight marker on every path.
    if claim.size.byte_size > MAX_TRANSFER_BYTES {
        warn!(
            skill = %claim.key.describe(),
            bytes = claim.size.byte_size,
            bound = MAX_TRANSFER_BYTES,
            "MCP cannot transfer this Skill package: it is above the internal transfer bound"
        );
        return None;
    }
    let attempts = attempts.max(1);
    for attempt in 0..attempts {
        // Re-read each round: another registration may have joined mid-flight.
        for agent_id in guard.agents() {
            match fetch_from_agent(&broker, &agent_id, &claim).await {
                Ok(payload) => match verify_payload(&payload, &claim) {
                    Ok(package) => {
                        debug!(
                            skill = %claim.key.describe(),
                            agent = %agent_id,
                            files = package.file_count(),
                            bytes = package.byte_size(),
                            "MCP verified a distributed Skill package"
                        );
                        guard.finish(Arc::clone(&package));
                        return Some(package);
                    }
                    Err(error) => warn!(
                        skill = %claim.key.describe(),
                        agent = %agent_id,
                        reason = %error,
                        "MCP refused a delivered Skill package"
                    ),
                },
                Err(error) => debug!(
                    skill = %claim.key.describe(),
                    agent = %agent_id,
                    reason = %error,
                    "MCP could not obtain a Skill package from this contributor"
                ),
            }
        }
        if attempt + 1 < attempts {
            let backoff = RETRY_BACKOFF
                .get(attempt)
                .or_else(|| RETRY_BACKOFF.last())
                .copied()
                .unwrap_or_default();
            tokio::time::sleep(backoff).await;
        }
    }
    warn!(
        skill = %claim.key.describe(),
        contributors = ?guard.agents(),
        "MCP could not obtain a verified Skill package; the capability keeps its Tools but publishes no Skill"
    );
    info!(
        skill = %claim.key.describe(),
        "re-registration or the next manifest update retries this package"
    );
    None
}

/// Re-encode a verified package for a downstream host (`server.mcp.skill.get`).
pub fn package_payload(package: &McpSkillPackage) -> McpSkillPackagePayload {
    package.to_payload()
}

#[cfg(test)]
mod tests {
    use super::*;
    use nession_mcp::skills::{McpSkillContribution, McpSkillFile};

    fn announcement(root: &str) -> McpSkillAnnouncement {
        let bundle = McpSkillContribution {
            owner_id: "claude-code".to_string(),
            owner_version: "1.1.0".to_string(),
            root_name: root.to_string(),
            approved_files: vec![
                McpSkillFile::new(
                    "SKILL.md",
                    format!("---\nname: {root}\ndescription: Use {root}\n---\n\n# {root}\n")
                        .into_bytes(),
                ),
                McpSkillFile::new("references/guide.md", b"# Guide\n".to_vec()),
            ],
        };
        let package = bundle.validate().expect("bundle");
        McpSkillAnnouncement {
            owner_id: package.owner_id().to_string(),
            owner_version: package.owner_version().to_string(),
            root_name: package.root_name().to_string(),
            content_digest: package.content_digest(),
            file_count: u32::try_from(package.file_count()).expect("fits"),
            byte_size: package.byte_size(),
        }
    }

    fn claim(root: &str) -> SkillClaim {
        let announcement = announcement(root);
        SkillClaim {
            key: SkillClaimKey::of(&announcement),
            size: SkillClaimSize::of(&announcement),
            agents: BTreeSet::from(["agent-a".to_string()]),
        }
    }

    fn verified(claim: &SkillClaim) -> Arc<McpSkillPackage> {
        let bundle = McpSkillContribution {
            owner_id: claim.key.owner_id.clone(),
            owner_version: claim.key.owner_version.clone(),
            root_name: claim.key.root_name.clone(),
            approved_files: vec![
                McpSkillFile::new(
                    "SKILL.md",
                    format!(
                        "---\nname: {}\ndescription: Use {}\n---\n\n# {}\n",
                        claim.key.root_name, claim.key.root_name, claim.key.root_name
                    )
                    .into_bytes(),
                ),
                McpSkillFile::new("references/guide.md", b"# Guide\n".to_vec()),
            ],
        };
        Arc::new(bundle.validate().expect("bundle"))
    }

    #[test]
    fn a_verified_payload_must_reproduce_identity_digest_and_shape() {
        let claim = claim("nession-claude");
        let package = verified(&claim);
        assert_eq!(package.content_digest(), claim.key.content_digest);
        let payload = package.to_payload();
        assert!(verify_payload(&payload, &claim).is_ok());

        let mut wrong_identity = payload.clone();
        wrong_identity.owner_version = "9.9.9".to_string();
        assert!(matches!(
            verify_payload(&wrong_identity, &claim),
            Err(SkillPayloadError::IdentityMismatch(_))
        ));

        let mut wrong_digest = payload.clone();
        wrong_digest.content_digest = format!("sha256:{}", "0".repeat(64));
        assert!(matches!(
            verify_payload(&wrong_digest, &claim),
            Err(SkillPayloadError::DigestMismatch { .. })
        ));

        // The right label with different bytes is the attack this check exists
        // for: the declared digest still matches, but the content does not.
        let mut substituted = payload.clone();
        let guide = substituted
            .files
            .iter_mut()
            .find(|file| file.path == "references/guide.md")
            .expect("the bundle has a reference");
        guide.content_base64 =
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, b"# Other\n");
        assert!(matches!(
            verify_payload(&substituted, &claim),
            Err(SkillPayloadError::ContentMismatch { .. })
        ));

        let mut wrong_size = claim;
        wrong_size.size.file_count += 1;
        assert!(matches!(
            verify_payload(&payload, &wrong_size),
            Err(SkillPayloadError::ShapeMismatch { .. })
        ));
    }

    #[test]
    fn the_store_deduplicates_and_revokes_by_identity() {
        let store = Arc::new(SkillStore::default());
        let claim = claim("nession-claude");
        let guard = store
            .begin_fetch(&claim)
            .expect("first fetch owns the claim");
        assert!(
            store.begin_fetch(&claim).is_none(),
            "a concurrent caller must not duplicate the transfer"
        );
        guard.finish(verified(&claim));
        assert_eq!(store.len(), 1);
        assert!(store.begin_fetch(&claim).is_none(), "cached already");
        assert!(store.package(&claim.key).is_some());

        // A different version is a different identity, not an overwrite.
        let mut other = claim;
        other.key.owner_version = "2.0.0".to_string();
        let guard = store.begin_fetch(&other).expect("a new identity fetches");
        drop(guard);
        assert_eq!(store.len(), 1);

        // Revocation drops the cached bytes immediately.
        assert_eq!(store.retain(&BTreeSet::new()), 1);
        assert!(store.is_empty());
    }

    #[test]
    fn an_aborted_fetch_can_be_retried() {
        let store = Arc::new(SkillStore::default());
        let claim = claim("nession-claude");
        let guard = store.begin_fetch(&claim).expect("owns the fetch");
        assert!(store.begin_fetch(&claim).is_none());
        // Dropping the guard is what cancellation does; the identity must be
        // fetchable again rather than blocked forever.
        drop(guard);
        assert!(
            store.begin_fetch(&claim).is_some(),
            "the claim was released"
        );
    }

    #[test]
    fn a_registration_that_arrives_mid_flight_joins_the_transfer() {
        let store = Arc::new(SkillStore::default());
        let claim = claim("nession-claude");
        let guard = store.begin_fetch(&claim).expect("owns the fetch");
        let mut second = claim;
        second.agents = BTreeSet::from(["agent-b".to_string()]);
        assert!(
            store.begin_fetch(&second).is_none(),
            "one transfer per identity"
        );
        assert_eq!(
            guard.agents(),
            vec!["agent-a".to_string(), "agent-b".to_string()],
            "the second contributor is tried by the running transfer"
        );
    }
}
