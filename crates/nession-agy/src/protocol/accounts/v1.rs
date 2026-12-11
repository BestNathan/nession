//! `agy.accounts` / v1 — Agent-local bounded non-secret AGY account
//! management (list, enroll, reconcile, remove) (#5239 SC-04).
//!
//! Never exposes raw token bytes, token hashes, or raw filesystem paths.

use serde::{Deserialize, Serialize};

use crate::accounts::AgyAccountSummary;

pub const WIRE: &str = "agy.accounts";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgyAccountsStateV1 {
    Ready,
    Unavailable,
    Denied,
    NotFound,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgyAccountsActionV1 {
    List,
    Enroll,
    Reconcile,
    Remove,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
pub struct AgyAccountsRequestV1 {
    pub action: AgyAccountsActionV1,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_cli_version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[derive(schemars::JsonSchema)]
pub struct AgyAccountsResponseV1 {
    pub state: AgyAccountsStateV1,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<AgyAccountSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<AgyAccountSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
