//! P2: Conditional ACP capability negotiation and TUI/ACP ownership fence (#4873).
//!
//! ## Safety & ownership invariants
//!
//! - Managed ACP (`agy acp --stdio`) is used for programmatic Coding Agent
//!   `enter` and is never launched for read-only history or status queries.
//!   History browsing (P1) NEVER launches ACP or calls `session/load`.
//! - No upstream proof currently establishes that a native `agy` TUI attaches to
//!   the same ACP process (unlike Codex co-presence). Therefore:
//!   - Simultaneous same-conversation mutation or silent takeover is forbidden.
//!   - An idle native TUI is **not** an ACP writer grant.
//!   - Without an authoritative ownership fence, cross-runtime mutation is
//!     refused with an explicit `OwnershipBlocked` / `Unsupported` outcome.
//! - Pending dangerous permission prompts are NEVER approved automatically.
//! - Protocol stdout JSON-RPC is kept strictly separate from stderr.
//! - Authentication methods advertised by ACP `initialize` are intentionally
//!   ignored: authentication is exclusively native and user-owned.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::binding::AgyBindingState;
use crate::process::ObservedAgyProcess;

/// Explicit permission policy for conditional ACP interactions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpPermissionPolicy {
    /// Never auto-approve pending dangerous tool/action requests.
    NeverAutoApprove,
}

/// Verified ACP server capabilities parsed from a bounded `initialize` reply.
///
/// Intentionally omits upstream `authMethods` / `auth` fields so Nession never
/// surfaces or triggers authentication flows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpNegotiatedCapabilities {
    pub protocol_version: u32,
    pub server_name: Option<String>,
    pub server_version: Option<String>,
    pub load_session: bool,
    pub session_list: bool,
    pub session_load: bool,
    pub session_resume: bool,
    pub session_close: bool,
    pub prompt_image: bool,
    pub prompt_audio: bool,
    pub prompt_embedded_context: bool,
}

/// Parse a single JSON-RPC 2.0 `initialize` response line from `agy acp --stdio`.
pub fn parse_acp_initialize_response(
    stdout_line: &str,
) -> Result<AcpNegotiatedCapabilities, String> {
    let val: Value =
        serde_json::from_str(stdout_line.trim()).map_err(|_| "acp_invalid_jsonrpc".to_string())?;
    let Some(result) = val.get("result").and_then(Value::as_object) else {
        return Err("acp_missing_initialize_result".to_string());
    };

    let protocol_version = result
        .get("protocolVersion")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(|| "acp_missing_protocol_version".to_string())?;

    let agent_info = result.get("agentInfo").and_then(Value::as_object);
    let server_name = agent_info
        .and_then(|m| m.get("name"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let server_version = agent_info
        .and_then(|m| m.get("version"))
        .and_then(Value::as_str)
        .map(str::to_string);

    let caps = result.get("agentCapabilities").and_then(Value::as_object);
    let load_session = caps
        .and_then(|c| c.get("loadSession").or_else(|| c.get("load_session")))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let sess_caps = caps
        .and_then(|c| {
            c.get("sessionCapabilities")
                .or_else(|| c.get("session_capabilities"))
        })
        .and_then(Value::as_object);

    let has_cap = |key: &str| sess_caps.is_some_and(|m| m.contains_key(key));

    let prompt_caps = caps
        .and_then(|c| c.get("promptCapabilities"))
        .and_then(Value::as_object);
    let prompt_bool = |key: &str| {
        prompt_caps
            .and_then(|m| m.get(key))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };

    Ok(AcpNegotiatedCapabilities {
        protocol_version,
        server_name,
        server_version,
        load_session,
        session_list: has_cap("list"),
        session_load: has_cap("load"),
        session_resume: has_cap("resume"),
        session_close: has_cap("close"),
        prompt_image: prompt_bool("image"),
        prompt_audio: prompt_bool("audio"),
        prompt_embedded_context: prompt_bool("embeddedContext"),
    })
}

/// Explicit target identity required before any conditional ACP mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpMutationTarget {
    pub session_id: String,
    pub session_instance_id: String,
    pub conversation_id: String,
}

/// Fail-closed ownership decision for a requested ACP mutation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum AcpOwnershipDecision {
    /// Mutation refused: native TUI process is live (even if idle) and
    /// TUI/ACP co-presence is unproven.
    BlockedNativeTuiLive { reason: String },
    /// Mutation refused: requested instance/conversation does not match
    /// authoritative Session state.
    RejectedStaleOrForeignTarget { reason: String },
    /// Mutation refused: upstream runtime capability or co-presence contract
    /// is not verified for this operation.
    Unsupported { reason: String },
    /// Allowed strictly for a Nession-managed ACP child with no competing
    /// native TUI process and verified explicit target identity.
    AllowedManagedAcpOnly {
        permission_policy: AcpPermissionPolicy,
    },
}

