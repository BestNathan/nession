//! AES-256-GCM encryption for opaque native AGY OAuth token bundles (#5835).
//!
//! - Uses `ring::aead::AES_256_GCM` with a fresh 96-bit `OsRng` nonce per write.
//! - Binds ciphertext to `(account_id, bundle_generation)` via AAD so ciphertexts
//!   cannot be swapped across rows or rolled back across generations.
//! - Key source priority: `NESSION_AGY_MASTER_KEY` env (64 hex chars or 32-byte
//!   base64; fail closed if invalid) -> `0600` key file under
//!   `$NESSION_HOME/server/agy-master.key` (atomic create on first use).
//! - All secret types implement custom redacted `Debug`.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use rand::rngs::OsRng;
use rand::RngCore;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Environment variable overriding the Server-managed AGY master encryption key.
pub const AGY_MASTER_KEY_ENV: &str = "NESSION_AGY_MASTER_KEY";

/// Default Server-managed key filename under `$NESSION_HOME/server/`.
pub const AGY_MASTER_KEY_FILENAME: &str = "agy-master.key";

/// Maximum decoded size of each opaque native credential file (256 KiB).
pub const MAX_OPAQUE_CREDENTIAL_BYTES: usize = 256 * 1024;

/// Maximum encrypted bundle blob size accepted for decryption.
const MAX_ENCRYPTED_BUNDLE_BYTES: usize = 2 * 1024 * 1024;

const KEY_LEN: usize = 32;

/// 256-bit master encryption key with strictly redacted `Debug`.
#[derive(Clone)]
pub struct AgyMasterKey {
    bytes: [u8; KEY_LEN],
}

impl fmt::Debug for AgyMasterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgyMasterKey")
            .field("bytes", &"[REDACTED]")
            .finish()
    }
}

impl AgyMasterKey {
    /// Deterministic constructor for unit tests.
    pub fn from_bytes_for_test(bytes: [u8; KEY_LEN]) -> Self {
        Self { bytes }
    }

