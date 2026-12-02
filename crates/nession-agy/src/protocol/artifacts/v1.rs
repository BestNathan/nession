//! `agy.artifacts` / v1 — Bounded listing of native conversation artifacts
//! under the validated artifact root (#4873 P1-B).

use serde::{Deserialize, Serialize};

use crate::artifacts::AgyArtifactItem;

pub const WIRE: &str = "agy.artifacts";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgyArtifactsStateV1 {
    Ready,
    NotFound,
    Unavailable,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
pub struct AgyArtifactsRequestV1 {
    pub session_id: String,
    pub conversation_id: String,
    #[serde(default)]
    #[cfg_attr(feature = "codegen", ts(optional))]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
pub struct AgyArtifactsResponseV1 {
    pub state: AgyArtifactsStateV1,
    #[serde(default)]
    pub items: Vec<AgyArtifactItem>,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
