//! Fail-closed capability gate for AGY real-time bidirectional shared control (#5862 SC-01).
//!
//! ## Core invariants
//!
//! - On AGY CLI `<= 1.6.7`, or any runtime lacking advertised authenticated
//!   scoped live-attach, single-writer arbitration, and structured approval
//!   arbitration capabilities, shared bidirectional control is reported as
//!   [`AvailabilityState::Unsupported`] and refused with [`Refusal::Unsupported`].
//! - Version strings are **only** a negative guard (never a positive proof of
//!   support). A hypothetical version `> 1.6.7` still fails closed when
//!   capabilities are absent or while upstream `#2906` remains unimplemented.
//! - Zero silent fallback: refusing shared bidirectional control never falls
//!   back to `managed_pty`, `native_acp`, or raw PTY `send-keys`.

use nession_coding_agent::Refusal;
use serde::{Deserialize, Serialize};

use crate::compat::{AvailabilityState, CompatibilityReport, ProbedCapabilities};

/// Minimum upstream `#2906` capabilities required before real-time
/// bidirectional shared control can ever be enabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SharedControlRequirement {
    AuthenticatedScopedLiveAttach,
    SingleWriterArbitration,
    StructuredApprovalArbitration,
}

/// Advertised upstream `#2906` capability flags observed from a runtime probe.
///
/// All flags default to `false` (fail-closed).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedControlAdvertisedCapabilities {
    #[serde(default)]
    pub authenticated_scoped_live_attach: bool,
    #[serde(default)]
    pub single_writer_arbitration: bool,
    #[serde(default)]
    pub structured_approval_arbitration: bool,
}

impl SharedControlAdvertisedCapabilities {
    /// Return all required upstream `#2906` capabilities that are missing, in
    /// deterministic order.
    pub fn missing_requirements(&self) -> Vec<SharedControlRequirement> {
        let mut missing = Vec::new();
        if !self.authenticated_scoped_live_attach {
            missing.push(SharedControlRequirement::AuthenticatedScopedLiveAttach);
        }
        if !self.single_writer_arbitration {
            missing.push(SharedControlRequirement::SingleWriterArbitration);
        }
        if !self.structured_approval_arbitration {
            missing.push(SharedControlRequirement::StructuredApprovalArbitration);
        }
        missing
    }
}

/// Deterministic decision returned by [`SharedControlCapabilityGate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedControlDecision {
    pub availability: AvailabilityState,
    pub refusal: Option<Refusal>,
    pub missing_requirements: Vec<SharedControlRequirement>,
    pub reason: &'static str,
}

impl SharedControlDecision {
    pub fn is_supported(&self) -> bool {
        self.availability == AvailabilityState::Available && self.refusal.is_none()
    }

    pub fn into_result(self) -> Result<(), Refusal> {
        if self.is_supported() {
            Ok(())
        } else {
            Err(self.refusal.unwrap_or(Refusal::Unsupported))
        }
    }
}

/// Single canonical owner evaluating whether AGY real-time bidirectional
/// shared control may be enabled (#5862 SC-01).
pub struct SharedControlCapabilityGate;

impl SharedControlCapabilityGate {
    /// Return `true` when `version` parses as `major.minor.patch` and is
    /// `<= 1.6.7`. Unparseable strings return `false`.
    ///
    /// Note: this is strictly a **negative** guard — returning `false` never
    /// implies shared control is supported.
    pub fn is_version_at_or_below_1_6_7(version: &str) -> bool {
        let trimmed = version.trim().trim_start_matches('v');
        let core = trimmed.split(['-', '+']).next().unwrap_or(trimmed);
        let mut parts = core.split('.');
        let (Some(maj), Some(min), Some(pat)) = (parts.next(), parts.next(), parts.next()) else {
            return false;
        };
        if parts.next().is_some() {
            return false;
        }
        let (Ok(maj), Ok(min), Ok(pat)) =
            (maj.parse::<u64>(), min.parse::<u64>(), pat.parse::<u64>())
        else {
            return false;
        };
        (maj, min, pat) <= (1, 6, 7)
    }

    /// Evaluate whether real-time bidirectional shared control may be enabled
    /// from probed capabilities, optional CLI version, and advertised flags.
    pub fn evaluate(
        capabilities: &ProbedCapabilities,
        cli_version: Option<&str>,
        advertised: &SharedControlAdvertisedCapabilities,
    ) -> SharedControlDecision {
        let missing_requirements = advertised.missing_requirements();

        if cli_version.is_some_and(Self::is_version_at_or_below_1_6_7) {
            return SharedControlDecision {
                availability: AvailabilityState::Unsupported,
                refusal: Some(Refusal::Unsupported),
                missing_requirements,
                reason: "agy_cli_le_1_6_7_unsupported",
            };
        }

        if capabilities.shared_bidirectional_control != AvailabilityState::Available {
            return SharedControlDecision {
                availability: AvailabilityState::Unsupported,
                refusal: Some(Refusal::Unsupported),
                missing_requirements,
                reason: "shared_bidirectional_control_capability_unsupported",
            };
        }

        if !missing_requirements.is_empty() {
            return SharedControlDecision {
                availability: AvailabilityState::Unsupported,
                refusal: Some(Refusal::Unsupported),
                missing_requirements,
                reason: "missing_upstream_2906_shared_control_capabilities",
            };
        }

        // Fail closed even if a hypothetical CLI > 1.6.7 advertises all flags:
        // upstream #2906 wire protocol / SC-02 driver is not implemented yet.
        SharedControlDecision {
            availability: AvailabilityState::Unsupported,
            refusal: Some(Refusal::Unsupported),
            missing_requirements: Vec::new(),
            reason: "upstream_2906_protocol_unimplemented",
        }
    }

    /// Evaluate directly from a [`CompatibilityReport`].
    pub fn evaluate_report(
        report: &CompatibilityReport,
        advertised: &SharedControlAdvertisedCapabilities,
    ) -> SharedControlDecision {
        Self::evaluate(&report.capabilities, report.version.as_deref(), advertised)
    }

    /// Enforce that shared bidirectional control is supported, returning
    /// `Err(Refusal::Unsupported)` otherwise.
    pub fn require_supported(
        capabilities: &ProbedCapabilities,
        cli_version: Option<&str>,
        advertised: &SharedControlAdvertisedCapabilities,
    ) -> Result<(), Refusal> {
        Self::evaluate(capabilities, cli_version, advertised).into_result()
    }
}

/// Convenience wrapper delegating to [`SharedControlCapabilityGate::evaluate`].
pub fn evaluate_shared_bidirectional_control(
    capabilities: &ProbedCapabilities,
    cli_version: Option<&str>,
    advertised: &SharedControlAdvertisedCapabilities,
) -> SharedControlDecision {
    SharedControlCapabilityGate::evaluate(capabilities, cli_version, advertised)
}
