//! `agy.status` / v1 — Session-scoped AGY runtime availability, compatibility,
//! process observation, and fail-closed binding status (#4873 P0/P1).

use serde::{Deserialize, Serialize};

use crate::binding::AgyBindingState;
use crate::compat::CompatibilityReport;
use crate::process::AgyRuntimeSummary;

pub const WIRE: &str = "agy.status";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgyStatusStateV1 {
    Ready,
    Unavailable,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
pub struct AgyStatusRequestV1 {
    pub session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
pub struct AgyStatusResponseV1 {
    pub state: AgyStatusStateV1,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<AgyRuntimeSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compatibility: Option<CompatibilityReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<AgyBindingState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
