//! Path containment, identity validation, and secret redaction for `nession-agy` (#4873).
//!
//! ## Security boundaries
//!
//! - Never accept client-supplied filesystem paths. Every resource access resolves
//!   an opaque identifier strictly within an authorized Session root.
//! - Validate `realpath`/symlink containment at open time so a symlink cannot
//!   escape the authorized conversation or artifact root.
//! - Explicitly refuse known credential/token filenames as defense-in-depth:
//!   Nession never discovers, probes, reads, or persists AGY credentials.
//! - Redact bearer tokens, API keys, JWTs, and secret assignments before any
//!   hook evidence, transcript diagnostic, or native CLI error crosses a trust
//!   boundary.

use std::path::{Component, Path, PathBuf};

/// Maximum length of a validated conversation identifier.
pub const MAX_CONVERSATION_ID_LEN: usize = 128;

/// Maximum length of a redacted error message returned over protocol boundaries.
pub const MAX_SAFE_ERROR_LEN: usize = 512;

/// File name patterns that must never be opened by history/artifact readers.
///
/// Nession does not discover or read credentials; this list is defense-in-depth
/// against symlink tricks or unexpected files inside a conversation directory.
const FORBIDDEN_CREDENTIAL_FILENAMES: &[&str] = &[
    "antigravity-oauth-token",
    "oauth_creds.json",
    "application_default_credentials.json",
    "credentials.json",
    "credentials",
    "token.json",
    "tokens.json",
    ".netrc",
];

/// Validate a native AGY conversation ID.
///
/// Accepts full ASCII identifiers (such as UUIDs like
/// `11111111-2222-3333-4444-555555555555` or opaque slug IDs) while rejecting
/// path separators, traversal segments, whitespace, NUL bytes, and truncated
/// display placeholders (`...` or `…`).
pub fn is_valid_conversation_id(id: &str) -> bool {
    if id.is_empty() || id.len() > MAX_CONVERSATION_ID_LEN {
        return false;
    }
    if id == "." || id == ".." || id.contains("..") || id.contains('…') {
        return false;
    }
    id.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Check whether a conversation ID looks like a full canonical identifier rather
/// than a truncated display prefix.
///
/// `agy 1.5.21` emits full 36-character hyphenated UUIDs in
/// `agy conversations list`. Shorter prefixes (< 16 chars) or ellipsis-suffixed
/// strings are treated as non-authoritative display IDs.
pub fn is_full_conversation_id(id: &str) -> bool {
    is_valid_conversation_id(id) && id.len() >= 16
}

/// Returns true if a path targets a forbidden credential/token file.
pub fn is_forbidden_credential_path(path: &Path) -> bool {
    for component in path.components() {
        let Component::Normal(name) = component else {
            continue;
        };
        let lower = name.to_string_lossy().to_ascii_lowercase();
        if FORBIDDEN_CREDENTIAL_FILENAMES.contains(&lower.as_str()) {
            return true;
        }
        if lower.ends_with(".pem")
            || lower.ends_with(".key")
            || lower.ends_with(".p12")
            || lower.contains("oauth_cred")
            || lower.contains("secret_key")
        {
            return true;
        }
    }
    false
}

/// Resolve `relative` strictly inside `authorized_root`, verifying canonical
/// realpath containment and rejecting symlinks that escape `authorized_root` or
/// target credential files.
pub fn resolve_contained_path(authorized_root: &Path, relative: &Path) -> Result<PathBuf, String> {
    if relative.is_absolute() {
        return Err("absolute_path_denied".to_string());
    }
    for comp in relative.components() {
        match comp {
            Component::Normal(_) => {}
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err("path_traversal_denied".to_string());
            }
        }
    }

    let canonical_root = std::fs::canonicalize(authorized_root)
        .map_err(|_| "authorized_root_unavailable".to_string())?;
    let candidate = canonical_root.join(relative);

    if is_forbidden_credential_path(&candidate) {
        return Err("credential_path_denied".to_string());
    }

    let canonical_target =
        std::fs::canonicalize(&candidate).map_err(|_| "resource_not_found".to_string())?;

    if !canonical_target.starts_with(&canonical_root) {
        return Err("symlink_escape_denied".to_string());
    }
    if is_forbidden_credential_path(&canonical_target) {
        return Err("credential_path_denied".to_string());
    }

    Ok(canonical_target)
}

