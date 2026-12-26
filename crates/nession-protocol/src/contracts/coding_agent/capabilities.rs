//! Dynamic current-action-availability capability contracts (#5710).
//!
//! Deliberately carries **NO provider-version gates** and **NO static adapter
//! negotiation matrix**. Capability availability reflects the *current* state
//! of one operation: runtime readiness, actor authorization, known provider
//! affordance, pending state, and connectivity. Unknown support is never
//! advertised as guaranteed; invocation may still return `unsupported`.

use serde::{Deserialize, Serialize};

/// Canonical operation identifier across queries, commands, and subscriptions.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodingAgentOperation {
    Providers,
    Status,
    Conversations,
    Messages,
    Changes,
    Permissions,
    EnterNew,
    EnterResume,
    SubmitText,
    SubmitImage,
    SubmitFile,
    Cancel,
    Exit,
    PermissionRespond,
    ReceiptLookup,
    EventsSubscribe,
}

/// Effective action availability exposed to UI and multi-consumer clients.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityAvailability {
    Available,
    Blocked,
    Unknown,
}

/// Runtime readiness dimension evaluated independently of authorization and
/// provider affordance.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeReadiness {
    Ready,
    NotRunning,
    Busy,
    WaitingInput,
    ObserveOnly,
    Disconnected,
    Unknown,
}

/// Actor authorization dimension evaluated independently of UI status.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorizationState {
    Authorized,
    Forbidden,
    ControlNotHeld,
    Unknown,
}

/// Observed provider affordance for the operation (never inferred from a
/// provider software version string).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderAffordance {
    ObservedSupported,
    ObservedUnsupported,
    Unknown,
}

/// Stable machine-readable reason explaining an operation's availability.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityReasonCode {
    Ready,
    NotAuthorized,
    ControlLeaseRequired,
    RuntimeNotRunning,
    RuntimeBusy,
    RuntimeWaitingPermission,
    ManualObserveOnly,
    ProviderAffordanceUnsupported,
    ProviderAffordanceUnknown,
    BindingUnverified,
    BindingStale,
    Disconnected,
    PendingIndeterminateReceipt,
    NoActiveTurn,
    Unknown,
}

/// Dynamic capability observation for one operation on one runtime generation.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperationCapability {
    pub operation: CodingAgentOperation,
    pub availability: CapabilityAvailability,
    pub runtime_readiness: RuntimeReadiness,
    pub authorization: AuthorizationState,
    pub provider_affordance: ProviderAffordance,
    pub reason_code: CapabilityReasonCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_detail: Option<String>,
    pub generation: u64,
    pub observed_at_ms: i64,
}

impl OperationCapability {
    /// Fail-closed derivation of current action availability.
    ///
    /// - Returns `Available` ONLY when runtime is `Ready`, actor is
    ///   `Authorized`, and provider affordance is `ObservedSupported`.
    /// - Returns `Blocked` when any dimension explicitly blocks execution.
    /// - Returns `Unknown` when nothing explicitly blocks execution but at
    ///   least one dimension is `Unknown` (never advertised as guaranteed).
    #[must_use]
    pub fn derive(
        operation: CodingAgentOperation,
        runtime_readiness: RuntimeReadiness,
        authorization: AuthorizationState,
        provider_affordance: ProviderAffordance,
        generation: u64,
        observed_at_ms: i64,
        reason_detail: Option<String>,
    ) -> Self {
        let (availability, reason_code) =
            match (provider_affordance, authorization, runtime_readiness) {
                (ProviderAffordance::ObservedUnsupported, _, _) => (
                    CapabilityAvailability::Blocked,
                    CapabilityReasonCode::ProviderAffordanceUnsupported,
                ),
                (_, AuthorizationState::Forbidden, _) => (
                    CapabilityAvailability::Blocked,
                    CapabilityReasonCode::NotAuthorized,
                ),
                (_, AuthorizationState::ControlNotHeld, _) => (
                    CapabilityAvailability::Blocked,
                    CapabilityReasonCode::ControlLeaseRequired,
                ),
                (_, _, RuntimeReadiness::Disconnected) => (
                    CapabilityAvailability::Blocked,
                    CapabilityReasonCode::Disconnected,
                ),
                (_, _, RuntimeReadiness::ObserveOnly) => (
                    CapabilityAvailability::Blocked,
                    CapabilityReasonCode::ManualObserveOnly,
                ),
                (_, _, RuntimeReadiness::NotRunning) => (
                    CapabilityAvailability::Blocked,
                    CapabilityReasonCode::RuntimeNotRunning,
                ),
                (_, _, RuntimeReadiness::Busy) => (
                    CapabilityAvailability::Blocked,
                    CapabilityReasonCode::RuntimeBusy,
                ),
                (_, _, RuntimeReadiness::WaitingInput) => (
                    CapabilityAvailability::Blocked,
                    CapabilityReasonCode::RuntimeWaitingPermission,
                ),
                (
                    ProviderAffordance::ObservedSupported,
                    AuthorizationState::Authorized,
                    RuntimeReadiness::Ready,
                ) => (
                    CapabilityAvailability::Available,
                    CapabilityReasonCode::Ready,
                ),
                (ProviderAffordance::Unknown, _, _) => (
                    CapabilityAvailability::Unknown,
                    CapabilityReasonCode::ProviderAffordanceUnknown,
                ),
                _ => (
                    CapabilityAvailability::Unknown,
                    CapabilityReasonCode::Unknown,
                ),
            };

        Self {
            operation,
            availability,
            runtime_readiness,
            authorization,
            provider_affordance,
            reason_code,
            reason_detail,
            generation,
            observed_at_ms,
        }
    }
}
