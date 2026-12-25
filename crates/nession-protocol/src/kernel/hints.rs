//! Standard non-business protocol envelope hints and deprecation metadata (`#5677`).
//!
//! These types carry lifecycle and discovery guidance **outside** business
//! `data` / `result` / `structuredContent` payloads. Transport framing
//! (`Message<T>` in [`super::envelope`]) remains unchanged (4 fields).
//!
//! Every serialized field uses canonical `snake_case` naming (Rule 6 of
//! `docs/architecture/protocol.md`).

use serde::{Deserialize, Serialize};

/// Category of a standard non-business protocol hint (`#5677`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ProtocolHintKind {
    /// The invoked or advertised contract/tool is deprecated and remains served
    /// during its compatibility window.
    Deprecation,
    /// The invoked contract/tool has been retired and is no longer served.
    Retirement,
    /// The caller should refresh its discovered capability/tool catalog.
    RefreshRecommended,
}

/// One structured non-business protocol hint carried outside business `data`
/// (`#5677`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ProtocolHint {
    /// Classification of this hint (`deprecation`, `retirement`, or
    /// `refresh_recommended`).
    pub kind: ProtocolHintKind,
    /// Stable machine-readable code (e.g. `tool_deprecated`, `tool_retired`,
    /// `catalog_changed`).
    pub code: String,
    /// The legacy tool name or protocol unit this hint applies to.
    pub subject: String,
    /// Canonical replacement tool or unit name, when one exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement: Option<String>,
    /// SemVer release in which this lifecycle transition began (e.g. `"1.6.0"`).
    pub since: String,
    /// SemVer release in which removal is scheduled or occurred (e.g. `"1.8.0"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removal_version: Option<String>,
    /// Recommended caller action (e.g. `"refresh_tools_and_migrate"`).
    pub action: String,
    /// Concise human/model guidance. Never contains credentials or secrets.
    pub message: String,
    /// Approved security Issue/advisory reference when an accelerated removal
    /// bypassed the default 2-release compatibility window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security_exception: Option<String>,
}

/// Structured deprecation metadata attached to a manifest entry or MCP tool
/// descriptor during its compatibility window (`#5677`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct DeprecationNotice {
    /// Explicit deprecation flag (always `true` for a deprecated notice).
    pub deprecated: bool,
    /// Canonical replacement tool or unit name, when one exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement: Option<String>,
    /// SemVer release in which the deprecation began (e.g. `"1.6.0"`).
    pub since: String,
    /// SemVer release in which removal is scheduled (e.g. `"1.8.0"`).
    pub removal_version: String,
    /// Recommended caller action (e.g. `"refresh_tools_and_migrate"`).
    pub action: String,
    /// Concise human/model guidance. Never contains credentials or secrets.
    pub message: String,
    /// Approved security Issue/advisory reference when an accelerated removal
    /// window was authorized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security_exception: Option<String>,
}

impl DeprecationNotice {
    /// Project this deprecation notice into a standard [`ProtocolHint`] for
    /// call envelopes.
    pub fn to_hint(&self, subject: impl Into<String>) -> ProtocolHint {
        ProtocolHint {
            kind: ProtocolHintKind::Deprecation,
            code: "tool_deprecated".to_string(),
            subject: subject.into(),
            replacement: self.replacement.clone(),
            since: self.since.clone(),
            removal_version: Some(self.removal_version.clone()),
            action: self.action.clone(),
            message: self.message.clone(),
            security_exception: self.security_exception.clone(),
        }
    }

    /// Standardized `[DEPRECATED ...]` prefix prepended to a deprecated tool's
    /// description so legacy clients that ignore `_meta` still observe it.
    pub fn description_prefix(&self) -> String {
        match self.replacement.as_deref() {
            Some(replacement) if !replacement.trim().is_empty() => format!(
                "[DEPRECATED since {}; use `{replacement}`; scheduled removal in {}]",
                self.since, self.removal_version
            ),
            _ => format!(
                "[DEPRECATED since {}; scheduled removal in {}]",
                self.since, self.removal_version
            ),
        }
    }

