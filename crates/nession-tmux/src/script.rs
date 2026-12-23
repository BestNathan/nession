//! Bounded stream/file transport and literal tmux command-line encoding (#5237).
//!
//! `nession-tmux` is the single owner of tmux command-stream grammar, literal
//! argument encoding, payload budgets, stderr redaction, and private temporary
//! script lifecycle. Callers above this crate keep typed [`NewSession`] and
//! [`NewSessionEnvContract`] inputs and never construct tmux command lines or
//! shell-eval strings.
//!
//! ## Why stream/file transport exists
//!
//! Passing `-e KEY=VALUE` or large `set-environment` values through `tmux`
//! process `argv` hits tmux's client-to-server IPC packet limit
//! (`MAX_IMSGSIZE`, ~16 KiB on tmux 3.5a/3.6b -> `command too long`) and
//! exposes values in process argument vectors. Delivering the generated command
//! stream over `tmux -S <socket> [start-server ;] source-file -` (piped stdin,
//! closed on EOF) — or a private `0600` `O_EXCL` temporary file when a
//! supported tmux lacks stdin `-` — avoids argv length limits and keeps user
//! environment values out of `argv`.
//!
//! ## Tmux literal grammar
//!
//! Every generated argument is encoded by [`encode_tmux_arg`] using tmux's
//! actual `cmd-parse.y` quoting rules:
//!
//! - Single quotes `'...'` are strictly literal in tmux: no `$VAR`, `${VAR}`,
//!   `#{format}`, `~` tilde expansion, `\` escape processing, `;` command
//!   separation, `#` comments, or `%if`/`%hidden` directives.
//! - The only characters that cannot appear verbatim inside single-line `'...'`
//!   are `'`, `\n`, and `\r`. Those three are emitted as adjacent fixed
//!   double-quoted tokens `"'"`, `"\n"`, and `"\r"`, which tmux concatenates
//!   into the same single argument without any interpolation.
//! - NUL (`\0`) is rejected before any tmux process is spawned.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};

use crate::ops::NewSession;

/// Default maximum total encoded bytes for one tmux command stream (2 MiB).
pub const DEFAULT_MAX_STREAM_BYTES: usize = 2 * 1024 * 1024;
/// Default maximum byte length of a single environment variable value (128 KiB,
/// aligned with Linux `MAX_ARG_STRLEN` so accepted values stay within host exec
/// limits while exceeding tmux's ~16 KiB legacy IPC packet limit).
pub const DEFAULT_MAX_ENV_VALUE_BYTES: usize = 128 * 1024;
/// Default maximum number of environment variables in one `new-session` or
/// batched environment operation.
pub const DEFAULT_MAX_ENV_VARS: usize = 4_096;
/// Default maximum number of `-r` / `/usr/bin/env -u` masked keys per create.
pub const DEFAULT_MAX_ENV_REMOVE_VARS: usize = 512;
/// Default maximum total byte length of the initial pane launch command argv
/// (including any `/usr/bin/env -u ...` prefix).
pub const DEFAULT_MAX_LAUNCH_COMMAND_BYTES: usize = 64 * 1024;
/// Default maximum number of commands in a single streamed `source-file` script.
pub const DEFAULT_MAX_COMMANDS_PER_STREAM: usize = 4_096;
/// Byte threshold above which even a single `set_environment` call switches
/// from argv to stream/file transport (well below tmux's ~16 KiB `MAX_IMSGSIZE`).
pub const DEFAULT_ARGV_ENV_THRESHOLD_BYTES: usize = 4_096;

/// Hard bounds enforced before spawning tmux or mutating any Session state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnvTransportLimits {
    pub max_stream_bytes: usize,
    pub max_value_bytes: usize,
    pub max_env_vars: usize,
    pub max_env_remove_vars: usize,
    pub max_launch_command_bytes: usize,
    pub max_commands: usize,
    pub argv_env_threshold_bytes: usize,
}

