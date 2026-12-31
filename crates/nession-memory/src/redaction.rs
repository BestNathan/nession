//! Fail-closed pre-upload secret redaction and credential file deny-list (`SC-05`).
//!
//! Guarantees:
//! - Known native credential files are unconditionally denied before any read.
//! - Deterministic regex redaction replaces Bearer tokens, JWTs, GitHub PATs,
//!   AWS keys, provider API keys, PEM private keys (raw and JSON-escaped), and
//!   secret/token/password assignments with `[REDACTED:<KIND>]` while keeping
//!   JSONL structurally valid.
//! - An independent post-redaction scanner verifies zero residual secret
//!   patterns remain. Any redactor fault OR residual match fails closed with
//!   zero bytes emitted and zero raw secret bytes included in errors/logs.

use std::collections::BTreeMap;
use std::path::{Component, Path};
use std::sync::{Arc, OnceLock};

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::error::MemoryError;

/// Denied exact credential filenames (lowercase).
const DENIED_EXACT_FILENAMES: &[&str] = &[
    ".credentials.json",
    "credentials.json",
    "credentials",
    "auth.json",
    "oauth_creds.json",
    "application_default_credentials.json",
    "token.json",
    "tokens.json",
    ".netrc",
    "id_rsa",
    "id_ed25519",
    "id_ecdsa",
    "id_dsa",
];

/// Returns `true` if `path` refers to a forbidden credential/key/token file.
pub fn is_denied_credential_path(path: &Path) -> bool {
    for component in path.components() {
        let Component::Normal(name) = component else {
            continue;
        };
        let lower = name.to_string_lossy().to_ascii_lowercase();
        if DENIED_EXACT_FILENAMES.contains(&lower.as_str()) {
            return true;
        }
        if lower.starts_with("antigravity-oauth-token") {
            return true;
        }
        if lower.ends_with(".token")
            || lower.ends_with(".pem")
            || lower.ends_with(".key")
            || lower.ends_with(".p12")
            || lower.ends_with(".pfx")
            || lower.contains("oauth_cred")
            || lower.contains("secret_key")
        {
            return true;
        }
    }
    false
}

/// Classification of detected secret material (never carries the raw secret).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretKind {
    PemPrivateKey,
    Jwt,
    BearerToken,
    GitHubToken,
    AwsAccessKey,
    AwsSecretKey,
    ProviderApiKey,
    SecretAssignment,
}

impl SecretKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PemPrivateKey => "pem_private_key",
            Self::Jwt => "jwt",
            Self::BearerToken => "bearer_token",
            Self::GitHubToken => "github_token",
            Self::AwsAccessKey => "aws_access_key",
            Self::AwsSecretKey => "aws_secret_key",
            Self::ProviderApiKey => "provider_api_key",
            Self::SecretAssignment => "secret_assignment",
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Self::PemPrivateKey => "[REDACTED:PEM_PRIVATE_KEY]",
            Self::Jwt => "[REDACTED:JWT]",
            Self::BearerToken => "[REDACTED:BEARER_TOKEN]",
            Self::GitHubToken => "[REDACTED:GITHUB_TOKEN]",
            Self::AwsAccessKey => "[REDACTED:AWS_ACCESS_KEY]",
            Self::AwsSecretKey => "[REDACTED:AWS_SECRET_KEY]",
            Self::ProviderApiKey => "[REDACTED:API_KEY]",
            Self::SecretAssignment => "[REDACTED:SECRET]",
        }
    }
}

/// Summary of redaction actions applied to one segment (zero raw secret values).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactionReport {
    pub total_redactions: usize,
    pub counts_by_kind: BTreeMap<String, usize>,
}

/// Output of a successful fail-closed redaction pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedactedSegment {
    pub bytes: Vec<u8>,
    pub report: RedactionReport,
}

struct CompiledPattern {
    kind: SecretKind,
    regex: Regex,
    /// When true, replacement preserves capture group 1 (prefix) and replaces group 2.
    preserve_prefix_group: bool,
}

