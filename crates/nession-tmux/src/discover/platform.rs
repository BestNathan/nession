//! Platform evidence for a discovered tmux server.
//!
//! Discovery requires two independent facts before a candidate becomes
//! routable: the answering process is the tmux server the caller addressed,
//! and that process really holds the addressed socket listener. The tmux
//! answer alone is a claim; these readers turn it into verified OS evidence.
//! A platform that cannot supply the evidence says so instead of guessing.

use std::path::PathBuf;

#[cfg(target_os = "linux")]
#[path = "platform/linux.rs"]
mod imp;
#[cfg(target_os = "macos")]
#[path = "platform/macos.rs"]
mod imp;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
#[path = "platform/unsupported.rs"]
mod imp;

pub(crate) use imp::NAME;

/// Verified process facts, without a listener association.
#[derive(Debug, Clone)]
pub(crate) struct ProcessFacts {
    pub pid: u32,
    pub uid: u32,
    pub start_token: String,
    pub boot_token: String,
    pub pid_namespace: Option<String>,
    pub executable: PathBuf,
}

/// Verified process facts plus how the listener association was proven.
#[derive(Debug, Clone)]
pub(crate) struct VerifiedFacts {
    pub pid: u32,
    pub uid: u32,
    pub start_token: String,
    pub boot_token: String,
    pub pid_namespace: Option<String>,
    pub executable: PathBuf,
    pub listener_evidence: super::ListenerEvidence,
}

impl From<ProcessFacts> for VerifiedFacts {
    fn from(facts: ProcessFacts) -> Self {
        Self {
            pid: facts.pid,
            uid: facts.uid,
            start_token: facts.start_token,
            boot_token: facts.boot_token,
            pid_namespace: facts.pid_namespace,
            executable: facts.executable,
            listener_evidence: super::ListenerEvidence::ProcFdInode,
        }
    }
}

/// Why identity could not be verified.
#[derive(Debug, Clone)]
pub(crate) enum VerifyError {
    /// The OS refused access to the process or socket.
    Denied(String),
    /// The process is gone (or a zombie).
    Gone(String),
    /// The process exists but is not tmux.
    NotTmux(String),
    /// The process does not provably hold the addressed socket.
    NoListenerAssociation(String),
    /// The platform cannot supply the required evidence.
    Unsupported(String),
    /// The evidence could not be read for a transient reason.
    Unavailable(String),
}

impl VerifyError {
    pub(crate) fn state(&self) -> super::ProbeState {
        match self {
            Self::Denied(_) => super::ProbeState::Denied,
            Self::Gone(_) => super::ProbeState::NotListening,
            Self::NotTmux(_) | Self::NoListenerAssociation(_) => super::ProbeState::Unverified,
            Self::Unsupported(_) => super::ProbeState::Unsupported,
            Self::Unavailable(_) => super::ProbeState::Unavailable,
        }
    }

    pub(crate) fn reason(&self) -> String {
        match self {
            Self::Denied(reason)
            | Self::Gone(reason)
            | Self::NotTmux(reason)
            | Self::NoListenerAssociation(reason)
            | Self::Unsupported(reason)
            | Self::Unavailable(reason) => reason.clone(),
        }
    }
}

/// Read the process identity if, and only if, the platform can prove it.
pub(crate) fn inspect_process(pid: u32) -> Result<ProcessFacts, VerifyError> {
    imp::inspect_process(pid)
}

/// Prove that `pid` holds the listener at `socket`.
pub(crate) fn verify_listener(
    pid: u32,
    socket: &std::path::Path,
) -> Result<VerifiedFacts, VerifyError> {
    imp::verify_listener(pid, socket)
}