impl Default for EnvTransportLimits {
    fn default() -> Self {
        Self {
            max_stream_bytes: DEFAULT_MAX_STREAM_BYTES,
            max_value_bytes: DEFAULT_MAX_ENV_VALUE_BYTES,
            max_env_vars: DEFAULT_MAX_ENV_VARS,
            max_env_remove_vars: DEFAULT_MAX_ENV_REMOVE_VARS,
            max_launch_command_bytes: DEFAULT_MAX_LAUNCH_COMMAND_BYTES,
            max_commands: DEFAULT_MAX_COMMANDS_PER_STREAM,
            argv_env_threshold_bytes: DEFAULT_ARGV_ENV_THRESHOLD_BYTES,
        }
    }
}

/// Transport selection mode for `source-file` execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StreamTransportMode {
    /// Prefer piped `source-file -`; fall back to a private `0600` temp file
    /// only when tmux explicitly reports that `-` stdin is unsupported and no
    /// side effect occurred.
    #[default]
    Auto,
    /// Always use the private `0600` `O_EXCL` temporary file path. Exposed for
    /// deterministic testing and platforms/versions known to lack `source-file -`.
    ForcePrivateFile,
}

/// Which stream transport actually delivered a `source-file` payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamTransportUsed {
    Stdin,
    PrivateFile,
}

/// Validate an environment variable name before encoding or spawning tmux.
///
/// Rejects empty names, NUL bytes, `=`, leading `-` (which tmux would parse as
/// a flag or removal marker), and any ASCII control or whitespace characters.
pub fn validate_env_key(key: &str) -> Result<()> {
    if key.is_empty() {
        anyhow::bail!("environment variable name must not be empty");
    }
    let display_key = if key.len() > 64 {
        let prefix = key.get(..key.floor_char_boundary(64)).unwrap_or(key);
        format!("{prefix}...")
    } else {
        key.to_string()
    };
    if key.starts_with('-') {
        anyhow::bail!("environment variable name {display_key:?} must not start with '-'");
    }
    for byte in key.bytes() {
        if byte == b'=' {
            anyhow::bail!("environment variable name {display_key:?} contains =");
        }
        if byte == 0 || byte <= 0x20 || byte == 0x7f {
            anyhow::bail!(
                "environment variable name {display_key:?} contains invalid byte 0x{byte:02x}"
            );
        }
    }
    Ok(())
}

/// Validate that a raw tmux argument contains no NUL byte.
///
/// Error messages never include the raw value.
pub fn validate_tmux_arg(raw: &str, label: &str) -> Result<()> {
    if raw.as_bytes().contains(&0) {
        anyhow::bail!("tmux {label} contains a NUL byte");
    }
    Ok(())
}

/// Validate one `(key, value)` environment entry against grammar and budget.
pub fn validate_env_entry(key: &str, value: &str, limits: &EnvTransportLimits) -> Result<()> {
    validate_env_key(key)?;
    validate_tmux_arg(value, "environment value")?;
    if value.len() > limits.max_value_bytes {
        anyhow::bail!(
            "environment variable {key} exceeds per-value limit ({} bytes > {} bytes)",
            value.len(),
            limits.max_value_bytes
        );
    }
    Ok(())
}

/// Encode one argument as a strictly literal tmux `source-file` token.
///
/// Guarantees:
/// - Rejects NUL (`\0`).
/// - Output is always quoted (`'...'` / `"..."`), so it can never be parsed as
///   a comment (`#`), directive (`%if`), tilde expansion (`~`), command
///   separator (`;`), or parse-time `KEY=VALUE` assignment.
/// - Output contains no raw `\n`, `\r`, or `\0`, keeping every command on one
///   line.
/// - No `$`, `${...}`, `#{...}`, `\`, or shell expansion can occur.
pub fn encode_tmux_arg(raw: &str) -> Result<String> {
    validate_tmux_arg(raw, "argument")?;
    if raw.is_empty() {
        return Ok("''".to_string());
    }

    let mut out = String::with_capacity(raw.len() + 2);
    let mut in_single = false;

    for ch in raw.chars() {
        match ch {
            '\'' => {
                if in_single {
                    out.push('\'');
                    in_single = false;
                }
                out.push_str("\"'\"");
            }
            '\n' => {
                if in_single {
                    out.push('\'');
                    in_single = false;
                }
                out.push_str("\"\\n\"");
            }
            '\r' => {
                if in_single {
                    out.push('\'');
                    in_single = false;
                }
                out.push_str("\"\\r\"");
            }
            other => {
                if !in_single {
                    out.push('\'');
                    in_single = true;
                }
                out.push(other);
            }
        }
    }

    if in_single {
        out.push('\'');
    }

    Ok(out)
}

