//! `agy.messages` / v1 — Native semantic Conversation projection for one
//! explicitly addressed AGY conversation (#4873 P1-C).

use serde::{Deserialize, Serialize};

use crate::projection::AgyConversationMessage;
use crate::transcript::{AgyCompleteness, AgyTranscriptMeta};

pub const WIRE: &str = "agy.messages";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgyMessagesStateV1 {
    Ready,
    NotFound,
    Unavailable,
    StaleCursor,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
pub struct AgyMessagesRequestV1 {
    pub session_id: String,
    pub conversation_id: String,
    #[serde(default)]
    #[cfg_attr(feature = "codegen", ts(optional))]
    pub cursor: Option<String>,
    #[serde(default)]
    #[cfg_attr(feature = "codegen", ts(optional))]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
pub struct AgyMessagesResponseV1 {
    pub state: AgyMessagesStateV1,
    pub reload_required: bool,
    pub completeness: AgyCompleteness,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_transcript: Option<AgyTranscriptMeta>,
    #[serde(default)]
    pub items: Vec<AgyConversationMessage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub has_more: bool,
    pub partial_tail: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