fn compile_pattern(
    kind: SecretKind,
    pattern: &str,
    preserve_prefix_group: bool,
) -> Result<CompiledPattern, MemoryError> {
    let regex = Regex::new(pattern).map_err(|_| MemoryError::FailClosedRedactorError {
        reason: format!("failed to compile redaction rule for {}", kind.as_str()),
    })?;
    Ok(CompiledPattern {
        kind,
        regex,
        preserve_prefix_group,
    })
}

fn redaction_rules() -> Result<&'static Vec<CompiledPattern>, MemoryError> {
    static RULES: OnceLock<Vec<CompiledPattern>> = OnceLock::new();
    if let Some(rules) = RULES.get() {
        return Ok(rules);
    }
    let rules = vec![
        // Multiline PEM private keys (raw newlines)
        compile_pattern(
            SecretKind::PemPrivateKey,
            r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?-----END [A-Z0-9 ]*PRIVATE KEY-----",
            false,
        )?,
        // JSON-escaped PEM private keys (literal \n)
        compile_pattern(
            SecretKind::PemPrivateKey,
            r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----(?:\\n|[^\\])*?-----END [A-Z0-9 ]*PRIVATE KEY-----",
            false,
        )?,
        // JWTs (header.payload.signature)
        compile_pattern(
            SecretKind::Jwt,
            r"\beyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\b",
            false,
        )?,
        // Authorization: Bearer <token> or standalone Bearer <token>
        compile_pattern(
            SecretKind::BearerToken,
            r"(?i)(\bBearer\s+)([A-Za-z0-9._~+/=-]{12,})",
            true,
        )?,
        // GitHub PATs / App tokens / OAuth tokens
        compile_pattern(
            SecretKind::GitHubToken,
            r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9_]{20,}\b|\bgithub_pat_[A-Za-z0-9_]{20,}\b",
            false,
        )?,
        // AWS access key IDs
        compile_pattern(
            SecretKind::AwsAccessKey,
            r"\b(?:AKIA|ASIA|AROA|AIDA)[0-9A-Z]{16}\b",
            false,
        )?,
        // AWS secret access key assignments
        compile_pattern(
            SecretKind::AwsSecretKey,
            r#"(?i)((?:aws_secret_access_key|secret_access_key)["']?\s*[:=]\s*["']?)([A-Za-z0-9/+=]{20,})"#,
            true,
        )?,
        // Provider API keys (OpenAI/Anthropic/Google/Slack)
        compile_pattern(
            SecretKind::ProviderApiKey,
            r"\b(?:sk-ant-[A-Za-z0-9_-]{12,}|sk-proj-[A-Za-z0-9_-]{12,}|sk-[A-Za-z0-9_-]{20,}|AIza[0-9A-Za-z_-]{20,}|xox[baprs]-[A-Za-z0-9-]{16,})\b",
            false,
        )?,
        // Generic secret/token/password assignments (raw or JSON key:value)
        compile_pattern(
            SecretKind::SecretAssignment,
            r#"(?i)((?:api[_-]?key|client[_-]?secret|access[_-]?token|refresh[_-]?token|auth[_-]?token|private[_-]?key|password|passwd|secret)["']?\s*[:=]\s*["']?)([A-Za-z0-9._~+/=-]{12,})"#,
            true,
        )?,
    ];
    let _ = RULES.set(rules);
    RULES
        .get()
        .ok_or_else(|| MemoryError::FailClosedRedactorError {
            reason: "redaction rule initialization failed".into(),
        })
}

/// Optional deterministic fault-injection hook for verifying fail-closed
/// behavior in tests (`SC-05`).
#[derive(Clone, Default)]
pub enum RedactorFaultMode {
    #[default]
    None,
    /// Simulate an internal redactor failure before emitting output.
    SimulateRedactorError,
    /// Inject a synthetic post-redaction scanner failure after redaction.
    SimulatePostScanMatch(SecretKind),
    /// Skip the replacement step so the independent post-redaction scanner
    /// catches any unredacted secret bytes and fails closed.
    BypassRedactionKeepScanner,
}