/// Encode a complete `new-session` command line for `source-file` delivery.
///
/// Validates all inputs and enforces [`EnvTransportLimits`] before returning.
pub fn encode_new_session_script(
    request: &NewSession,
    launch_command: &[String],
    limits: &EnvTransportLimits,
) -> Result<String> {
    if request.name.is_empty() {
        anyhow::bail!("tmux session name must not be empty");
    }
    validate_tmux_arg(&request.name, "session name")?;
    validate_tmux_arg(&request.working_dir, "working directory")?;

    if request.env.len() > limits.max_env_vars {
        anyhow::bail!(
            "session environment variable count exceeds limit ({} > {})",
            request.env.len(),
            limits.max_env_vars
        );
    }

    let mut launch_bytes = 0usize;
    for arg in launch_command {
        validate_tmux_arg(arg, "launch command argument")?;
        launch_bytes = launch_bytes.saturating_add(arg.len() + 1);
    }
    if launch_bytes > limits.max_launch_command_bytes {
        anyhow::bail!(
            "launch command exceeds argument budget ({launch_bytes} bytes > {} bytes)",
            limits.max_launch_command_bytes
        );
    }

    for (key, value) in &request.env {
        validate_env_entry(key, value, limits)?;
    }

    let mut script = String::with_capacity(256 + request.env.len() * 32);
    script.push_str("new-session -d -s ");
    script.push_str(&encode_tmux_arg(&request.name)?);
    script.push_str(&format!(" -x {} -y {} -c ", request.width, request.height));
    script.push_str(&encode_tmux_arg(&request.working_dir)?);

    for (key, value) in &request.env {
        script.push_str(" -e ");
        let mut pair = String::with_capacity(key.len() + 1 + value.len());
        pair.push_str(key);
        pair.push('=');
        pair.push_str(value);
        script.push_str(&encode_tmux_arg(&pair)?);
        if script.len() > limits.max_stream_bytes {
            anyhow::bail!(
                "encoded tmux create-session stream exceeds budget ({} bytes > {} bytes)",
                script.len(),
                limits.max_stream_bytes
            );
        }
    }

    if !launch_command.is_empty() {
        script.push_str(" --");
        for arg in launch_command {
            script.push(' ');
            script.push_str(&encode_tmux_arg(arg)?);
            if script.len() > limits.max_stream_bytes {
                anyhow::bail!(
                    "encoded tmux create-session stream exceeds budget ({} bytes > {} bytes)",
                    script.len(),
                    limits.max_stream_bytes
                );
            }
        }
    }

    script.push('\n');
    if script.len() > limits.max_stream_bytes {
        anyhow::bail!(
            "encoded tmux create-session stream exceeds budget ({} bytes > {} bytes)",
            script.len(),
            limits.max_stream_bytes
        );
    }
    Ok(script)
}

/// Encode one `set-environment -t <exact-session> <key> <value>` command line.
pub fn encode_set_environment_script(
    session: &str,
    key: &str,
    value: &str,
    limits: &EnvTransportLimits,
) -> Result<String> {
    let target = crate::ops::exact_session_target(session)?;
    validate_env_entry(key, value, limits)?;
    let mut line = String::with_capacity(32 + target.len() + key.len() + value.len());
    line.push_str("set-environment -t ");
    line.push_str(&encode_tmux_arg(&target)?);
    line.push(' ');
    line.push_str(&encode_tmux_arg(key)?);
    line.push(' ');
    line.push_str(&encode_tmux_arg(value)?);
    line.push('\n');
    if line.len() > limits.max_stream_bytes {
        anyhow::bail!(
            "encoded tmux set-environment stream exceeds budget ({} bytes > {} bytes)",
            line.len(),
            limits.max_stream_bytes
        );
    }
    Ok(line)
}

/// Encode one `set-environment -r -t <exact-session> <key>` command line.
pub fn encode_remove_environment_line(session: &str, key: &str) -> Result<String> {
    let target = crate::ops::exact_session_target(session)?;
    validate_env_key(key)?;
    let mut line = String::with_capacity(32 + target.len() + key.len());
    line.push_str("set-environment -r -t ");
    line.push_str(&encode_tmux_arg(&target)?);
    line.push(' ');
    line.push_str(&encode_tmux_arg(key)?);
    line.push('\n');
    Ok(line)
}

