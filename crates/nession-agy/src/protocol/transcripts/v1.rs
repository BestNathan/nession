//! `agy.transcripts` / v1 — Discovered raw transcript resources (`Standard`,
//! `Full`, `Unknown`) for one explicitly addressed AGY conversation (#4873 P1-B).

use serde::{Deserialize, Serialize};

use crate::transcript::AgyTranscriptMeta;

pub const WIRE: &str = "agy.transcripts";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgyTranscriptsStateV1 {
    Ready,
    NotFound,
    Unavailable,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
pub struct AgyTranscriptsRequestV1 {
    pub session_id: String,
    pub conversation_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
pub struct AgyTranscriptsResponseV1 {
    pub state: AgyTranscriptsStateV1,
    #[serde(default)]
    pub items: Vec<AgyTranscriptMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