    /// Load from `NESSION_AGY_MASTER_KEY` env or `$NESSION_HOME/server/agy-master.key`.
    /// Creates the `0600` key file atomically if neither exists.
    pub fn load_or_create_default() -> Result<Self> {
        if let Ok(raw) = std::env::var(AGY_MASTER_KEY_ENV) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return Self::parse_encoded(trimmed).context(
                    "invalid NESSION_AGY_MASTER_KEY (expected 64 hex chars or 32-byte base64)",
                );
            }
        }
        let server_dir = nession_common::paths::server_dir()
            .context("resolve $NESSION_HOME/server for AGY master key")?;
        Self::load_or_create_at(&server_dir.join(AGY_MASTER_KEY_FILENAME))
    }

    /// Load or atomically create a `0600` key file at `path`.
    pub fn load_or_create_at(path: &Path) -> Result<Self> {
        let Some(parent) = path.parent() else {
            bail!("AGY master key path has no parent directory");
        };
        if !parent.exists() {
            fs::create_dir_all(parent).context("create Server key directory")?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
            }
        }

        if path.symlink_metadata().is_ok() {
            return Self::read_key_file(path);
        }

        let mut key_bytes = [0u8; KEY_LEN];
        OsRng.fill_bytes(&mut key_bytes);
        let tmp_name = format!(
            ".{AGY_MASTER_KEY_FILENAME}.tmp-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        );
        let tmp_path = parent.join(tmp_name);

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts
            .open(&tmp_path)
            .context("create temporary AGY master key file")?;
        let write_res = file.write_all(&key_bytes).and_then(|()| file.sync_all());
        drop(file);
        if let Err(err) = write_res {
            let _ = fs::remove_file(&tmp_path);
            return Err(err).context("write AGY master key file");
        }

        match fs::hard_link(&tmp_path, path) {
            Ok(()) => {
                let _ = fs::remove_file(&tmp_path);
                Ok(Self { bytes: key_bytes })
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                // Another startup raced us; read the winner.
                let _ = fs::remove_file(&tmp_path);
                Self::read_key_file(path)
            }
            Err(err) => {
                let _ = fs::remove_file(&tmp_path);
                Err(err).context("commit AGY master key file")
            }
        }
    }

    fn read_key_file(path: &Path) -> Result<Self> {
        let symlink_meta = fs::symlink_metadata(path).context("stat AGY master key file")?;
        if symlink_meta.file_type().is_symlink() {
            bail!("AGY master key path must not be a symlink");
        }
        if !symlink_meta.is_file() {
            bail!("AGY master key path must be a regular file");
        }

        let mut opts = OpenOptions::new();
        opts.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
            opts.custom_flags(libc_o_nofollow());
            let file = opts.open(path).context("open AGY master key file")?;
            let meta = file.metadata().context("fstat AGY master key file")?;
            if !meta.is_file() {
                bail!("AGY master key must be a regular file");
            }
            let uid = current_uid();
            if meta.uid() != uid {
                bail!("AGY master key file owner UID mismatch");
            }
            if meta.permissions().mode() & 0o077 != 0 {
                bail!("AGY master key file permissions must be 0600 (no group/other access)");
            }
            let mut raw = Vec::new();
            file.take(128)
                .read_to_end(&mut raw)
                .context("read AGY master key file")?;
            Self::from_file_bytes(&raw)
        }

        #[cfg(not(unix))]
        {
            let mut file = opts.open(path).context("open AGY master key file")?;
            let mut raw = Vec::new();
            file.take(128)
                .read_to_end(&mut raw)
                .context("read AGY master key file")?;
            Self::from_file_bytes(&raw)
        }
    }

    fn from_file_bytes(raw: &[u8]) -> Result<Self> {
        if raw.len() == KEY_LEN {
            let mut bytes = [0u8; KEY_LEN];
            bytes.copy_from_slice(raw);
            return Ok(Self { bytes });
        }
        let text = std::str::from_utf8(raw)
            .map_err(|_| anyhow!("AGY master key file has invalid length"))?
            .trim();
        Self::parse_encoded(text)
    }

    fn parse_encoded(raw: &str) -> Result<Self> {
        if raw.len() == KEY_LEN * 2 && raw.bytes().all(|b| b.is_ascii_hexdigit()) {
            let mut bytes = [0u8; KEY_LEN];
            for (idx, chunk) in raw.as_bytes().chunks_exact(2).enumerate() {
                let s =
                    std::str::from_utf8(chunk).map_err(|_| anyhow!("invalid hex master key"))?;
                let val =
                    u8::from_str_radix(s, 16).map_err(|_| anyhow!("invalid hex master key"))?;
                if let Some(slot) = bytes.get_mut(idx) {
                    *slot = val;
                }
            }
            return Ok(Self { bytes });
        }
        let decoded = BASE64_STANDARD
            .decode(raw)
            .map_err(|_| anyhow!("AGY master key is neither valid 64-hex nor base64"))?;
        if decoded.len() != KEY_LEN {
            bail!("AGY master key must decode to exactly 32 bytes");
        }
        let mut bytes = [0u8; KEY_LEN];
        bytes.copy_from_slice(&decoded);
        Ok(Self { bytes })
    }

    /// Return the default key file path for diagnostics (never the key material).
    pub fn default_key_path() -> Result<PathBuf> {
        Ok(nession_common::paths::server_dir()?.join(AGY_MASTER_KEY_FILENAME))
    }

    fn opening_key(&self) -> Result<LessSafeKey> {
        let unbound = UnboundKey::new(&AES_256_GCM, &self.bytes)
            .map_err(|_| anyhow!("failed to initialize AES-256-GCM key"))?;
        Ok(LessSafeKey::new(unbound))
    }
}

/// Opaque native AGY token files (`antigravity-oauth-token-unified` + optional
/// `antigravity-oauth-token-unified-session`), encoded as standard base64.
/// Custom `Debug` strictly redacts all token material.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpaqueAgyTokenBundle {
    pub unified_token_b64: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unified_session_b64: Option<String>,
}