/// Encode a bounded batch of `-r` masks and `set-environment` commands for one
/// session. Validates all keys, values, counts, and total byte budget first.
pub fn encode_env_contract_script(
    session: &str,
    env_remove: &[String],
    env: &[(String, String)],
    limits: &EnvTransportLimits,
) -> Result<String> {
    crate::ops::exact_session_target(session)?;
    if env_remove.len() > limits.max_env_remove_vars {
        anyhow::bail!(
            "environment removal mask count exceeds limit ({} > {})",
            env_remove.len(),
            limits.max_env_remove_vars
        );
    }
    if env.len() > limits.max_env_vars {
        anyhow::bail!(
            "session environment variable count exceeds limit ({} > {})",
            env.len(),
            limits.max_env_vars
        );
    }
    let total_commands = env_remove.len().saturating_add(env.len());
    if total_commands > limits.max_commands {
        anyhow::bail!(
            "tmux environment stream command count exceeds limit ({total_commands} > {})",
            limits.max_commands
        );
    }

    let mut script = String::with_capacity(total_commands * 40);
    for key in env_remove {
        script.push_str(&encode_remove_environment_line(session, key)?);
        if script.len() > limits.max_stream_bytes {
            anyhow::bail!(
                "encoded tmux environment stream exceeds budget ({} bytes > {} bytes)",
                script.len(),
                limits.max_stream_bytes
            );
        }
    }
    for (key, value) in env {
        let line = encode_set_environment_script(session, key, value, limits)?;
        script.push_str(&line);
        if script.len() > limits.max_stream_bytes {
            anyhow::bail!(
                "encoded tmux environment stream exceeds budget ({} bytes > {} bytes)",
                script.len(),
                limits.max_stream_bytes
            );
        }
    }
    Ok(script)
}

/// Redact tmux stderr/parse diagnostics so secret values or raw command stream
/// contents are never echoed into error messages or logs.
pub fn redact_tmux_stderr(stderr: &str) -> String {
    const MAX_DIAG_LEN: usize = 256;

    let mut cleaned = String::new();
    let mut chars = stderr.trim().chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\'' || ch == '"' {
            // Strip any quoted segment (which could carry an encoded value or
            // secret echoed by a parser diagnostic).
            let quote = ch;
            for inner in chars.by_ref() {
                if inner == quote {
                    break;
                }
            }
            cleaned.push_str("<redacted>");
        } else if ch == '\n' || ch == '\r' {
            cleaned.push(' ');
        } else if ch.is_control() {
            continue;
        } else {
            cleaned.push(ch);
        }
        if cleaned.len() >= MAX_DIAG_LEN {
            break;
        }
    }

    // Also redact any bare `KEY=VALUE` token in the remaining diagnostic text.
    let redacted_tokens: Vec<String> = cleaned
        .split_whitespace()
        .map(|tok| {
            if let Some((lhs, _)) = tok.split_once('=') {
                format!("{lhs}=<redacted>")
            } else {
                tok.to_string()
            }
        })
        .collect();
    let mut result = redacted_tokens.join(" ");
    if result.len() > MAX_DIAG_LEN {
        result.truncate(MAX_DIAG_LEN);
        result.push_str("...");
    }
    result
}

/// Whether a `tmux source-file -` stderr indicates that this tmux version or
/// platform does not support reading commands from stdin `-`.
///
/// Deliberately narrow: never matches operational errors such as
/// `duplicate session`, `unknown flag -e`, `no such session`, or parse errors,
/// so we never blindly retry a command that may have mutated server state.
pub fn is_stdin_source_file_unsupported(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    let mentions_dash_or_stdin = lower.contains(": -")
        || lower.contains("'-'")
        || lower.contains(" -:")
        || lower.ends_with(" -")
        || lower.contains("stdin");
    let is_open_failure = lower.contains("no such file or directory")
        || lower.contains("can't open")
        || lower.contains("failed to open")
        || lower.contains("cannot open");
    mentions_dash_or_stdin && is_open_failure
}