/// Independent post-redaction scanner rule table.
fn scanner_checks() -> Result<Vec<(SecretKind, Regex)>, MemoryError> {
    let specs: &[(SecretKind, &str)] = &[
        (
            SecretKind::PemPrivateKey,
            r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----",
        ),
        (
            SecretKind::Jwt,
            r"\beyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\b",
        ),
        (
            SecretKind::BearerToken,
            r"(?i)\bBearer\s+(?!\[REDACTED:)[A-Za-z0-9._~+/=-]{12,}",
        ),
        (
            SecretKind::GitHubToken,
            r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9_]{20,}\b|\bgithub_pat_[A-Za-z0-9_]{20,}\b",
        ),
        (
            SecretKind::AwsAccessKey,
            r"\b(?:AKIA|ASIA|AROA|AIDA)[0-9A-Z]{16}\b",
        ),
        (
            SecretKind::ProviderApiKey,
            r"\b(?:sk-ant-[A-Za-z0-9_-]{12,}|sk-proj-[A-Za-z0-9_-]{12,}|sk-[A-Za-z0-9_-]{20,}|AIza[0-9A-Za-z_-]{20,}|xox[baprs]-[A-Za-z0-9-]{16,})\b",
        ),
    ];
    let mut out = Vec::with_capacity(specs.len());
    for (kind, raw) in specs {
        // Avoid regex crate backreference/lookahead syntax issues: handle Bearer manually.
        if matches!(kind, SecretKind::BearerToken) {
            continue;
        }
        let regex = Regex::new(raw).map_err(|_| MemoryError::FailClosedRedactorError {
            reason: format!("failed to compile post-scan rule for {}", kind.as_str()),
        })?;
        out.push((*kind, regex));
    }
    Ok(out)
}

fn scan_unredacted_secret(text: &str) -> Result<Option<SecretKind>, MemoryError> {
    static BEARER_SCAN: OnceLock<Regex> = OnceLock::new();
    let bearer_re = if let Some(re) = BEARER_SCAN.get() {
        re
    } else {
        let compiled =
            Regex::new(r"(?i)\bBearer\s+([A-Za-z0-9._~+/=\[\]:-]{12,})").map_err(|_| {
                MemoryError::FailClosedRedactorError {
                    reason: "failed to compile bearer post-scan rule".into(),
                }
            })?;
        let _ = BEARER_SCAN.set(compiled);
        BEARER_SCAN
            .get()
            .ok_or_else(|| MemoryError::FailClosedRedactorError {
                reason: "bearer post-scan initialization failed".into(),
            })?
    };

    for caps in bearer_re.captures_iter(text) {
        if let Some(token) = caps.get(1) {
            if !token.as_str().starts_with("[REDACTED:") {
                return Ok(Some(SecretKind::BearerToken));
            }
        }
    }

    for (kind, regex) in scanner_checks()? {
        if regex.is_match(text) {
            return Ok(Some(kind));
        }
    }

    static ASSIGN_SCAN: OnceLock<Regex> = OnceLock::new();
    let assign_re = if let Some(re) = ASSIGN_SCAN.get() {
        re
    } else {
        let compiled = Regex::new(
            r#"(?i)(?:aws_secret_access_key|secret_access_key|api[_-]?key|client[_-]?secret|access[_-]?token|refresh[_-]?token|auth[_-]?token|private[_-]?key|password|passwd|secret)["']?\s*[:=]\s*["']?([A-Za-z0-9._~+/=\[\]:-]{12,})"#,
        )
        .map_err(|_| MemoryError::FailClosedRedactorError {
            reason: "failed to compile assignment post-scan rule".into(),
        })?;
        let _ = ASSIGN_SCAN.set(compiled);
        ASSIGN_SCAN
            .get()
            .ok_or_else(|| MemoryError::FailClosedRedactorError {
                reason: "assignment post-scan initialization failed".into(),
            })?
    };
    for caps in assign_re.captures_iter(text) {
        if let Some(val) = caps.get(1) {
            let v = val.as_str();
            if !v.starts_with("[REDACTED:") && !v.starts_with("${") {
                return Ok(Some(SecretKind::SecretAssignment));
            }
        }
    }

    Ok(None)
}

