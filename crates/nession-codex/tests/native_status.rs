#![cfg(unix)]

use nession_codex::{native_activity, require_idle};
use nession_coding_agent::{Refusal, RuntimeActivity};
use serde_json::json;

#[test]
fn refuses_active_waiting_and_unknown_before_sending() {
    let active = json!({"type":"active","activeFlags":[]});
    let waiting = json!({"type":"active","activeFlags":["waitingOnApproval"]});
    assert_eq!(native_activity(&active), RuntimeActivity::Busy);
    assert_eq!(native_activity(&waiting), RuntimeActivity::Waiting);
    assert_eq!(require_idle(&active), Err(Refusal::Conflict));
    assert_eq!(require_idle(&waiting), Err(Refusal::Conflict));
    assert_eq!(
        require_idle(&json!({"type":"notLoaded"})),
        Err(Refusal::Unavailable)
    );
    assert_eq!(
        require_idle(&json!({"type":"newStatus"})),
        Err(Refusal::Unavailable)
    );
    assert_eq!(require_idle(&json!({"type":"idle"})), Ok(()));
}

#[test]
fn runtime_reference_fences_pid_reuse_and_session_recreation() {
    use nession_codex::runtime_reference;
    use nession_coding_agent::SessionRef;

    let target = SessionRef {
        agent_id: "agent".into(),
        session: "session".into(),
    };
    let observed = runtime_reference(&target, "session-instance", "%0", 42, (10, 50));
    assert_eq!(
        observed,
        runtime_reference(&target, "session-instance", "%0", 42, (10, 50))
    );
    assert_ne!(
        observed,
        runtime_reference(&target, "session-instance", "%0", 42, (10, 51))
    );
    assert_ne!(
        observed,
        runtime_reference(&target, "next-instance", "%0", 42, (10, 50))
    );
}
