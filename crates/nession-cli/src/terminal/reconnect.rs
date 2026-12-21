//! Bounded reconnect policy, pinned connection context, and liveness timeouts
//! (`#4695` Phase 5).
//!
//! - Pins the initial resolved `(server_url, auth_token, session_id,
//!   session_name, policy, subscription_id)` for the entire attach/recovery
//!   lifetime so later mutations to live Profile config never redirect an
//!   active Session.
//! - Enforces finite retry attempts and bounded exponential backoff.
//! - Respects route policy: `Auto` may switch between P2P and Relay; forced
//!   `P2p` and `Relay` never cross route families.

use std::time::Duration;

/// Default maximum reconnect attempts after an established session drops.
pub const DEFAULT_MAX_RECONNECT_ATTEMPTS: usize = 5;
/// Base backoff delay before the first reconnect attempt.
pub const DEFAULT_RECONNECT_BASE_DELAY: Duration = Duration::from_millis(250);
/// Maximum backoff cap between reconnect attempts.
pub const DEFAULT_RECONNECT_MAX_DELAY: Duration = Duration::from_secs(4);
/// Interval between client-side WebSocket heartbeat pings.
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);
/// Maximum silence before a connection is treated as half-open.
pub const LIVENESS_TIMEOUT: Duration = Duration::from_secs(30);

/// Finite, cancellable reconnect policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReconnectPolicy {
    pub max_attempts: usize,
    pub base_delay: Duration,
    pub max_delay: Duration,
    pub heartbeat_interval: Duration,
    pub liveness_timeout: Duration,
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self {
            max_attempts: DEFAULT_MAX_RECONNECT_ATTEMPTS,
            base_delay: DEFAULT_RECONNECT_BASE_DELAY,
            max_delay: DEFAULT_RECONNECT_MAX_DELAY,
            heartbeat_interval: HEARTBEAT_INTERVAL,
            liveness_timeout: LIVENESS_TIMEOUT,
        }
    }
}

impl ReconnectPolicy {
    /// Compute the bounded exponential backoff for 1-indexed `attempt`.
    pub fn backoff_for_attempt(&self, attempt: usize) -> Duration {
        let shift = u32::try_from(attempt.saturating_sub(1).min(10)).unwrap_or(10);
        let factor = 1u32.checked_shl(shift).unwrap_or(u32::MAX);
        self.base_delay.saturating_mul(factor).min(self.max_delay)
    }
}

/// Connection identity pinned at initial attach for the full recovery lifetime.
///
/// Later edits to the user's live CLI Profile store never mutate these values.
#[derive(Debug, Clone)]
pub struct PinnedAttachContext {
    pub server_url: String,
    pub auth_token: String,
    pub session_id: String,
    pub session_name: String,
    pub subscription_id: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_backoff_is_bounded_and_monotonic() {
        let policy = ReconnectPolicy::default();
        assert_eq!(policy.backoff_for_attempt(1), Duration::from_millis(250));
        assert_eq!(policy.backoff_for_attempt(2), Duration::from_millis(500));
        assert_eq!(policy.backoff_for_attempt(3), Duration::from_secs(1));
        assert_eq!(policy.backoff_for_attempt(4), Duration::from_secs(2));
        assert_eq!(policy.backoff_for_attempt(5), Duration::from_secs(4));
        assert_eq!(policy.backoff_for_attempt(9), Duration::from_secs(4));
    }
}
