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

/// Bounded startup diagnostics only. Screen content never authorizes input or
/// establishes a conversation identity.
pub(crate) fn startup_reason(screen: Option<&str>) -> &'static str {
    let screen = screen.unwrap_or_default();
    if screen.contains("Update available") && screen.contains("Skip") {
        "startup_update"
    } else if screen.contains("Sign in with ChatGPT") && screen.contains("API key") {
        "startup_authentication"
    } else if screen.contains("Do you trust") && screen.contains("directory") {
        "startup_trust"
    } else {
        "startup_unbound"
    }
}

#[cfg(test)]
mod tests {
    use super::startup_reason;

    #[test]
    fn startup_diagnostics_fail_closed_for_unrecognized_screens() {
        assert_eq!(
            startup_reason(Some("Update available 0.177.4 → 0.178.0\n2. Skip")),
            "startup_update"
        );
        assert_eq!(
            startup_reason(Some("Sign in with ChatGPT\nUse an API key")),
            "startup_authentication"
        );
        assert_eq!(
            startup_reason(Some("Do you trust this directory?")),
            "startup_trust"
        );
        assert_eq!(startup_reason(Some("Skip")), "startup_unbound");
        assert_eq!(startup_reason(None), "startup_unbound");
    }
}
