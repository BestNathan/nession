//! Agent-local authentication component for the Chrome adapter.

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod pairing;

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod endpoint;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod installation;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod local;
