//! Bounded tmux queries for MCP-facing Session observations (#4860).
//!
//! Capture and scoped input share this bound so a hung tmux server cannot park
//! an MCP request for its whole deadline. The MCP request deadline remains the
//! outer bound; this one gives the failure a precise, fast answer.

use std::time::Duration;

use anyhow::Result;

/// One tmux query's bound.
pub(crate) const TMUX_QUERY_TIMEOUT: Duration = Duration::from_secs(10);

/// Await one tmux query, failing with an explicit `unavailable:` error rather
/// than parking the caller indefinitely.
pub(crate) async fn bounded<T>(
    future: impl std::future::Future<Output = Result<T>>,
    what: &'static str,
) -> Result<T> {
    match tokio::time::timeout(TMUX_QUERY_TIMEOUT, future).await {
        Ok(result) => result,
        Err(_) => anyhow::bail!(
            "unavailable: {what} did not answer within {} seconds",
            TMUX_QUERY_TIMEOUT.as_secs()
        ),
    }
}
