use std::{path::Path, time::Duration};

use chrono::{DateTime, Utc};
use nession_coding_agent::{
    Activity, ConversationRef, ConversationSummary, MessageBlock, MessageKind, MessageRecord,
    Refusal, RuntimeActivity,
};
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
    #[serde(default)]
    pub(crate) name: Option<String>,
    pub(crate) cwd: String,
    #[serde(rename = "createdAt")]
    pub(crate) created_at: i64,
    #[serde(rename = "updatedAt")]
    pub(crate) updated_at: i64,
    #[serde(default)]
    pub(crate) preview: Option<String>,
    pub(crate) status: Value,
}

impl Thread {
    pub(crate) fn summary(self, conversation_ref: ConversationRef) -> ConversationSummary {
        ConversationSummary {
            conversation_ref,
            title: self.name,
            cwd: Some(self.cwd),
            created_at: DateTime::<Utc>::from_timestamp(self.created_at, 0),
            last_activity_at: DateTime::<Utc>::from_timestamp(self.updated_at, 0),
            last_message_preview: self.preview,
            activity: match native_activity(&self.status) {
                RuntimeActivity::Idle => Activity::Inactive,
                RuntimeActivity::Busy | RuntimeActivity::Waiting => Activity::Active,
                RuntimeActivity::Unknown => Activity::Unknown,
            },
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct Turn {
    pub(crate) id: String,
    pub(crate) status: String,
    pub(crate) items: Vec<Value>,
}

#[derive(Deserialize)]
pub(crate) struct TurnPage {
    pub(crate) data: Vec<Turn>,
    #[serde(rename = "nextCursor")]
    pub(crate) next_cursor: Option<String>,
}

pub(crate) fn message(turn: &Turn, item: &Value) -> Option<MessageRecord> {
    let id = item.get("id")?.as_str()?;
    let native_kind = item.get("type")?.as_str()?;
    let (kind, blocks) = match native_kind {
        "userMessage" => (
            MessageKind::User,
            item.get("content")?
                .as_array()?
                .iter()
                .map(|content| {
                    match (
                        content.get("type").and_then(Value::as_str),
                        content.get("text").and_then(Value::as_str),
                    ) {
                        (Some("text"), Some(text)) => MessageBlock::Text { text: text.into() },
                        (variant, _) => MessageBlock::Unknown {
                            native_kind: variant.unwrap_or("unknown").into(),
                        },
                    }
                })
                .collect(),
        ),
        "agentMessage" => (
            MessageKind::Assistant,
            vec![MessageBlock::Text {
                text: item.get("text")?.as_str()?.into(),
            }],
        ),
        other => (
            MessageKind::Unknown,
            vec![MessageBlock::Unknown {
                native_kind: other.into(),
            }],
        ),
    };
    Some(MessageRecord {
        message_id: format!("{}:{id}", turn.id),
        kind,
        created_at: None,
        blocks,
        native_turn_ref: Some(turn.id.clone()),
        native_item_ref: Some(id.into()),
    })
}

pub async fn verifies_version(binary: &Path) -> bool {
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        tokio::process::Command::new(binary)
            .arg("--version")
            .env_clear()
            .kill_on_drop(true)
            .output(),
    )
    .await;
    let Ok(Ok(output)) = result else { return false };
    output.status.success()
        && std::str::from_utf8(&output.stdout).is_ok_and(|version| {
            version.trim() == format!("codex-cli {}", crate::provider::VERSION)
        })
}
