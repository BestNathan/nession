//! `agy.conversations` / v1 — Session-scoped native AGY conversation index and
//! authoritative binding state (#4873 P1-A).

use serde::{Deserialize, Serialize};

use crate::binding::AgyBindingState;
use crate::conversations::{AgyConversationSummary, IndexCompleteness};

pub const WIRE: &str = "agy.conversations";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgyConversationsStateV1 {
    Ready,
    Unavailable,
    Unsupported,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
pub struct AgyConversationsRequestV1 {
    pub session_id: String,
    #[serde(default)]
    #[cfg_attr(feature = "codegen", ts(optional))]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
pub struct AgyConversationsResponseV1 {
    pub state: AgyConversationsStateV1,
    pub completeness: IndexCompleteness,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_total: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<AgyBindingState>,
    #[serde(default)]
    pub items: Vec<AgyConversationSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
