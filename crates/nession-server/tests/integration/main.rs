// Single harness for all nession-server integration tests.
// cargo discovers this automatically and names the target `integration`.

mod agent_address_update_race;
mod agent_delete_race;
mod agent_lifecycle;
mod agent_registry;
mod command_broker;
mod db;
mod full_stack;
mod handler;
mod handoff;
mod image_build_restart;
mod mcp;
mod mcp_release;
mod offline_grace;
mod probe_sweep;
mod registry_boundary;
mod relay;
mod runtime_telemetry;
mod sandbox_policy_defaults;
mod session_command;
mod session_events_system;
mod session_registry;
mod telemetry_capability;
mod timer_definitions;
mod timer_execution;
mod timer_session_executor;
mod websocket;
mod work_v1;
mod worker_v1;

// ── Shared helpers ───────────────────────────────────────────────────────────

// current_timestamp: defined in both websocket.rs and full_stack.rs (byte-identical).
// Extract to crate root, delete the duplicates, and trim unused std::time imports.
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) fn current_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
