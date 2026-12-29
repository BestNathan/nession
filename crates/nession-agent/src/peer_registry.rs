//! Agent peer OCI source grants and Agent-to-Agent fetch wiring (#4091).
//!
//! The host-independent discovery control plane lives in
//! [`nession_erofs::cache::discovery`]; this adapter is the Agent's thin
//! Nession-specific wiring: a bounded holder of **repository-scoped peer grants**
//! ([`ScopedPeerGrants`]) that the Agent presents through the same verified
//! distribution engine the normal local-cache/Sandbox preparation path uses.
//!
//! Identity is reused from the Agent's inbound P2P token ([`crate::p2p_auth`]) and
//! the #4090 read-only Registry adapter ([`crate::registry`]): a peer grant is a
//! short-lived scoped credential bound to one source authority/repository, never
//! a global Server bearer. Possessing a digest or another Session's private image
//! confers no access — the source's repository reachability fence decides reads.
//!
//! No arbitrary inbound/public peer Registry listener is opened here: the Agent
//! only mounts the explicitly enabled read-only Registry (#4090) and otherwise
//! fetches outbound from approved candidates, failing closed to an alternate
//! authorized OCI source for the same pinned digest.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use nession_erofs::cache::discovery::{ImageSource, SourceCredentialProvider, SourceKind};

/// A bounded holder of repository-scoped peer bearer grants.
///
/// Each grant is bound to one `(origin, repository)` pair; a lookup for any other
/// source returns `None` (fail closed). The holder never stores a global Server
/// credential and never returns a peer's token for a different authority. `Debug`
/// is redacted so no token is ever exposed in a diagnostic.
#[derive(Default, Clone)]
pub struct ScopedPeerGrants {
    grants: Arc<Mutex<HashMap<(String, String), String>>>,
}

impl ScopedPeerGrants {
    /// An empty holder (no grant for any source).
    pub fn new() -> Self {
        Self::default()
    }

    /// Bind one scoped bearer grant to an exact source authority/repository.
    pub fn grant(
        &self,
        origin: impl Into<String>,
        repository: impl Into<String>,
        token: impl Into<String>,
    ) {
        self.grants
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert((origin.into(), repository.into()), token.into());
    }

    /// Revoke every grant for one source authority (for example a revoked peer).
    pub fn revoke_origin(&self, origin: &str) {
        self.grants
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|(source_origin, _), _| source_origin != origin);
    }
}

impl SourceCredentialProvider for ScopedPeerGrants {
    fn grant_token(&self, origin: &str, repository: &str) -> Option<String> {
        self.grants
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&(origin.to_string(), repository.to_string()))
            .cloned()
    }
}

impl fmt::Debug for ScopedPeerGrants {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.grants.lock().map(|grants| grants.len()).unwrap_or(0);
        formatter
            .debug_struct("ScopedPeerGrants")
            .field("grants", &count)
            .field("tokens", &"<redacted>")
            .finish()
    }
}

/// Build one approved peer candidate over a scoped grant holder.
pub fn peer_source(
    origin: impl Into<String>,
    repository: impl Into<String>,
    grants: Arc<ScopedPeerGrants>,
) -> anyhow::Result<ImageSource> {
    ImageSource::new(origin, repository, SourceKind::Peer, grants)
}
