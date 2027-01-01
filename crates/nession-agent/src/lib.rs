//! nession-agent – distributed tmux agent.
//!
//! The agent runs on a machine with tmux and:
//! - Accepts P2P WebSocket connections from CLI clients (the agent server)
//! - Connects to the central nession-server for discovery and coordination
//! - Sends periodic heartbeats with session metrics
//! - Watches for tmux session changes and syncs them to the server

pub mod agy_binding;
pub mod agy_session_context;
#[cfg(unix)]
pub mod agy_session_host;
pub mod ai_context;
pub mod claude_binding;
pub mod claude_control;
pub mod claude_session_context;
#[cfg(unix)]
pub mod claude_session_host;
#[cfg(unix)]
pub mod codex_session_host;
pub mod coding_agent;
pub mod coding_agent_observer;
#[cfg(unix)]
pub mod coding_agent_pty;
pub mod config;
pub mod connection;
pub mod env;
pub mod erofs_cache;
pub mod erofs_readiness;
pub mod execution;
pub mod extension;
pub mod fs;
pub mod git_execution;
pub mod git_telemetry;
pub mod identity;
pub mod location_worktree;
pub mod managed_session;
pub mod mcp_call;
pub mod mcp_config;
pub mod memory;
pub mod memory_runtime;
pub mod mount_store;
pub mod netdetect;
pub mod netwatch;
pub mod p2p_auth;
pub mod peer_registry;
pub mod protocol;
pub mod registry;
pub mod runtime;
pub mod sandbox_images;
pub mod sandbox_runtime;
pub mod server;
pub mod session;
pub mod session_created;
pub mod session_env;
pub mod session_image_mounts;
pub mod skills;
pub mod stream;
pub mod sync;
pub mod telemetry_controller;
pub mod timer;
pub mod tmux;
pub mod token;
pub mod workspace_manager;
pub mod workspace_trust;

#[cfg(test)]
mod test_support;
