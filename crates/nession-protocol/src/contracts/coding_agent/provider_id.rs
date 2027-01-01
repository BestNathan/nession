//! Single canonical owner for Coding Agent provider identities (#5886).
//!
//! Runtime and protocol-v2 routing identify the three built-in Coding Agent
//! providers solely by [`CodingAgentProviderId`]:
//! - `"claude"` ([`CodingAgentProviderId::Claude`])
//! - `"codex"` ([`CodingAgentProviderId::Codex`])
//! - `"agy"` ([`CodingAgentProviderId::Agy`])
//!
//! This module is also the **sole** production legacy-compatibility boundary
//! mapping persisted/v1 `"claude-code"` inputs (and known process aliases such
//! as `"claude.exe"` / `"antigravity"` / `"agy-cli"`) onto their canonical
//! [`CodingAgentProviderId`]. Existing SQLite Worker/Timer records and external
//! v1 Worker wire payloads remain backward-compatible via
//! [`CodingAgentProviderId::parse_legacy_compat`] and
//! [`CodingAgentProviderId::legacy_worker_v1_wire_id`].

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Canonical Coding Agent provider identifier.
///
/// Serializes canonically as `"claude" | "codex" | "agy"`.
/// Deserialization accepts legacy `"claude-code"` via explicit serde alias.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum CodingAgentProviderId {
    #[serde(rename = "claude", alias = "claude-code")]
    Claude,
    #[serde(rename = "codex")]
    Codex,
    #[serde(rename = "agy")]
    Agy,
}

/// Error returned when parsing an unrecognized provider identifier string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownCodingAgentProviderId(pub String);

impl fmt::Display for UnknownCodingAgentProviderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "unknown coding agent provider id `{}`; expected one of: claude, codex, agy (legacy alias: claude-code)",
            self.0
        )
    }
}

impl std::error::Error for UnknownCodingAgentProviderId {}

const CANONICAL_VALUES: &[&str] = &["claude", "codex", "agy"];
const LEGACY_WORKER_V1_WIRE_VALUES: &[&str] = &["claude-code", "codex", "agy"];
const LEGACY_COMPAT_INPUT_VALUES: &[&str] = &["claude", "claude-code", "codex", "agy"];

impl CodingAgentProviderId {
    /// All canonical Coding Agent provider IDs in deterministic order.
    pub const ALL: [Self; 3] = [Self::Claude, Self::Codex, Self::Agy];

    /// Canonical runtime/wire identifier (`"claude" | "codex" | "agy"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Agy => "agy",
        }
    }

    /// Strict canonical parser accepting only `"claude" | "codex" | "agy"`.
    ///
    /// Rejects legacy `"claude-code"`; use [`Self::parse_legacy_compat`] at
    /// explicit persisted/v1 compatibility boundaries.
    #[must_use]
    pub const fn parse_canonical(value: &str) -> Option<Self> {
        match value.as_bytes() {
            b"claude" => Some(Self::Claude),
            b"codex" => Some(Self::Codex),
            b"agy" => Some(Self::Agy),
            _ => None,
        }
    }

    /// Exact `const fn` legacy-compatibility parser accepting canonical
    /// `"claude" | "codex" | "agy"` plus legacy `"claude-code"`.
    #[must_use]
    pub const fn parse_legacy_compat_exact(value: &str) -> Option<Self> {
        match value.as_bytes() {
            b"claude" | b"claude-code" => Some(Self::Claude),
            b"codex" => Some(Self::Codex),
            b"agy" => Some(Self::Agy),
            _ => None,
        }
    }

    /// Legacy-compatibility parser trimming surrounding whitespace and mapping
    /// persisted/v1 `"claude-code"` onto [`Self::Claude`].
    #[must_use]
    pub fn parse_legacy_compat(value: &str) -> Option<Self> {
        Self::parse_legacy_compat_exact(value.trim())
    }

    /// Case-insensitive parser accepting canonical IDs, legacy `"claude-code"`,
    /// and known CLI/process aliases (`claude.exe`, `codex.exe`, `agy.exe`,
    /// `antigravity`, `agy-cli`).
    #[must_use]
    pub fn parse_process_or_alias(value: &str) -> Option<Self> {
        let trimmed = value.trim();
        if trimmed.eq_ignore_ascii_case("claude")
            || trimmed.eq_ignore_ascii_case("claude-code")
            || trimmed.eq_ignore_ascii_case("claude.exe")
        {
            Some(Self::Claude)
        } else if trimmed.eq_ignore_ascii_case("codex") || trimmed.eq_ignore_ascii_case("codex.exe")
        {
            Some(Self::Codex)
        } else if trimmed.eq_ignore_ascii_case("agy")
            || trimmed.eq_ignore_ascii_case("agy.exe")
            || trimmed.eq_ignore_ascii_case("antigravity")
            || trimmed.eq_ignore_ascii_case("agy-cli")
        {
            Some(Self::Agy)
        } else {
            None
        }
    }

    /// Normalize known provider aliases onto their canonical string, passing
    /// unrecognized identifiers (e.g., `"shell"`, `"osc7501"`, test stubs)
    /// through trimmed.
    #[must_use]
    pub fn normalize_or_passthrough(value: &str) -> &str {
        let trimmed = value.trim();
        if let Some(canonical) = Self::parse_process_or_alias(trimmed) {
            canonical.as_str()
        } else {
            trimmed
        }
    }

    /// Explicit Worker v1 wire and SQLite backward-compatibility projection.
    ///
    /// Preserves existing v1 Worker wire contracts and persisted SQLite rows
    /// where Claude Code is spelled `"claude-code"`. Runtime and Coding Agent
    /// routing MUST use [`Self::as_str`] instead.
    #[must_use]
    pub const fn legacy_worker_v1_wire_id(self) -> &'static str {
        match self {
            Self::Claude => "claude-code",
            Self::Codex => "codex",
            Self::Agy => "agy",
        }
    }

    /// Slice of canonical runtime/wire provider ID strings.
    #[must_use]
    pub const fn canonical_values() -> &'static [&'static str] {
        CANONICAL_VALUES
    }

    /// Slice of Worker v1 backward-compatibility wire/SQLite strings.
    #[must_use]
    pub const fn legacy_worker_v1_wire_values() -> &'static [&'static str] {
        LEGACY_WORKER_V1_WIRE_VALUES
    }

    /// Slice of accepted persisted/v1 input strings (canonical + legacy alias).
    #[must_use]
    pub const fn legacy_compat_input_values() -> &'static [&'static str] {
        LEGACY_COMPAT_INPUT_VALUES
    }
}

impl fmt::Display for CodingAgentProviderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl AsRef<str> for CodingAgentProviderId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl FromStr for CodingAgentProviderId {
    type Err = UnknownCodingAgentProviderId;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse_legacy_compat(s)
            .ok_or_else(|| UnknownCodingAgentProviderId(s.trim().to_string()))
    }
}

impl PartialEq<str> for CodingAgentProviderId {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for CodingAgentProviderId {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl PartialEq<String> for CodingAgentProviderId {
    fn eq(&self, other: &String) -> bool {
        self.as_str() == other.as_str()
    }
}
