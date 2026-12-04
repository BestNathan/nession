//! `directory` contracts — see [`super`](self::super) for the layout rule.
//!
//! `agent.directory.list` is the Agent's read-only, bounded directory-navigation
//! capability. It is deliberately not `agent.file.list`:
//!
//! * `agent.file.list` is a peer-to-peer file-browser operation. It has no
//!   Server-addressed target, returns files as well as directories, and has no
//!   result bound. A browser cannot ask it "which directories exist on Agent X"
//!   without first knowing that Agent's private socket.
//! * This unit is answered on the Agent's central-server connection, so the
//!   Server can target one explicit Agent, and its result is a directory-only,
//!   limit-bound listing whose truncation is stated rather than implied.
//!
//! The entries reuse [`FileEntry`](crate::contracts::file::v1::FileEntry): a
//! directory has the same host identity in both contracts, and a second shape
//! would be a second answer to what a directory is. The operation is generic —
//! Project Existing Locations is its first consumer, not its owner.

pub mod v1;

#[cfg(test)]
mod tests;
