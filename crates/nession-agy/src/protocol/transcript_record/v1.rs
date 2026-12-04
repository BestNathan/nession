//! `agy.transcript-record` / v1 — Bounded chunk read of one oversized or
//! explicitly referenced physical JSONL record (#4873 P1-B).

use serde::{Deserialize, Serialize};

pub const WIRE: &str = "agy.transcript-record";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgyTranscriptRecordStateV1 {
    Ready,
    NotFound,
    Unavailable,
    StaleRecordRef,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
pub struct AgyTranscriptRecordRequestV1 {
    pub session_id: String,
    pub conversation_id: String,
    pub resource_id: String,
    pub record_ref: String,
    #[serde(default)]
    #[cfg_attr(feature = "codegen", ts(optional))]
    pub byte_offset: Option<u64>,
    #[serde(default)]
    #[cfg_attr(feature = "codegen", ts(optional))]
    pub max_bytes: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
pub struct AgyTranscriptRecordResponseV1 {
    pub state: AgyTranscriptRecordStateV1,
    pub reload_required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byte_offset: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chunk: Option<String>,
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_byte_offset: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parse_diagnostic: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
