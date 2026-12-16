//! Agent-local authentication component for the Chrome adapter.

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod pairing;
