//! Canonical Session-id resolution in the Agent (#4601).
//!
//! The wire id's shape is owned by `nession-protocol`
//! (`contracts::session::v1::{decode_session_id, SessionRoute}`); the Agent
//! consumes it as an adapter and never re-implements the split. A scoped
//! opaque id is not routable in this Agent until the per-server runtime slice
//! lands, so it is refused as a typed error rather than silently split on a
//! colon or treated as a display name.

use nession_protocol::contracts::session::v1::{
    decode_session_id, parse_legacy_session_id, DecodedSessionId, SessionRoute, SessionRouteError,
};

/// Resolve a legacy `agent_id:session_name` wire id to its display name.
///
/// Only the legacy primary alias is resolved here. A scoped opaque id is a
/// typed refusal: it must be routed through a verified server handle in a
/// later slice, never reinterpreted as a name.
pub fn legacy_session_name(session_id: &str) -> Result<String, SessionRouteError> {
    let route = parse_legacy_session_id(session_id)?;
    Ok(route.session_name)
}

/// The canonical primary route for one of this Agent's own Sessions.
pub fn primary_route(
    agent_id: &str,
    session_name: &str,
    session_instance_id: Option<String>,
) -> SessionRoute {
    SessionRoute::primary(agent_id, session_name, session_instance_id)
}

/// Decode a wire id without interpreting it, for diagnostics and tests.
pub fn decode_wire_id(session_id: &str) -> Result<DecodedSessionId, SessionRouteError> {
    decode_session_id(session_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nession_protocol::contracts::session::v1::encode_session_id;

    #[test]
    fn a_legacy_wire_id_resolves_to_its_name_and_preserves_colons() {
        assert_eq!(legacy_session_name("agent-a:work").expect("legacy"), "work");
        assert_eq!(
            legacy_session_name("agent-a:work:logs").expect("legacy with colon"),
            "work:logs"
        );
    }

    #[test]
    fn a_bare_name_is_not_a_wire_id() {
        assert!(legacy_session_name("work").is_err());
    }

    #[test]
    fn a_scoped_id_is_refused_not_split_or_reinterpreted() {
        let route = SessionRoute::scoped(
            "agent-a",
            "work",
            "srv_0123456789abcdef0123456789abcdef",
            "$42",
            Some("0f14a5f7-6f2e-4f4b-9a4c-2d3f6c1b8e90".to_string()),
        );
        let id = encode_session_id(&route).expect("encode");
        let error = legacy_session_name(&id).expect_err("scoped ids are not legacy names");
        assert!(matches!(
            error,
            SessionRouteError::InvalidScopedSessionId(_)
        ));
        assert!(!id.contains("work"), "the scoped id is opaque");
        let identity = decode_wire_id(&id)
            .expect("decode")
            .scoped_identity()
            .expect("scoped identity")
            .clone();
        assert_eq!(identity.route_with_name("work"), route);
    }

    #[test]
    fn a_legacy_agent_id_beginning_with_the_scoped_prefix_still_resolves() {
        assert_eq!(
            legacy_session_name("s1_agent:work").expect("legacy"),
            "work"
        );
    }

    #[test]
    fn a_rename_does_not_change_the_scoped_wire_id() {
        use nession_protocol::contracts::session::v1::{encode_session_id, ScopedSessionIdentity};
        let identity = ScopedSessionIdentity {
            agent_id: "agent-a".to_string(),
            server_instance_id: "srv_0123456789abcdef0123456789abcdef".to_string(),
            native_session_id: "$42".to_string(),
            session_instance_id: "0f14a5f7-6f2e-4f4b-9a4c-2d3f6c1b8e90".to_string(),
        };
        let before = identity.route_with_name("work");
        let after = identity.route_with_name("renamed");
        assert_eq!(
            encode_session_id(&before).expect("before"),
            encode_session_id(&after).expect("after")
        );
    }

    #[test]
    fn the_primary_route_carries_only_the_primary_alias() {
        let route = primary_route("agent-a", "work", None);
        assert!(!route.is_scoped());
        assert!(route.is_primary_alias_for("agent-a", "work"));
        assert_eq!(encode_session_id(&route).expect("encode"), "agent-a:work");
    }
}
