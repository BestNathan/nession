//! Server Session creation with mandatory Project context and retry identity.

use super::v1::{
    ClientManagedCreate, ClientSessionCreatePayload, EnvSelectionMode, SessionCheckoutIntent,
    SessionCreateScope, SessionInitialMetadata, SessionRef,
};
use crate::contracts::{env::v1::EnvFileRef, sandbox::v1::SandboxPolicy};
use serde::{Deserialize, Serialize};

pub const SCOPED_CREATE_VERSION: u32 = crate::ContractVersion::V2.get();

/// The version selector addresses the same wire and Session mutation lane as v1.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScopedSessionCreate {
    contract_version: u32,
    scope: SessionCreateScope,
    attempt_id: String,
    agent_id: String,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    working_dir: Option<String>,
    #[serde(default)]
    env_files: Vec<EnvFileRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    env_selection_mode: Option<EnvSelectionMode>,
    #[cfg_attr(feature = "codegen", ts(skip))]
    #[cfg_attr(feature = "schema", schemars(skip))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sandbox: Option<SandboxPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    managed: Option<ClientManagedCreate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    initial_metadata: Option<SessionInitialMetadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent: Option<SessionRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    location_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    checkout: Option<SessionCheckoutIntent>,
}

impl TryFrom<ClientSessionCreatePayload> for ScopedSessionCreate {
    type Error = &'static str;

    fn try_from(request: ClientSessionCreatePayload) -> Result<Self, Self::Error> {
        Ok(Self {
            contract_version: SCOPED_CREATE_VERSION,
            scope: request.scope.ok_or("Scoped creation requires scope")?,
            attempt_id: request
                .attempt_id
                .ok_or("Scoped creation requires attempt_id")?,
            agent_id: request.agent_id,
            name: request.name,
            working_dir: request.working_dir,
            env_files: request.env_files,
            env_selection_mode: request.env_selection_mode,
            sandbox: request.sandbox,
            project_id: request.project_id,
            managed: request.managed,
            initial_metadata: request.initial_metadata,
            parent: request.parent,
            location_id: request.location_id,
            checkout: request.checkout,
        })
    }
}
