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
