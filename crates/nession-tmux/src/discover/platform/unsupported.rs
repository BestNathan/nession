//! Discovery evidence on platforms without a native adapter.
//!
//! Discovery fails closed here: a candidate may be enumerated and probed, but
//! no server can become `Live` because listener/process identity is not
//! observable. The platform is reported as unsupported rather than guessed.

use std::path::Path;

use super::{ProcessFacts, VerifiedFacts, VerifyError};

pub(crate) const NAME: &str = "unsupported";

pub(crate) fn inspect_process(pid: u32) -> Result<ProcessFacts, VerifyError> {
    Err(VerifyError::Unsupported(format!(
        "process identity is not observable on this platform (pid {pid})"
    )))
}

pub(crate) fn verify_listener(_pid: u32, _socket: &Path) -> Result<VerifiedFacts, VerifyError> {
    Err(VerifyError::Unsupported(
        "listener association is not observable on this platform".to_string(),
    ))
}