/// RAII handle to a private `0600` `O_EXCL` temporary tmux script file.
///
/// Unlinks the file automatically on drop (success, error, timeout, panic, or
/// task cancellation) so no durable copy of environment values is left behind.
#[derive(Debug)]
pub struct PrivateTempScript {
    path: PathBuf,
}

impl PrivateTempScript {
    /// Create a private `0600` script file under a private `0700` runtime
    /// directory derived from `socket_path` (or the OS temp dir if the socket
    /// parent does not exist), refusing symlinks and existing names (`O_EXCL`).
    pub fn create(socket_path: &Path, content: &[u8]) -> Result<Self> {
        let dir = ensure_private_stream_dir(socket_path)?;
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let pid = std::process::id();

        for attempt in 0..16u32 {
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let filename = format!("tmux-stream-{pid}-{seq}-{nanos:x}-{attempt}.conf");
            let candidate = dir.join(filename);

            match create_private_file_excl(&candidate) {
                Ok(mut file) => {
                    let guard = Self { path: candidate };
                    file.write_all(content)
                        .context("write private tmux command stream file")?;
                    file.flush()
                        .context("flush private tmux command stream file")?;
                    drop(file);
                    return Ok(guard);
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => {
                    return Err(err).context("create private tmux command stream file");
                }
            }
        }
        anyhow::bail!("exhausted attempts creating a unique private tmux command stream file")
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for PrivateTempScript {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn ensure_private_stream_dir(socket_path: &Path) -> Result<PathBuf> {
    let base = socket_path
        .parent()
        .filter(|p| p.exists())
        .map(Path::to_path_buf)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join(format!(".nession-tmux-stream-{}", current_uid_tag()));

    if !dir.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = std::fs::DirBuilder::new();
            builder.mode(0o700);
            match builder.create(&dir) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => {
                    return Err(e).with_context(|| {
                        format!("create private tmux stream directory {}", dir.display())
                    });
                }
            }
        }
        #[cfg(not(unix))]
        {
            std::fs::create_dir_all(&dir).with_context(|| {
                format!("create private tmux stream directory {}", dir.display())
            })?;
        }
    }

    let meta = std::fs::symlink_metadata(&dir)
        .with_context(|| format!("stat private tmux stream directory {}", dir.display()))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        anyhow::bail!(
            "private tmux stream directory {} is not a real directory (refusing symlink/non-dir)",
            dir.display()
        );
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let euid = unsafe { libc::geteuid() };
        if meta.uid() != euid {
            anyhow::bail!(
                "private tmux stream directory {} is owned by uid {}, expected {euid}",
                dir.display(),
                meta.uid()
            );
        }
        if meta.permissions().mode() & 0o077 != 0 {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).with_context(
                || {
                    format!(
                        "tighten permissions on private tmux stream directory {}",
                        dir.display()
                    )
                },
            )?;
        }
    }

    Ok(dir)
}

#[cfg(unix)]
fn current_uid_tag() -> u32 {
    unsafe { libc::geteuid() }
}

#[cfg(not(unix))]
fn current_uid_tag() -> u32 {
    0
}