/// Deterministic two-phase fail-closed redaction gate.
#[derive(Clone, Default)]
pub struct RedactionGate {
    fault_mode: Arc<RedactorFaultMode>,
}

impl RedactionGate {
    pub fn new() -> Self {
        Self {
            fault_mode: Arc::new(RedactorFaultMode::None),
        }
    }

    pub fn with_fault_mode(mode: RedactorFaultMode) -> Self {
        Self {
            fault_mode: Arc::new(mode),
        }
    }

    /// Guard a source file path against known credential files.
    pub fn ensure_source_path_allowed(&self, path: &Path) -> Result<(), MemoryError> {
        if is_denied_credential_path(path) {
            let file_name = path.file_name().map_or_else(
                || "unknown".to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            return Err(MemoryError::CredentialDenied {
                reason: format!("denied credential filename '{file_name}'"),
            });
        }
        Ok(())
    }

    /// Redact and independently post-scan a UTF-8 JSONL segment before upload.
    ///
    /// Fails closed on non-UTF-8 bytes, redactor errors, or any residual secret
    /// pattern match after redaction. Never echoes secret bytes in error output.
    pub fn sanitize_segment(&self, raw_bytes: &[u8]) -> Result<RedactedSegment, MemoryError> {
        if matches!(
            self.fault_mode.as_ref(),
            RedactorFaultMode::SimulateRedactorError
        ) {
            return Err(MemoryError::FailClosedRedactorError {
                reason: "simulated redactor internal failure".into(),
            });
        }

        let input =
            std::str::from_utf8(raw_bytes).map_err(|_| MemoryError::FailClosedRedactorError {
                reason: "segment bytes are not valid UTF-8".into(),
            })?;

        let mut report = RedactionReport::default();
        let mut working = input.to_string();

        if !matches!(
            self.fault_mode.as_ref(),
            RedactorFaultMode::BypassRedactionKeepScanner
        ) {
            for rule in redaction_rules()? {
                let mut count = 0usize;
                let placeholder = rule.kind.placeholder();
                let next = if rule.preserve_prefix_group {
                    rule.regex
                        .replace_all(&working, |caps: &regex::Captures<'_>| {
                            let prefix = caps.get(1).map_or("", |m| m.as_str());
                            let secret = caps.get(2).map_or("", |m| m.as_str());
                            if secret.starts_with("[REDACTED:") || secret.starts_with("${") {
                                return caps
                                    .get(0)
                                    .map_or_else(String::new, |m| m.as_str().to_string());
                            }
                            count = count.saturating_add(1);
                            format!("{prefix}{placeholder}")
                        })
                        .into_owned()
                } else {
                    rule.regex
                        .replace_all(&working, |caps: &regex::Captures<'_>| {
                            let matched = caps.get(0).map_or("", |m| m.as_str());
                            if matched.starts_with("[REDACTED:") {
                                return matched.to_string();
                            }
                            count = count.saturating_add(1);
                            placeholder.to_string()
                        })
                        .into_owned()
                };
                if count > 0 {
                    report.total_redactions = report.total_redactions.saturating_add(count);
                    *report
                        .counts_by_kind
                        .entry(rule.kind.as_str().to_string())
                        .or_insert(0) += count;
                    working = next;
                }
            }
        }

        if let RedactorFaultMode::SimulatePostScanMatch(kind) = self.fault_mode.as_ref() {
            return Err(MemoryError::RedactionBlocked {
                reason: format!(
                    "post-redaction scanner detected residual secret category '{}'",
                    kind.as_str()
                ),
            });
        }

        if let Some(residual) = scan_unredacted_secret(&working)? {
            return Err(MemoryError::RedactionBlocked {
                reason: format!(
                    "post-redaction scanner detected residual secret category '{}'",
                    residual.as_str()
                ),
            });
        }

        Ok(RedactedSegment {
            bytes: working.into_bytes(),
            report,
        })
    }
}
