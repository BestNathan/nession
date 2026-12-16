use nession_coding_agent::{Refusal, RuntimeActivity};
use serde::Deserialize;
use serde_json::Value;

pub fn native_activity(status: &Value) -> RuntimeActivity {
    match status.get("type").and_then(Value::as_str) {
        Some("idle") => RuntimeActivity::Idle,
        Some("active") => match status.get("activeFlags").and_then(Value::as_array) {
            Some(flags) if flags.is_empty() => RuntimeActivity::Busy,
            Some(_) => RuntimeActivity::Waiting,
            None => RuntimeActivity::Unknown,
        },
        _ => RuntimeActivity::Unknown,
    }
}

pub fn require_idle(status: &Value) -> Result<(), Refusal> {
    match native_activity(status) {
        RuntimeActivity::Idle => Ok(()),
        RuntimeActivity::Busy | RuntimeActivity::Waiting => Err(Refusal::Conflict),
        RuntimeActivity::Unknown => Err(Refusal::Unavailable),
    }
}

#[derive(Deserialize)]
pub(crate) struct Thread {
    pub id: String,
    pub(crate) ephemeral: bool,
    #[serde(rename = "threadSource")]
    pub(crate) source_kind: Option<String>,
    pub(crate) status: Value,
}

#[derive(Deserialize)]
pub(crate) struct Turn {
    pub(crate) id: String,
    pub(crate) status: String,
}

#[derive(Deserialize)]
pub(crate) struct TurnPage {
    pub(crate) data: Vec<Turn>,
}