    /// Ensure `description` begins with the standardized `[DEPRECATED ...]`
    /// prefix without duplicating it if already present.
    pub fn format_description(&self, description: &str) -> String {
        if description.starts_with("[DEPRECATED ") {
            description.to_string()
        } else {
            format!("{} {description}", self.description_prefix())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_hint_uses_canonical_snake_case_and_omits_optional_nones() {
        let hint = ProtocolHint {
            kind: ProtocolHintKind::Deprecation,
            code: "tool_deprecated".to_string(),
            subject: "nession_server_project_session_create".to_string(),
            replacement: Some("nession_session_create".to_string()),
            since: "1.6.0".to_string(),
            removal_version: Some("1.8.0".to_string()),
            action: "refresh_tools_and_migrate".to_string(),
            message: "Migrate to nession_session_create.".to_string(),
            security_exception: None,
        };
        let value = serde_json::to_value(&hint).unwrap();
        let object = value.as_object().unwrap();
        assert_eq!(object.get("kind").unwrap(), "deprecation");
        assert_eq!(object.get("code").unwrap(), "tool_deprecated");
        assert_eq!(
            object.get("subject").unwrap(),
            "nession_server_project_session_create"
        );
        assert_eq!(object.get("replacement").unwrap(), "nession_session_create");
        assert_eq!(object.get("since").unwrap(), "1.6.0");
        assert_eq!(object.get("removal_version").unwrap(), "1.8.0");
        assert_eq!(object.get("action").unwrap(), "refresh_tools_and_migrate");
        assert!(object.get("security_exception").is_none());
        for key in object.keys() {
            assert!(
                key.chars()
                    .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_'),
                "hint key `{key}` must be snake_case"
            );
        }
        let round_trip: ProtocolHint = serde_json::from_value(value).unwrap();
        assert_eq!(round_trip, hint);
    }

    #[test]
    fn deprecation_notice_projects_hint_and_standard_prefix() {
        let notice = DeprecationNotice {
            deprecated: true,
            replacement: Some("nession_session_create".to_string()),
            since: "1.6.0".to_string(),
            removal_version: "1.8.0".to_string(),
            action: "refresh_tools_and_migrate".to_string(),
            message: "Use nession_session_create with explicit scope.".to_string(),
            security_exception: None,
        };
        let hint = notice.to_hint("nession_server_project_session_create");
        assert_eq!(hint.kind, ProtocolHintKind::Deprecation);
        assert_eq!(hint.code, "tool_deprecated");
        assert_eq!(hint.subject, "nession_server_project_session_create");
        assert_eq!(hint.replacement.as_deref(), Some("nession_session_create"));
        assert_eq!(hint.since, "1.6.0");
        assert_eq!(hint.removal_version.as_deref(), Some("1.8.0"));

        let prefixed = notice.format_description("Create a Project Session.");
        assert_eq!(
            prefixed,
            "[DEPRECATED since 1.6.0; use `nession_session_create`; scheduled removal in 1.8.0] Create a Project Session."
        );
        assert_eq!(notice.format_description(&prefixed), prefixed);
        assert!(notice
            .format_description("No replacement")
            .contains("use `nession_session_create`"));

        let no_replacement = DeprecationNotice {
            replacement: None,
            ..notice
        };
        assert_eq!(
            no_replacement.description_prefix(),
            "[DEPRECATED since 1.6.0; scheduled removal in 1.8.0]"
        );
    }

    #[test]
    fn retirement_and_refresh_hint_kinds_serialize_as_snake_case() {
        assert_eq!(
            serde_json::to_value(ProtocolHintKind::Retirement).unwrap(),
            serde_json::json!("retirement")
        );
        assert_eq!(
            serde_json::to_value(ProtocolHintKind::RefreshRecommended).unwrap(),
            serde_json::json!("refresh_recommended")
        );
    }
}