/// Verify that an already-known absolute `candidate` (e.g. a Hook-reported
/// `transcript_path` or `artifact_directory_path`) is contained within
/// `authorized_root` after realpath resolution.
pub fn verify_contained_absolute_path(
    authorized_root: &Path,
    candidate: &Path,
) -> Result<PathBuf, String> {
    if !candidate.is_absolute() {
        return Err("relative_path_denied".to_string());
    }
    if is_forbidden_credential_path(candidate) {
        return Err("credential_path_denied".to_string());
    }
    let canonical_root = std::fs::canonicalize(authorized_root)
        .map_err(|_| "authorized_root_unavailable".to_string())?;
    let canonical_target =
        std::fs::canonicalize(candidate).map_err(|_| "resource_not_found".to_string())?;

    if !canonical_target.starts_with(&canonical_root) {
        return Err("symlink_escape_denied".to_string());
    }
    if is_forbidden_credential_path(&canonical_target) {
        return Err("credential_path_denied".to_string());
    }

    Ok(canonical_target)
}

/// Derive the native AGY app data root from an explicit Session `HOME`.
///
/// Never falls back to the Agent daemon's `HOME` or `dirs::home_dir()`.
pub fn agy_app_data_root(session_home: &Path) -> PathBuf {
    session_home.join(".gemini").join("antigravity-cli")
}

/// Validate an effective native AGY app data root path.
///
/// Rejects relative paths, parent-directory traversal, forbidden credential
/// paths, and symlinked root directories (when the root already exists).
pub fn validate_app_data_root(app_data_root: &Path) -> Result<PathBuf, String> {
    if !app_data_root.is_absolute() {
        return Err("relative_root_denied".to_string());
    }
    if app_data_root
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err("path_traversal_denied".to_string());
    }
    if is_forbidden_credential_path(app_data_root) {
        return Err("credential_path_denied".to_string());
    }
    if let Ok(meta) = std::fs::symlink_metadata(app_data_root) {
        if meta.file_type().is_symlink() {
            return Err("symlink_root_denied".to_string());
        }
        let resolved = std::fs::canonicalize(app_data_root)
            .map_err(|_| "authorized_root_unavailable".to_string())?;
        if is_forbidden_credential_path(&resolved) {
            return Err("credential_path_denied".to_string());
        }
        return Ok(resolved);
    }
    Ok(app_data_root.to_path_buf())
}

/// Derive the native AGY brain directory for `conversation_id` under an
/// already-validated `app_data_root`.
pub fn agy_conversation_brain_dir_in_root(
    app_data_root: &Path,
    conversation_id: &str,
) -> Result<PathBuf, String> {
    if !is_full_conversation_id(conversation_id) {
        return Err("invalid_conversation_id".to_string());
    }
    Ok(app_data_root.join("brain").join(conversation_id))
}

/// Derive the native AGY transcript logs directory for `conversation_id` under
/// an already-validated `app_data_root`.
pub fn agy_conversation_logs_dir_in_root(
    app_data_root: &Path,
    conversation_id: &str,
) -> Result<PathBuf, String> {
    Ok(
        agy_conversation_brain_dir_in_root(app_data_root, conversation_id)?
            .join(".system_generated")
            .join("logs"),
    )
}

/// Derive the native AGY brain directory for `conversation_id` under
/// `session_home`.
pub fn agy_conversation_brain_dir(
    session_home: &Path,
    conversation_id: &str,
) -> Result<PathBuf, String> {
    agy_conversation_brain_dir_in_root(&agy_app_data_root(session_home), conversation_id)
}

/// Derive the native AGY transcript logs directory for `conversation_id`.
pub fn agy_conversation_logs_dir(
    session_home: &Path,
    conversation_id: &str,
) -> Result<PathBuf, String> {
    agy_conversation_logs_dir_in_root(&agy_app_data_root(session_home), conversation_id)
}