fn create_private_file_excl(path: &Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    opts.open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_tmux_arg_handles_empty_quotes_newlines_and_metacharacters() {
        assert_eq!(encode_tmux_arg("").unwrap(), "''");
        assert_eq!(encode_tmux_arg("plain").unwrap(), "'plain'");
        assert_eq!(encode_tmux_arg("a'b").unwrap(), "'a'\"'\"'b'");
        assert_eq!(encode_tmux_arg("'").unwrap(), "\"'\"");
        assert_eq!(
            encode_tmux_arg("line1\nline2\rline3").unwrap(),
            "'line1'\"\\n\"'line2'\"\\r\"'line3'"
        );
        assert_eq!(
            encode_tmux_arg("$HOME ${HOME} #{session_name} ~ ~/x ; # %if \\n").unwrap(),
            "'$HOME ${HOME} #{session_name} ~ ~/x ; # %if \\n'"
        );
        assert_eq!(encode_tmux_arg("你好🚀").unwrap(), "'你好🚀'");
        assert_eq!(encode_tmux_arg("-e --flag").unwrap(), "'-e --flag'");
    }

    #[test]
    fn encode_tmux_arg_rejects_nul_without_echoing_secret() {
        let err = encode_tmux_arg("TOP_SECRET\0VALUE").unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("NUL"));
        assert!(!msg.contains("TOP_SECRET"));
    }

    #[test]
    fn validate_env_key_rejects_invalid_keys() {
        assert!(validate_env_key("VALID_KEY_1").is_ok());
        assert!(validate_env_key("").is_err());
        assert!(validate_env_key("A=B").is_err());
        assert!(validate_env_key("-FLAG").is_err());
        assert!(validate_env_key("A\0B").is_err());
        assert!(validate_env_key("A\nB").is_err());
        assert!(validate_env_key("A B").is_err());
    }

    #[test]
    fn encode_new_session_rejects_over_budget_without_exposing_values() {
        let limits = EnvTransportLimits {
            max_value_bytes: 16,
            ..EnvTransportLimits::default()
        };
        let req = NewSession {
            name: "s".to_string(),
            working_dir: "/tmp".to_string(),
            width: 80,
            height: 24,
            env: vec![(
                "SECRET_KEY".to_string(),
                "SUPER_SECRET_VALUE_LONG".to_string(),
            )],
            command: Vec::new(),
        };
        let err = encode_new_session_script(&req, &[], &limits).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("SECRET_KEY"));
        assert!(msg.contains("exceeds per-value limit"));
        assert!(!msg.contains("SUPER_SECRET_VALUE_LONG"));
    }

    #[test]
    fn redact_tmux_stderr_strips_quoted_and_assignment_secrets() {
        let raw = "stdin:1: unknown command: 'SECRET_VAL_123' FOO=BAR_SECRET_456\n";
        let redacted = redact_tmux_stderr(raw);
        assert!(!redacted.contains("SECRET_VAL_123"));
        assert!(!redacted.contains("BAR_SECRET_456"));
        assert!(redacted.contains("<redacted>"));

        let safe = "duplicate session: work-1\n";
        assert_eq!(redact_tmux_stderr(safe), "duplicate session: work-1");
    }

    #[test]
    fn stdin_unsupported_detection_is_narrow() {
        assert!(is_stdin_source_file_unsupported(
            "can't open -: No such file or directory"
        ));
        assert!(is_stdin_source_file_unsupported(
            "failed to open: -: No such file or directory"
        ));
        assert!(!is_stdin_source_file_unsupported("duplicate session: work"));
        assert!(!is_stdin_source_file_unsupported("unknown flag -e"));
        assert!(!is_stdin_source_file_unsupported("no such session: work"));
    }

    #[cfg(unix)]
    #[test]
    fn private_temp_script_sets_0600_and_cleans_up_on_drop() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("t.sock");
        let path = {
            let guard = PrivateTempScript::create(&sock, b"new-session -d -s x\n").unwrap();
            let p = guard.path().to_path_buf();
            let meta = std::fs::symlink_metadata(&p).unwrap();
            assert_eq!(meta.permissions().mode() & 0o777, 0o600);
            assert!(p.exists());
            p
        };
        assert!(
            !path.exists(),
            "private temp script must be unlinked on drop"
        );
    }

    #[test]
    fn encode_set_and_remove_environment_scripts_use_exact_session_targets() {
        let limits = EnvTransportLimits::default();
        assert_eq!(
            encode_set_environment_script("agy", "KEY", "val", &limits).unwrap(),
            "set-environment -t '=agy' 'KEY' 'val'\n"
        );
        assert_eq!(
            encode_set_environment_script("$0", "KEY", "val", &limits).unwrap(),
            "set-environment -t '$0' 'KEY' 'val'\n"
        );
        assert_eq!(
            encode_remove_environment_line("agy", "KEY").unwrap(),
            "set-environment -r -t '=agy' 'KEY'\n"
        );
        let batch = encode_env_contract_script(
            "agy",
            &["MASKED".to_string()],
            &[("KEY".to_string(), "val".to_string())],
            &limits,
        )
        .unwrap();
        assert_eq!(
            batch,
            "set-environment -r -t '=agy' 'MASKED'\nset-environment -t '=agy' 'KEY' 'val'\n"
        );
        assert!(encode_set_environment_script("", "KEY", "val", &limits).is_err());
        assert!(encode_remove_environment_line("", "KEY").is_err());
        assert!(encode_env_contract_script("", &[], &[], &limits).is_err());
    }
}