/// Evaluate whether an explicit ACP mutation may proceed under the #4873 P2
/// ownership fence.
///
/// Rules:
/// 1. Foreign or mismatched `session_instance_id` -> `RejectedStaleOrForeignTarget`.
/// 2. Any live native `agy` TUI process in the Session (even if idle) ->
///    `BlockedNativeTuiLive` because TUI/ACP co-presence is unproven.
/// 3. Ambiguous/stale binding -> `RejectedStaleOrForeignTarget`.
/// 4. Unverified ACP capability -> `Unsupported`.
/// 5. Otherwise -> `AllowedManagedAcpOnly { NeverAutoApprove }`.
pub fn evaluate_acp_mutation_fence(
    target: &AcpMutationTarget,
    actual_session_instance_id: &str,
    live_tui_processes: &[ObservedAgyProcess],
    binding: &AgyBindingState,
    acp_caps: Option<&AcpNegotiatedCapabilities>,
) -> AcpOwnershipDecision {
    if target.session_instance_id != actual_session_instance_id {
        return AcpOwnershipDecision::RejectedStaleOrForeignTarget {
            reason: "session_instance_id_mismatch".to_string(),
        };
    }

    if !live_tui_processes.is_empty() {
        return AcpOwnershipDecision::BlockedNativeTuiLive {
            reason: "native_agy_tui_live_copresence_unproven_idle_is_not_writer_grant".to_string(),
        };
    }

    match binding {
        AgyBindingState::Ambiguous { reason, .. } | AgyBindingState::Stale { reason } => {
            return AcpOwnershipDecision::RejectedStaleOrForeignTarget {
                reason: reason.clone(),
            };
        }
        AgyBindingState::Bound { binding } if binding.conversation_id != target.conversation_id => {
            return AcpOwnershipDecision::RejectedStaleOrForeignTarget {
                reason: "target_conversation_differs_from_bound_conversation".to_string(),
            };
        }
        AgyBindingState::Bound { .. }
        | AgyBindingState::Unbound { .. }
        | AgyBindingState::Unsupported { .. } => {}
    }

    let Some(caps) = acp_caps else {
        return AcpOwnershipDecision::Unsupported {
            reason: "acp_capabilities_not_verified".to_string(),
        };
    };

    if !caps.session_load && !caps.session_resume {
        return AcpOwnershipDecision::Unsupported {
            reason: "acp_server_does_not_advertise_session_load_or_resume".to_string(),
        };
    }

    AcpOwnershipDecision::AllowedManagedAcpOnly {
        permission_policy: AcpPermissionPolicy::NeverAutoApprove,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAPTURED_1_5_21_INIT: &str = r#"{"jsonrpc":"2.0","result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"promptCapabilities":{"image":true,"audio":false,"embeddedContext":true},"sessionCapabilities":{"resume":{},"close":{},"load":{},"list":{},"additionalDirectories":{}},"auth":{"logout":{}}},"agentInfo":{"name":"Antigravity ACP Server","version":"1.5.21"},"authMethods":[{"id":"oauth-personal","name":"Log in with Google"}]},"id":1}"#;

    #[test]
    fn parses_captured_1_5_21_acp_initialize_without_auth_surface() {
        let caps = parse_acp_initialize_response(CAPTURED_1_5_21_INIT).unwrap();
        assert_eq!(caps.protocol_version, 1);
        assert_eq!(caps.server_name.as_deref(), Some("Antigravity ACP Server"));
        assert_eq!(caps.server_version.as_deref(), Some("1.5.21"));
        assert!(caps.load_session);
        assert!(caps.session_list);
        assert!(caps.session_load);
        assert!(caps.session_resume);
        assert!(caps.session_close);
        assert!(caps.prompt_image);
        assert!(!caps.prompt_audio);
        assert!(caps.prompt_embedded_context);
    }

    #[test]
    fn ownership_fence_blocks_live_tui_and_foreign_instance() {
        let caps = parse_acp_initialize_response(CAPTURED_1_5_21_INIT).unwrap();
        let target = AcpMutationTarget {
            session_id: "agent-1:dev".to_string(),
            session_instance_id: "inst-1".to_string(),
            conversation_id: "11111111-2222-3333-4444-555555555555".to_string(),
        };
        let unbound = AgyBindingState::Unbound {
            reason: "none".to_string(),
        };

        // Live native TUI blocks ACP mutation even when idle.
        let live_tui = vec![ObservedAgyProcess {
            pid: 42,
            ppid: Some(1),
            start_time_ms: Some(100),
            command_name: "agy".to_string(),
            os_user: Some("alice".to_string()),
            cwd: Some("/repo".to_string()),
            is_foreground: true,
        }];
        assert!(matches!(
            evaluate_acp_mutation_fence(&target, "inst-1", &live_tui, &unbound, Some(&caps)),
            AcpOwnershipDecision::BlockedNativeTuiLive { .. }
        ));

        // Foreign instance_id is rejected.
        assert!(matches!(
            evaluate_acp_mutation_fence(&target, "inst-2", &[], &unbound, Some(&caps)),
            AcpOwnershipDecision::RejectedStaleOrForeignTarget { .. }
        ));

        // Without live TUI and with verified capabilities -> managed ACP only + NeverAutoApprove.
        assert_eq!(
            evaluate_acp_mutation_fence(&target, "inst-1", &[], &unbound, Some(&caps)),
            AcpOwnershipDecision::AllowedManagedAcpOnly {
                permission_policy: AcpPermissionPolicy::NeverAutoApprove
            }
        );
    }
}