/// Redact secrets (bearer tokens, Google API keys, OAuth tokens, JWTs,
/// `*_TOKEN=` / `*_KEY=` / `*_SECRET=` assignments) from text crossing a trust
/// boundary.
pub fn redact_secrets(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut remaining = input;

    while !remaining.is_empty() {
        // Check for Bearer / Basic authorization headers (case-insensitive).
        if let Some(rest) = strip_ascii_prefix_ignore_case(remaining, "bearer ") {
            out.push_str("Bearer [REDACTED]");
            remaining = skip_token_chars(rest);
            continue;
        }
        // OAuth / authorization URLs that may carry codes, states, or tokens.
        if let Some((placeholder, rest)) = redact_oauth_url(remaining) {
            out.push_str(placeholder);
            remaining = rest;
            continue;
        }
        // Raw credential/token/key file paths.
        if let Some((placeholder, rest)) = redact_credential_path_token(remaining) {
            out.push_str(placeholder);
            remaining = rest;
            continue;
        }
        // Google API keys (AIza...), OAuth access tokens (ya29...), refresh tokens (1//...),
        // Anthropic/OpenAI-style keys (sk-...), GitHub tokens (ghp_/gho_/github_pat_).
        if remaining.starts_with("AIza")
            || remaining.starts_with("ya29.")
            || remaining.starts_with("1//")
            || remaining.starts_with("sk-")
            || remaining.starts_with("ghp_")
            || remaining.starts_with("gho_")
            || remaining.starts_with("github_pat_")
        {
            out.push_str("[REDACTED]");
            remaining = skip_token_chars(remaining);
            continue;
        }
        // JWTs (three base64url segments starting with eyJ).
        if remaining.starts_with("eyJ") {
            let token_len = remaining
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
                .count();
            let candidate = &remaining[..token_len];
            if candidate.matches('.').count() == 2 && candidate.len() >= 24 {
                out.push_str("[REDACTED_JWT]");
                remaining = &remaining[token_len..];
                continue;
            }
        }
        // Key-value secret assignments like API_KEY=..., ACCESS_TOKEN: ...
        if let Some((prefix, after_val)) = redact_secret_assignment(remaining) {
            out.push_str(prefix);
            out.push_str("[REDACTED]");
            remaining = after_val;
            continue;
        }

        let Some(ch) = remaining.chars().next() else {
            break;
        };
        out.push(ch);
        remaining = remaining.get(ch.len_utf8()..).unwrap_or_default();
    }

    out
}

/// Redact and bound a native AGY error message for safe display without leaking
/// credentials or inferring authentication state.
pub fn sanitize_error_message(raw: &str) -> String {
    let redacted = redact_secrets(raw);
    let collapsed = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.len() <= MAX_SAFE_ERROR_LEN {
        collapsed
    } else {
        let mut end = MAX_SAFE_ERROR_LEN;
        while !collapsed.is_char_boundary(end) && end > 0 {
            end -= 1;
        }
        format!("{}...", &collapsed[..end])
    }
}

fn strip_ascii_prefix_ignore_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() < prefix.len() {
        return None;
    }
    let head = s.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn skip_token_chars(s: &str) -> &str {
    let len = s
        .bytes()
        .take_while(|b| {
            !b.is_ascii_whitespace()
                && !matches!(b, b'"' | b'\'' | b',' | b';' | b')' | b']' | b'}' | b'\\')
        })
        .count();
    &s[len..]
}

fn redact_secret_assignment(s: &str) -> Option<(&str, &str)> {
    const SECRET_KEYS: &[&str] = &[
        "api_key=",
        "api_key:",
        "apikey=",
        "access_token=",
        "access_token:",
        "refresh_token=",
        "refresh_token:",
        "id_token=",
        "client_secret=",
        "storage_scope_id=",
        "storage_scope_id:",
        "authorization:",
    ];
    for key in SECRET_KEYS {
        if let Some(rest) = strip_ascii_prefix_ignore_case(s, key) {
            let trimmed_start = rest.len() - rest.trim_start_matches([' ', '"', '\'']).len();
            let prefix_len = key.len() + trimmed_start;
            let after_val = skip_token_chars(&s[prefix_len..]);
            return Some((&s[..prefix_len], after_val));
        }
    }
    None
}

fn redact_oauth_url(s: &str) -> Option<(&'static str, &str)> {
    if !(strip_ascii_prefix_ignore_case(s, "https://").is_some()
        || strip_ascii_prefix_ignore_case(s, "http://").is_some())
    {
        return None;
    }
    let url_len = s
        .bytes()
        .take_while(|b| {
            !b.is_ascii_whitespace()
                && !matches!(
                    b,
                    b'"' | b'\'' | b',' | b';' | b')' | b']' | b'}' | b'>' | b'\\'
                )
        })
        .count();
    let candidate = s.get(..url_len)?;
    let lower = candidate.to_ascii_lowercase();
    let is_oauth = lower.starts_with("https://accounts.google.com/")
        || lower.starts_with("http://accounts.google.com/")
        || lower.contains("oauth")
        || lower.contains("/authorize")
        || lower.contains("code=")
        || lower.contains("token=")
        || lower.contains("state=")
        || lower.contains("client_secret=");
    is_oauth.then_some(("[REDACTED_URL]", &s[url_len..]))
}

