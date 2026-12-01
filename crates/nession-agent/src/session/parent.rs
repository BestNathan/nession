//! Caller-declared parent association at Session creation (#4729).
//!
//! The reference is **declared context**, not authenticated provenance or
//! authority. The Agent validates its shape and refuses a self reference before
//! any Session side effect, then writes it to the child incarnation's durable
//! tmux record. It never resolves a remote parent by name, never reads the
//! parent's runtime, and never grants the child any access to it.

use nession_protocol::contracts::session::v1::{validate_session_ref, SessionRef};

/// Validate one declared parent before the create touches anything.
///
/// Returns the value to persist exactly as declared. `agent_id` may be empty
/// on a fixture manager; the own address is then the bare Session name, the
/// same fallback the manager uses for its identity environment.
pub(crate) fn validate_declared_parent(
    parent: Option<&SessionRef>,
    agent_id: &str,
    session_name: &str,
) -> Result<Option<SessionRef>, String> {
    let Some(parent) = parent else {
        return Ok(None);
    };
    validate_session_ref(parent).map_err(|error| error.to_string())?;
    let own_session_id = if agent_id.is_empty() {
        session_name.to_string()
    } else {
        format!("{agent_id}:{session_name}")
    };
    if parent.session_id == own_session_id || parent.session_id == session_name {
        return Err("a Session cannot declare itself as its parent".to_string());
    }
    Ok(Some(parent.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference(session_id: &str, instance_id: &str) -> SessionRef {
        SessionRef {
            session_id: session_id.to_string(),
            instance_id: instance_id.to_string(),
        }
    }

    #[test]
    fn an_absent_parent_is_valid_and_stays_absent() {
        assert_eq!(validate_declared_parent(None, "a", "child"), Ok(None));
    }

    #[test]
    fn a_canonical_reference_is_preserved_exactly() {
        let parent = reference("b:parent", "123e4567-e89b-42d3-a456-426614174000");
        assert_eq!(
            validate_declared_parent(Some(&parent), "a", "child"),
            Ok(Some(parent))
        );
    }

    #[test]
    fn malformed_and_self_references_are_refused() {
        let malformed = reference("b:parent", "not-a-uuid");
        assert!(validate_declared_parent(Some(&malformed), "a", "child").is_err());

        let own = reference("a:child", "123e4567-e89b-42d3-a456-426614174000");
        assert!(validate_declared_parent(Some(&own), "a", "child").is_err());

        let bare = reference("child", "123e4567-e89b-42d3-a456-426614174000");
        assert!(validate_declared_parent(Some(&bare), "a", "child").is_err());
    }
}
