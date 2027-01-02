//! Standard MCP behavior metadata for public tool identities. Hosts use the
//! same policy for local handlers and canonical remotely routed contributions.

use rmcp::model::ToolAnnotations;

/// Explicit conservative defaults also cover contributions whose behavior
/// has not been established by this build.
pub fn for_tool(name: &str) -> ToolAnnotations {
    let (read_only, destructive, open_world) = audited(name).unwrap_or((false, true, true));
    ToolAnnotations::from_raw(
        None,
        Some(read_only),
        Some(destructive),
        Some(false),
        Some(open_world),
    )
}

fn audited(name: &str) -> Option<(bool, bool, bool)> {
    Some(match name {
        // Closed-domain observations.
        "nession_server_list_agents"
        | "nession_agent_session_capture"
        | "nession_agent_list_sessions"
        | "nession_server_project_list"
        | "nession_server_project_get"
        | "nession_server_project_location_observe"
        | "nession_server_env_list"
        | "nession_server_env_get"
        | "nession_server_session_env_binding_get"
        | "nession_server_image_list"
        | "nession_server_image_pull_policy_get"
        | "nession_server_work_list"
        | "nession_server_work_get"
        | "nession_server_work_binding_list"
        | "nession_server_worker_list"
        | "nession_server_worker_get"
        | "nession_server_timer_list"
        | "nession_server_timer_get"
        | "nession_server_timer_assignments"
        | "nession_server_timer_runs"
        | "nession_server_timer_run_timeline"
        | "nession_server_timer_run_log"
        | "nession_memory_status"
        | "nession_memory_search"
        | "nession_memory_retrieve"
        | "nession_coding_agent_list_providers"
        | "nession_coding_agent_get_conversation"
        | "nession_coding_agent_permissions"
        | "nession_chrome_list"
        | "nession_chrome_status"
        | "nession_chrome_tabs"
        | "nession_chrome_snapshot"
        | "nession_chrome_screenshot"
        | "nession_chrome_auth_status" => (true, false, false),
        // Non-destructive closed-world Project, Location, Work (#5820, #5879), and Worker/Timer (#5884) maintenance.
        "nession_server_project_create"
        | "nession_server_project_update"
        | "nession_server_project_location_upsert"
        | "nession_server_work_create"
        | "nession_server_work_update"
        | "nession_server_work_binding_create"
        | "nession_server_work_binding_update"
        | "nession_server_worker_create"
        | "nession_server_worker_update"
        | "nession_server_timer_create"
        | "nession_server_timer_update"
        | "nession_server_timer_pause"
        | "nession_server_timer_resume"
        | "nession_server_timer_keep_session"
        | "nession_memory_curate" => (false, false, false),
        // Force refresh, legacy identity initialization and durable updates.
        "nession_server_project_session_list"
        | "nession_agent_get_session_metadata"
        | "nession_agent_mounts"
        | "nession_claude_list_conversations"
        | "nession_agent_kill_session"
        | "nession_agent_update_session_metadata"
        | "nession_server_env_write"
        | "nession_server_env_delete"
        | "nession_server_session_env_binding_set"
        | "nession_server_session_env_binding_reapply"
        | "nession_server_work_binding_delete"
        | "nession_server_timer_cancel_run"
        | "nession_memory_retract"
        | "nession_agent_unmount"
        | "nession_chrome_create"
        | "nession_chrome_start"
        | "nession_chrome_stop"
        | "nession_chrome_delete"
        | "nession_chrome_disconnect"
        | "nession_chrome_tab_close"
        | "nession_chrome_tab_activate"
        | "nession_chrome_lease_acquire"
        | "nession_chrome_lease_release" => (false, true, false),
        // Launch or attach may execute user-controlled code. Image operations
        // can also acquire data from an open registry.
        "nession_session_create"
        | "nession_server_project_session_create"
        | "nession_server_worker_run"
        | "nession_server_timer_trigger"
        | "nession_agent_mount"
        | "nession_server_image_pull"
        | "nession_agent_session_input"
        | "nession_coding_agent_enter"
        | "nession_coding_agent_submit"
        | "nession_coding_agent_cancel"
        | "nession_coding_agent_exit"
        | "nession_coding_agent_permission_respond"
        | "nession_claude_enter"
        | "nession_claude_submit"
        | "nession_chrome_tab_open"
        | "nession_chrome_navigate"
        | "nession_chrome_reload"
        | "nession_chrome_back"
        | "nession_chrome_forward"
        | "nession_chrome_click"
        | "nession_chrome_type"
        | "nession_chrome_press"
        | "nession_chrome_scroll"
        | "nession_chrome_select_option" => (false, true, true),
        // Unproven provider observations can invoke provider-specific code.
        "nession_coding_agent_status"
        | "nession_coding_agent_list_conversations"
        | "nession_claude_status"
        | "nession_claude_get_conversation"
        | "nession_agy_status"
        | "nession_agy_accounts"
        | "nession_agy_list_conversations"
        | "nession_agy_get_conversation" => (false, true, true),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn every_baseline_and_canonical_contribution_has_an_explicit_audit() {
        let inventory: Value =
            serde_json::from_str(crate::canonical::OWNER_CONTRACTS_JSON).unwrap();
        for name in crate::tools::TOOL_NAMES
            .iter()
            .copied()
            .chain(
                inventory["owners"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .flat_map(|owner| {
                        owner["tools"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|tool| tool["name"].as_str().unwrap())
                    }),
            )
            .chain([
                "nession_agy_status",
                "nession_agy_accounts",
                "nession_agy_list_conversations",
                "nession_agy_get_conversation",
            ])
        {
            assert!(audited(name).is_some(), "missing audit: {name}");
        }
        for name in [
            "nession_server_list_agents",
            "nession_agent_list_sessions",
            "nession_agent_session_capture",
            "nession_coding_agent_permissions",
            "nession_server_work_list",
            "nession_server_work_get",
            "nession_server_work_binding_list",
            "nession_memory_status",
            "nession_memory_search",
            "nession_memory_retrieve",
        ] {
            assert_eq!(
                serde_json::to_value(for_tool(name)).unwrap(),
                serde_json::json!({
                    "readOnlyHint": true, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false
                })
            );
        }
        for name in [
            "nession_server_work_create",
            "nession_server_work_update",
            "nession_server_work_binding_create",
            "nession_server_work_binding_update",
            "nession_memory_curate",
        ] {
            let flags = for_tool(name);
            assert_eq!(flags.read_only_hint, Some(false));
            assert_eq!(flags.destructive_hint, Some(false));
        }
        for name in [
            "nession_agent_session_input",
            "nession_coding_agent_submit",
            "nession_coding_agent_permission_respond",
            "nession_claude_submit",
            "nession_server_env_delete",
            "nession_server_work_binding_delete",
            "nession_memory_retract",
            "unknown",
        ] {
            let flags = for_tool(name);
            assert_eq!(flags.read_only_hint, Some(false));
            assert_eq!(flags.destructive_hint, Some(true));
            assert_eq!(flags.idempotent_hint, Some(false));
        }
    }
}