fn redact_credential_path_token(s: &str) -> Option<(&'static str, &str)> {
    let starts_like_path = s.starts_with('/') || s.starts_with("~/") || s.starts_with("./");
    if !starts_like_path {
        return None;
    }
    let tok_len = s
        .bytes()
        .take_while(|b| {
            !b.is_ascii_whitespace()
                && !matches!(
                    b,
                    b'"' | b'\'' | b',' | b';' | b')' | b']' | b'}' | b'>' | b':' | b'\\'
                )
        })
        .count();
    let candidate = s.get(..tok_len)?;
    let lower = candidate.to_ascii_lowercase();
    let sensitive = lower.contains("antigravity-oauth-token")
        || lower.contains("oauth_creds.json")
        || lower.contains("application_default_credentials.json")
        || lower.contains("credentials.json")
        || lower.contains("agy-scope-key")
        || lower.contains(".netrc")
        || lower.ends_with(".pem")
        || lower.ends_with(".key")
        || lower.ends_with(".p12");
    sensitive.then_some(("[REDACTED_PATH]", &s[tok_len..]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn conversation_id_validation_rejects_traversal_and_truncated_ids() {
        assert!(is_full_conversation_id(
            "11111111-2222-3333-4444-555555555555"
        ));
        assert!(!is_full_conversation_id("11111111"));
        assert!(!is_full_conversation_id("11111111..."));
        assert!(!is_full_conversation_id("11111111…"));
        assert!(!is_full_conversation_id("../etc/passwd"));
        assert!(!is_full_conversation_id("a/b"));
        assert!(!is_full_conversation_id(""));
    }

    #[test]
    fn redacts_tokens_api_keys_jwts_and_assignments() {
        let raw = "Authorization: Bearer ya29.secret_tok_123 AIzaSyFakeKey1234567890 api_key=mysecretvalue eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.signature12345";
        let redacted = redact_secrets(raw);
        assert!(!redacted.contains("ya29.secret_tok_123"));
        assert!(!redacted.contains("AIzaSyFakeKey1234567890"));
        assert!(!redacted.contains("mysecretvalue"));
        assert!(!redacted.contains("signature12345"));
        assert!(redacted.contains("[REDACTED]"));
        assert!(redacted.contains("[REDACTED_JWT]"));

        // JSON escape sequences (e.g. \n) must not be swallowed into the redacted token.
        let json_escaped = r#"<SYSTEM_MESSAGE>\nBearer tok123\n</SYSTEM_MESSAGE>"#;
        let escaped_redacted = redact_secrets(json_escaped);
        assert_eq!(
            escaped_redacted,
            r#"<SYSTEM_MESSAGE>\nBearer [REDACTED]\n</SYSTEM_MESSAGE>"#
        );
    }

    #[test]
    fn redacts_oauth_urls_credential_paths_and_storage_scope_id() {
        let raw =
            "visit https://accounts.google.com/o/oauth2/v2/auth?client_id=abc&code=secretcode \
                   token file /Users/test/.gemini/antigravity-cli/antigravity-oauth-token-unified \
                   storage_scope_id=opaque-scope-secret-12345";
        let redacted = redact_secrets(raw);
        assert!(!redacted.contains("accounts.google.com"));
        assert!(!redacted.contains("secretcode"));
        assert!(!redacted.contains("antigravity-oauth-token-unified"));
        assert!(!redacted.contains("opaque-scope-secret-12345"));
        assert!(redacted.contains("[REDACTED_URL]"));
        assert!(redacted.contains("[REDACTED_PATH]"));
        assert!(redacted.contains("storage_scope_id=[REDACTED]"));
    }

    #[test]
    fn rejects_credential_paths_and_symlink_escape() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let secret_file = outside.path().join("outside.txt");
        fs::write(&secret_file, "outside").unwrap();

        let cred_file = dir.path().join("oauth_creds.json");
        fs::write(&cred_file, "{}").unwrap();
        assert_eq!(
            resolve_contained_path(dir.path(), Path::new("oauth_creds.json")),
            Err("credential_path_denied".to_string())
        );

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&secret_file, dir.path().join("escape.txt")).unwrap();
            assert_eq!(
                resolve_contained_path(dir.path(), Path::new("escape.txt")),
                Err("symlink_escape_denied".to_string())
            );
        }

        assert_eq!(
            resolve_contained_path(dir.path(), Path::new("../outside.txt")),
            Err("path_traversal_denied".to_string())
        );
    }
}
