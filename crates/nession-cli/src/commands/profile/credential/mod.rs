//! `nession profile credential set|clear <name>` and
//! `cleanup-legacy-probe` leaf handlers.
//!
//! Secrets arrive only through a masked terminal prompt or one line of stdin
//! (`--stdin`) — never as argv. Output, errors and the profile TOML stay
//! secret-free; the bytes live in [`crate::profile::credential`].

pub mod cleanup_legacy_probe;
pub mod clear;
pub mod set;
