//! `agy.transcript-records` / v1 — Bounded page of physical JSONL records from
//! one AGY transcript resource with generation/fingerprint cursor continuity (#4873 P1-B).

use serde::{Deserialize, Serialize};

use crate::transcript::{AgyRawTranscriptRecord, AgyTranscriptMeta};

pub const WIRE: &str = "agy.transcript-records";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgyTranscriptRecordsStateV1 {
    Ready,
    NotFound,
    Unavailable,
    StaleCursor,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
pub struct AgyTranscriptRecordsRequestV1 {
    pub session_id: String,
    pub conversation_id: String,
    pub resource_id: String,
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
pub struct AgyTranscriptRecordsResponseV1 {
    pub state: AgyTranscriptRecordsStateV1,
    pub reload_required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<AgyTranscriptMeta>,
    #[serde(default)]
    pub records: Vec<AgyRawTranscriptRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub has_more: bool,
    pub partial_tail: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
