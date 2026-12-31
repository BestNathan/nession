//! Checked-in MCP tool lifecycle ledger (`#5677`).
//!
//! Tracks `active`, `deprecated`, and `retired` MCP tools across baseline and
//! canonical extension owners, driving:
//!
//! * structured `_meta["nession/deprecation"]` and `[DEPRECATED ...]` prefixes
//!   during the default 2-release compatibility window;
//! * structured `tool_retired` tombstones with migration hints after removal
//!   (or under an approved `security_exception`);
//! * deterministic enforcement by `scripts/mcp-compat-gate.mjs`.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use nession_protocol::{DeprecationNotice, ProtocolHint, ProtocolHintKind};
use serde::{Deserialize, Serialize};

use crate::error::ToolError;

/// The ledger schema version this build understands.
pub const TOOL_LIFECYCLE_SCHEMA_VERSION: u32 = 1;

/// The checked-in lifecycle ledger embedded in this build.
pub const TOOL_LIFECYCLE_JSON: &str = include_str!("../catalog/mcp-tool-lifecycle.v1.json");

/// Lifecycle state of one MCP tool name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolLifecycleStatus {
    /// Advertised and expected to be used.
    Active,
    /// Still advertised and routed through the canonical resolver during its
    /// compatibility window.
    Deprecated,
    /// Removed from `tools/list` and retained as a tombstone returning
    /// `tool_retired` + structured migration hints.
    Retired,
}

/// One tool's lifecycle entry in [`ToolLifecycleDocument`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolLifecycleEntry {
    /// Exact MCP tool name.
    pub name: String,
    /// Semantic owner (`"baseline"` or an extension `owner_id`).
    pub owner: String,
    /// Current lifecycle status.
    pub status: ToolLifecycleStatus,
    /// Canonical replacement tool name, when one exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement: Option<String>,
    /// SemVer release in which the tool entered this state.
    pub since: String,
    /// SemVer release in which removal is scheduled (`deprecated`) or occurred
    /// (`retired`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removal_version: Option<String>,
    /// Recommended caller action (e.g. `"refresh_tools_and_migrate"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// Human/model guidance. Never contains secrets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Approved security Issue/advisory reference when an accelerated removal
    /// bypassed the default 2-release compatibility window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security_exception: Option<String>,
}

impl ToolLifecycleEntry {
    /// Build a [`DeprecationNotice`] if this entry is `deprecated`.
    pub fn to_deprecation_notice(&self) -> Option<DeprecationNotice> {
        if self.status != ToolLifecycleStatus::Deprecated {
            return None;
        }
        let removal_version = self.removal_version.clone()?;
        let action = self
            .action
            .clone()
            .unwrap_or_else(|| "refresh_tools_and_migrate".to_string());
        let message = self.message.clone().unwrap_or_else(|| match &self.replacement {
            Some(replacement) => format!(
                "Tool `{}` is deprecated since {} and scheduled for removal in {removal_version}; refresh tools/list and migrate to `{replacement}`.",
                self.name, self.since
            ),
            None => format!(
                "Tool `{}` is deprecated since {} and scheduled for removal in {removal_version}.",
                self.name, self.since
            ),
        });
        Some(DeprecationNotice {
            deprecated: true,
            replacement: self.replacement.clone(),
            since: self.since.clone(),
            removal_version,
            action,
            message,
            security_exception: self.security_exception.clone(),
        })
    }

    /// Project a retired tombstone entry into a standard [`ProtocolHint`].
    pub fn to_retirement_hint(&self) -> ProtocolHint {
        let action = self
            .action
            .clone()
            .unwrap_or_else(|| "refresh_tools_and_migrate".to_string());
        let message = self
            .message
            .clone()
            .unwrap_or_else(|| match &self.replacement {
                Some(replacement) => format!(
                    "Tool `{}` has been retired; refresh tools/list and use `{replacement}`.",
                    self.name
                ),
                None => format!(
                    "Tool `{}` has been retired and is no longer available.",
                    self.name
                ),
            });
        ProtocolHint {
            kind: ProtocolHintKind::Retirement,
            code: "tool_retired".to_string(),
            subject: self.name.clone(),
            replacement: self.replacement.clone(),
            since: self.since.clone(),
            removal_version: self.removal_version.clone(),
            action,
            message,
            security_exception: self.security_exception.clone(),
        }
    }