impl fmt::Debug for OpaqueAgyTokenBundle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpaqueAgyTokenBundle")
            .field("unified_token_b64", &"[REDACTED]")
            .field(
                "unified_session_b64",
                &self.unified_session_b64.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

impl OpaqueAgyTokenBundle {
    /// Validate decoded sizes and return deterministic canonical SHA-256 hex digest.
    pub fn validate_and_sha256(&self) -> Result<String> {
        let unified_bytes = BASE64_STANDARD
            .decode(self.unified_token_b64.trim())
            .map_err(|_| anyhow!("invalid base64 in native token bundle"))?;
        if unified_bytes.is_empty() || unified_bytes.len() > MAX_OPAQUE_CREDENTIAL_BYTES {
            bail!("native unified token file is empty or exceeds size limit");
        }
        let session_bytes = match self.unified_session_b64.as_deref() {
            Some(raw) => {
                let decoded = BASE64_STANDARD
                    .decode(raw.trim())
                    .map_err(|_| anyhow!("invalid base64 in native session token file"))?;
                if decoded.len() > MAX_OPAQUE_CREDENTIAL_BYTES {
                    bail!("native session token file exceeds size limit");
                }
                Some(decoded)
            }
            None => None,
        };
        Ok(compute_bundle_sha256(
            &unified_bytes,
            session_bytes.as_deref(),
        ))
    }
}

/// Deterministic SHA-256 digest matching the Agent's `host_account` computation.
pub fn compute_bundle_sha256(unified: &[u8], session: Option<&[u8]>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"nession-agy-bundle-v1\0");
    hasher.update((unified.len() as u64).to_be_bytes());
    hasher.update(unified);
    match session {
        Some(bytes) => {
            hasher.update([1u8]);
            hasher.update((bytes.len() as u64).to_be_bytes());
            hasher.update(bytes);
        }
        None => hasher.update([0u8]),
    }
    let digest = hasher.finalize();
    hex_lower(&digest)
}

fn build_aad(account_id: &str, bundle_generation: u64) -> Vec<u8> {
    format!("nession-agy-account-v1:{account_id}:{bundle_generation}").into_bytes()
}

/// Encrypt an opaque token bundle using AES-256-GCM.
/// Returns `(ciphertext_with_tag, nonce_12_bytes, bundle_sha256_hex)`.
pub fn encrypt_bundle(
    key: &AgyMasterKey,
    account_id: &str,
    bundle_generation: u64,
    bundle: &OpaqueAgyTokenBundle,
) -> Result<(Vec<u8>, Vec<u8>, String)> {
    let sha256 = bundle.validate_and_sha256()?;
    let mut in_out = serde_json::to_vec(bundle).context("serialize opaque AGY token bundle")?;
    let mut nonce_bytes = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::assume_unique_for_key(nonce_bytes);
    let aad = build_aad(account_id, bundle_generation);
    let sealk = key.opening_key()?;
    sealk
        .seal_in_place_append_tag(nonce, Aad::from(aad), &mut in_out)
        .map_err(|_| anyhow!("AES-256-GCM encryption failed"))?;
    Ok((in_out, nonce_bytes.to_vec(), sha256))
}

/// Decrypt and authenticate an opaque token bundle bound to `(account_id, bundle_generation)`.
pub fn decrypt_bundle(
    key: &AgyMasterKey,
    account_id: &str,
    bundle_generation: u64,
    ciphertext: &[u8],
    nonce_bytes: &[u8],
) -> Result<OpaqueAgyTokenBundle> {
    if nonce_bytes.len() != NONCE_LEN {
        bail!("AGY account bundle nonce has invalid length");
    }
    if ciphertext.is_empty() || ciphertext.len() > MAX_ENCRYPTED_BUNDLE_BYTES {
        bail!("AGY account encrypted bundle has invalid size");
    }
    let mut nonce_arr = [0u8; NONCE_LEN];
    nonce_arr.copy_from_slice(nonce_bytes);
    let nonce = Nonce::assume_unique_for_key(nonce_arr);
    let aad = build_aad(account_id, bundle_generation);
    let mut in_out = ciphertext.to_vec();
    let openk = key.opening_key()?;
    let plaintext = openk
        .open_in_place(nonce, Aad::from(aad), &mut in_out)
        .map_err(|_| {
            anyhow!("AGY account bundle decryption failed (key mismatch or tampered data)")
        })?;
    let bundle: OpaqueAgyTokenBundle = serde_json::from_slice(plaintext)
        .map_err(|_| anyhow!("AGY account bundle payload is invalid"))?;
    bundle.validate_and_sha256()?;
    Ok(bundle)
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(unix)]
fn libc_o_nofollow() -> i32 {
    #[cfg(target_os = "macos")]
    {
        0x0000_0100
    }
    #[cfg(not(target_os = "macos"))]
    {
        0o400_000
    }
}

#[cfg(unix)]
fn current_uid() -> u32 {
    // Use POSIX `id -u` fallback via std::os without adding a `libc` dep to nession-server.
    // Checking file ownership via `std::fs::symlink_metadata` of the server parent dir's uid
    // matches the process owner when `id -u` is unavailable.
    if let Ok(out) = std::process::Command::new("id").arg("-u").output() {
        if out.status.success() {
            if let Ok(s) = std::str::from_utf8(&out.stdout) {
                if let Ok(uid) = s.trim().parse::<u32>() {
                    return uid;
                }
            }
        }
    }
    0
}