    /// Build the canonical `unsupported` / `tool_retired` error carrying
    /// structured migration hints.
    pub fn retired_error(&self) -> ToolError {
        let hint = self.to_retirement_hint();
        ToolError::unsupported("tool_retired", hint.message.clone()).with_hint(hint)
    }
}

/// On-disk JSON shape of `crates/nession-mcp/catalog/mcp-tool-lifecycle.v1.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolLifecycleDocument {
    /// Ledger schema version.
    pub schema_version: u32,
    /// Default compatibility window in minor releases.
    pub default_compatibility_window_releases: u32,
    /// Every tracked baseline and extension tool.
    pub tools: Vec<ToolLifecycleEntry>,
}

/// Validated, read-only view of the MCP tool lifecycle ledger.
#[derive(Debug, Clone, Default)]
pub struct ToolLifecycleLedger {
    entries: BTreeMap<String, ToolLifecycleEntry>,
}

impl ToolLifecycleLedger {
    /// Load the checked-in lifecycle ledger embedded in this build.
    pub fn builtin() -> &'static Self {
        static BUILTIN: OnceLock<ToolLifecycleLedger> = OnceLock::new();
        BUILTIN.get_or_init(|| match Self::from_json(TOOL_LIFECYCLE_JSON) {
            Ok(ledger) => ledger,
            Err(error) => {
                tracing::error!(reason = %error, "failed to parse embedded MCP tool lifecycle ledger");
                Self::default()
            }
        })
    }

    /// Parse and validate a lifecycle ledger JSON document.
    pub fn from_json(json: &str) -> Result<Self, String> {
        let document: ToolLifecycleDocument =
            serde_json::from_str(json).map_err(|error| format!("invalid ledger JSON: {error}"))?;
        Self::from_document(document)
    }

    /// Validate a parsed lifecycle ledger document.
    pub fn from_document(document: ToolLifecycleDocument) -> Result<Self, String> {
        if document.schema_version != TOOL_LIFECYCLE_SCHEMA_VERSION {
            return Err(format!(
                "unsupported tool lifecycle schema_version {}",
                document.schema_version
            ));
        }
        let mut entries = BTreeMap::new();
        for entry in document.tools {
            if entry.name.trim().is_empty() {
                return Err("tool lifecycle entry has an empty name".to_string());
            }
            if entry.owner.trim().is_empty() {
                return Err(format!(
                    "tool lifecycle entry `{}` has an empty owner",
                    entry.name
                ));
            }
            if entry.since.trim().is_empty() {
                return Err(format!(
                    "tool lifecycle entry `{}` has an empty `since` version",
                    entry.name
                ));
            }
            if entry.status == ToolLifecycleStatus::Deprecated {
                if entry
                    .removal_version
                    .as_deref()
                    .is_none_or(|v| v.trim().is_empty())
                {
                    return Err(format!(
                        "deprecated tool `{}` must declare `removal_version`",
                        entry.name
                    ));
                }
                if entry
                    .replacement
                    .as_deref()
                    .is_none_or(|v| v.trim().is_empty())
                {
                    return Err(format!(
                        "deprecated tool `{}` must declare `replacement`",
                        entry.name
                    ));
                }
            }
            let name = entry.name.clone();
            if entries.insert(name.clone(), entry).is_some() {
                return Err(format!("duplicate tool lifecycle entry `{name}`"));
            }
        }
        Ok(Self { entries })
    }

    /// Look up one tool's lifecycle entry.
    pub fn entry(&self, name: &str) -> Option<&ToolLifecycleEntry> {
        self.entries.get(name)
    }

    /// Return the [`DeprecationNotice`] if `name` is currently `deprecated`.
    pub fn deprecation_for(&self, name: &str) -> Option<DeprecationNotice> {
        self.entries
            .get(name)
            .and_then(ToolLifecycleEntry::to_deprecation_notice)
    }

    /// Return the tombstone entry if `name` is `retired`.
    pub fn retired_entry(&self, name: &str) -> Option<&ToolLifecycleEntry> {
        self.entries
            .get(name)
            .filter(|entry| entry.status == ToolLifecycleStatus::Retired)
    }

    /// Whether `name` is permanently retired in this ledger.
    pub fn is_retired(&self, name: &str) -> bool {
        self.retired_entry(name).is_some()
    }

    /// Iterate over all entries in deterministic name order.
    pub fn entries(&self) -> impl Iterator<Item = &ToolLifecycleEntry> {
        self.entries.values()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canonical::CanonicalOwnerCatalog;
    use crate::error::ToolErrorKind;

    #[test]
    fn builtin_ledger_validates_and_covers_baseline_and_canonical_tools() {
        let ledger =
            ToolLifecycleLedger::from_json(TOOL_LIFECYCLE_JSON).expect("builtin ledger parses");
        for name in crate::tools::TOOL_NAMES {
            let entry = ledger
                .entry(name)
                .unwrap_or_else(|| panic!("missing baseline tool `{name}` in lifecycle ledger"));
            assert_ne!(
                entry.status,
                ToolLifecycleStatus::Retired,
                "live baseline tool `{name}` must not be retired"
            );
        }
        let canonical = CanonicalOwnerCatalog::builtin().expect("canonical catalog");
        for tool in canonical.tools() {
            let entry = ledger.entry(&tool.descriptor.name).unwrap_or_else(|| {
                panic!(
                    "missing extension tool `{}` in lifecycle ledger",
                    tool.descriptor.name
                )
            });
            assert_eq!(entry.owner, tool.descriptor.provider);
            assert_ne!(entry.status, ToolLifecycleStatus::Retired);
        }

        // Deprecated alias
        let notice = ledger
            .deprecation_for("nession_server_project_session_create")
            .expect("deprecated alias notice");
        assert!(notice.deprecated);
        assert_eq!(
            notice.replacement.as_deref(),
            Some("nession_session_create")
        );
        assert_eq!(notice.since, "1.6.0");
        assert_eq!(notice.removal_version, "1.11.0");

        // Retired tombstones
        for retired_name in [
            "nession_agent_create_session",
            "nession_claude_get_transcript",
            "nession_server_get_info",
        ] {
            let entry = ledger
                .retired_entry(retired_name)
                .unwrap_or_else(|| panic!("missing tombstone `{retired_name}`"));
            let error = entry.retired_error();
            assert_eq!(error.kind, ToolErrorKind::Unsupported);
            assert_eq!(error.reason.as_deref(), Some("tool_retired"));
            assert_eq!(error.hints.len(), 1);
            assert_eq!(error.hints[0].kind, ProtocolHintKind::Retirement);
            assert_eq!(error.hints[0].code, "tool_retired");
            assert_eq!(error.hints[0].subject, retired_name);
        }
    }

    #[test]
    fn ledger_rejects_duplicate_and_incomplete_deprecated_entries() {
        let dup = r#"{
            "schema_version": 1,
            "default_compatibility_window_releases": 2,
            "tools": [
                { "name": "a", "owner": "baseline", "status": "active", "since": "1.0.0" },
                { "name": "a", "owner": "baseline", "status": "active", "since": "1.0.0" }
            ]
        }"#;
        assert!(ToolLifecycleLedger::from_json(dup).is_err());

        let missing_removal = r#"{
            "schema_version": 1,
            "default_compatibility_window_releases": 2,
            "tools": [
                { "name": "a", "owner": "baseline", "status": "deprecated", "replacement": "b", "since": "1.6.0" }
            ]
        }"#;
        assert!(ToolLifecycleLedger::from_json(missing_removal).is_err());

        let missing_replacement = r#"{
            "schema_version": 1,
            "default_compatibility_window_releases": 2,
            "tools": [
                { "name": "a", "owner": "baseline", "status": "deprecated", "since": "1.6.0", "removal_version": "1.8.0" }
            ]
        }"#;
        assert!(ToolLifecycleLedger::from_json(missing_replacement).is_err());
    }
}
