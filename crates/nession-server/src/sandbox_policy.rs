//! Operator-owned Sandbox policy catalog for resolving Project defaults (#5559).
//!
//! `nession-server` is the single authority that maps a Project's persisted
//! `session_defaults.sandbox_policy_ref` to an executable [`SandboxPolicy`]
//! before attempt reservation or Agent dispatch. Policies come exclusively from
//! an operator-configured, read-only `.toml` or `.json` file — never from wire
//! callers, MCP tools, or mutable database rows.
//!
//! Every entry is validated and normalized once at startup via the pure
//! [`nession_sandbox::compile`] compiler (zero host side effects). There is no
//! second policy validator or digest computation in this crate.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{bail, Context};
use nession_common::config::ServerConfig;
use nession_protocol::contracts::project::v1::{
    is_valid_project_id, PROJECT_AGENT_ID_MAX_CHARS, PROJECT_DEFAULT_REF_MAX_CHARS,
};
use nession_protocol::contracts::sandbox::v1::{
    SandboxEnforcement, SandboxPolicy, SANDBOX_POLICY_VERSION,
};
use serde::Deserialize;

/// The only catalog schema version supported by this build.
pub const SANDBOX_POLICY_CATALOG_VERSION: u32 = 1;

/// Maximum catalog file size accepted at startup (1 MiB).
const MAX_CATALOG_BYTES: u64 = 1024 * 1024;

/// Maximum operator description length, in Unicode scalar values.
const MAX_DESCRIPTION_CHARS: usize = 512;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SandboxPolicyCatalogFile {
    version: u32,
    #[serde(default)]
    policies: BTreeMap<String, SandboxPolicyCatalogEntryInput>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SandboxPolicyCatalogEntryInput {
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    allowed_projects: Option<Vec<String>>,
    #[serde(default)]
    allowed_agents: Option<Vec<String>>,
    policy: SandboxPolicy,
}

#[derive(Debug, Clone)]
struct CompiledCatalogEntry {
    description: Option<String>,
    allowed_projects: Option<BTreeSet<String>>,
    allowed_agents: Option<BTreeSet<String>>,
    policy: SandboxPolicy,
    digest: String,
}

/// One resolved, authorized, normalized Sandbox policy from the operator catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSandboxPolicy {
    pub policy_ref: String,
    pub policy: SandboxPolicy,
    pub digest: String,
    pub description: Option<String>,
}

/// Typed fail-closed refusal returned by [`SandboxPolicyCatalog::resolve`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SandboxPolicyResolutionError {
    #[error("{reason}")]
    Unresolvable { policy_ref: String, reason: String },
    #[error("{reason}")]
    Unauthorized { policy_ref: String, reason: String },
}

/// Immutable, startup-validated operator Sandbox policy catalog.
#[derive(Debug, Clone, Default)]
pub struct SandboxPolicyCatalog {
    configured: bool,
    entries: BTreeMap<String, CompiledCatalogEntry>,
}

impl SandboxPolicyCatalog {
    /// An unconfigured, empty catalog. Preserves the #5546 fail-closed refusal
    /// for every Project declaring `session_defaults.sandbox_policy_ref`.
    pub fn empty() -> Self {
        Self {
            configured: false,
            entries: BTreeMap::new(),
        }
    }

    /// Whether an operator catalog file was configured and loaded.
    pub fn is_configured(&self) -> bool {
        self.configured
    }

    /// Number of validated policy entries in this catalog.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether this catalog holds zero policy entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Load and validate the catalog referenced by [`ServerConfig::sandbox_policies_path`].
    ///
    /// Returns [`Self::empty`] when the path is unset. Any configured path that
    /// is missing, unreadable, malformed, or contains an invalid policy entry
    /// fails startup immediately.
    pub fn load_from_config(config: &ServerConfig) -> anyhow::Result<Self> {
        let Some(raw_path) = config.sandbox_policies_path.as_deref() else {
            return Ok(Self::empty());
        };
        Self::load_from_path(Path::new(raw_path))
    }

    /// Load and validate a single `.toml` or `.json` catalog file.
    pub fn load_from_path(path: &Path) -> anyhow::Result<Self> {
        if !path.is_absolute() {
            bail!(
                "sandbox_policies_path must be an absolute path: '{}'",
                path.display()
            );
        }
        let ext = path
            .extension()
            .and_then(|value| value.to_str())
            .map(str::to_ascii_lowercase);
        let format = match ext.as_deref() {
            Some("toml") => CatalogFormat::Toml,
            Some("json") => CatalogFormat::Json,
            _ => bail!(
                "sandbox_policies_path must point to a .toml or .json file: '{}'",
                path.display()
            ),
        };
        let metadata = std::fs::metadata(path).with_context(|| {
            format!("failed to stat Sandbox policy catalog '{}'", path.display())
        })?;
        if !metadata.is_file() {
            bail!(
                "Sandbox policy catalog '{}' must be a regular file",
                path.display()
            );
        }
        if metadata.len() > MAX_CATALOG_BYTES {
            bail!(
                "Sandbox policy catalog '{}' exceeds the {} byte limit ({} bytes)",
                path.display(),
                MAX_CATALOG_BYTES,
                metadata.len()
            );
        }
        let raw = std::fs::read_to_string(path).with_context(|| {
            format!("failed to read Sandbox policy catalog '{}'", path.display())
        })?;
        let raw_len = u64::try_from(raw.len()).unwrap_or(u64::MAX);
        if raw_len > MAX_CATALOG_BYTES {
            bail!(
                "Sandbox policy catalog '{}' exceeds the {} byte limit ({} bytes)",
                path.display(),
                MAX_CATALOG_BYTES,
                raw_len
            );
        }
        match format {
            CatalogFormat::Toml => Self::from_toml_str(&raw).with_context(|| {
                format!(
                    "failed to parse Sandbox policy catalog '{}'",
                    path.display()
                )
            }),
            CatalogFormat::Json => Self::from_json_str(&raw).with_context(|| {
                format!(
                    "failed to parse Sandbox policy catalog '{}'",
                    path.display()
                )
            }),
        }
    }

    /// Parse and validate a TOML catalog document.
    pub fn from_toml_str(content: &str) -> anyhow::Result<Self> {
        let parsed: SandboxPolicyCatalogFile =
            toml::from_str(content).context("invalid TOML Sandbox policy catalog")?;
        Self::compile_file(parsed)
    }

    /// Parse and validate a JSON catalog document.
    pub fn from_json_str(content: &str) -> anyhow::Result<Self> {
        let parsed: SandboxPolicyCatalogFile =
            serde_json::from_str(content).context("invalid JSON Sandbox policy catalog")?;
        Self::compile_file(parsed)
    }

    fn compile_file(file: SandboxPolicyCatalogFile) -> anyhow::Result<Self> {
        if file.version != SANDBOX_POLICY_CATALOG_VERSION {
            bail!(
                "unsupported Sandbox policy catalog version {}; expected {}",
                file.version,
                SANDBOX_POLICY_CATALOG_VERSION
            );
        }

        let mut entries = BTreeMap::new();
        for (policy_ref, entry) in file.policies {
            validate_policy_ref(&policy_ref)?;
            let description = validate_description(entry.description, &policy_ref)?;
            let allowed_projects = validate_allowed_projects(entry.allowed_projects, &policy_ref)?;
            let allowed_agents = validate_allowed_agents(entry.allowed_agents, &policy_ref)?;

            if entry.policy.version != SANDBOX_POLICY_VERSION {
                bail!(
                    "Sandbox policy '{policy_ref}' uses unsupported version {}; expected {}",
                    entry.policy.version,
                    SANDBOX_POLICY_VERSION
                );
            }
            if !entry.policy.enabled {
                bail!("Sandbox policy '{policy_ref}' must set enabled = true");
            }
            if entry.policy.enforcement != SandboxEnforcement::Required {
                bail!("Sandbox policy '{policy_ref}' must set enforcement = \"required\"");
            }
            if entry
                .policy
                .filesystem
                .as_ref()
                .and_then(|fs| fs.composition.as_ref())
                .is_some()
            {
                bail!(
                    "Sandbox policy '{policy_ref}' must not specify filesystem.composition; \
                     prepared compositions are Agent-internal"
                );
            }

            let compiled = nession_sandbox::compile(&entry.policy)
                .with_context(|| format!("invalid Sandbox policy '{policy_ref}'"))?;

            entries.insert(
                policy_ref,
                CompiledCatalogEntry {
                    description,
                    allowed_projects,
                    allowed_agents,
                    policy: compiled.normalized,
                    digest: compiled.digest,
                },
            );
        }

        Ok(Self {
            configured: true,
            entries,
        })
    }

    /// Resolve a Worker's `sandbox_profile` (#5770).
    ///
    /// For Project-backed Workers this enforces both `allowed_projects` and
    /// `allowed_agents`. For Direct Workers (`project_id == None`), a policy
    /// with a non-empty `allowed_projects` restriction fails closed so a
    /// project-scoped policy can never be bypassed via Direct mode.
    pub fn resolve_for_worker(
        &self,
        policy_ref: &str,
        project_id: Option<&str>,
        agent_id: &str,
    ) -> Result<ResolvedSandboxPolicy, SandboxPolicyResolutionError> {
        let Some(entry) = self.entries.get(policy_ref) else {
            let reason = if !self.configured {
                format!(
                    "The Server cannot resolve sandbox_profile '{policy_ref}': \
                     no trusted Sandbox policy catalog is configured"
                )
            } else {
                format!(
                    "The Server cannot resolve sandbox_profile '{policy_ref}': \
                     policy reference not found in the configured Sandbox policy catalog"
                )
            };
            return Err(SandboxPolicyResolutionError::Unresolvable {
                policy_ref: policy_ref.to_string(),
                reason,
            });
        };

        if let Some(allowed) = &entry.allowed_projects {
            match project_id {
                Some(pid) if allowed.contains(pid) => {}
                Some(pid) => {
                    return Err(SandboxPolicyResolutionError::Unauthorized {
                        policy_ref: policy_ref.to_string(),
                        reason: format!(
                            "Project '{pid}' is not authorized to use sandbox_profile '{policy_ref}'"
                        ),
                    });
                }
                None => {
                    return Err(SandboxPolicyResolutionError::Unauthorized {
                        policy_ref: policy_ref.to_string(),
                        reason: format!(
                            "sandbox_profile '{policy_ref}' requires an allowed Project and cannot be used in Direct mode"
                        ),
                    });
                }
            }
        }

        if let Some(allowed) = &entry.allowed_agents {
            if !allowed.contains(agent_id) {
                return Err(SandboxPolicyResolutionError::Unauthorized {
                    policy_ref: policy_ref.to_string(),
                    reason: format!(
                        "Agent '{agent_id}' is not authorized to use sandbox_profile '{policy_ref}'"
                    ),
                });
            }
        }

        Ok(ResolvedSandboxPolicy {
            policy_ref: policy_ref.to_string(),
            policy: entry.policy.clone(),
            digest: entry.digest.clone(),
            description: entry.description.clone(),
        })
    }

    /// Resolve a Project's `sandbox_policy_ref` and enforce optional
    /// `allowed_projects` / `allowed_agents` allowlists.
    pub fn resolve(
        &self,
        policy_ref: &str,
        project_id: &str,
        agent_id: &str,
    ) -> Result<ResolvedSandboxPolicy, SandboxPolicyResolutionError> {
        let Some(entry) = self.entries.get(policy_ref) else {
            let reason = if !self.configured {
                format!(
                    "The Server cannot resolve this Project's sandbox_policy_ref '{policy_ref}': \
                     no trusted Sandbox policy catalog is configured"
                )
            } else {
                format!(
                    "The Server cannot resolve this Project's sandbox_policy_ref '{policy_ref}': \
                     policy reference not found in the configured Sandbox policy catalog"
                )
            };
            return Err(SandboxPolicyResolutionError::Unresolvable {
                policy_ref: policy_ref.to_string(),
                reason,
            });
        };

        if let Some(allowed) = &entry.allowed_projects {
            if !allowed.contains(project_id) {
                return Err(SandboxPolicyResolutionError::Unauthorized {
                    policy_ref: policy_ref.to_string(),
                    reason: format!(
                        "Project '{project_id}' is not authorized to use sandbox_policy_ref '{policy_ref}'"
                    ),
                });
            }
        }

        if let Some(allowed) = &entry.allowed_agents {
            if !allowed.contains(agent_id) {
                return Err(SandboxPolicyResolutionError::Unauthorized {
                    policy_ref: policy_ref.to_string(),
                    reason: format!(
                        "Agent '{agent_id}' is not authorized to use sandbox_policy_ref '{policy_ref}'"
                    ),
                });
            }
        }

        Ok(ResolvedSandboxPolicy {
            policy_ref: policy_ref.to_string(),
            policy: entry.policy.clone(),
            digest: entry.digest.clone(),
            description: entry.description.clone(),
        })
    }
}

#[derive(Debug, Clone, Copy)]
enum CatalogFormat {
    Toml,
    Json,
}

fn validate_policy_ref(policy_ref: &str) -> anyhow::Result<()> {
    if policy_ref.is_empty() {
        bail!("Sandbox policy reference key must not be empty");
    }
    if policy_ref != policy_ref.trim() {
        bail!(
            "Sandbox policy reference '{policy_ref}' must not have leading or trailing whitespace"
        );
    }
    if policy_ref.chars().any(char::is_control) {
        bail!("Sandbox policy reference '{policy_ref}' must not contain control characters");
    }
    if policy_ref.chars().count() > PROJECT_DEFAULT_REF_MAX_CHARS {
        bail!(
            "Sandbox policy reference '{policy_ref}' exceeds {PROJECT_DEFAULT_REF_MAX_CHARS} characters"
        );
    }
    if policy_ref.starts_with('/') || policy_ref.starts_with('\\') {
        bail!("Sandbox policy reference '{policy_ref}' must not start with a path separator");
    }
    if policy_ref.split(['/', '\\']).any(|segment| segment == "..") {
        bail!("Sandbox policy reference '{policy_ref}' must not contain '..' path segments");
    }
    Ok(())
}

fn validate_description(
    description: Option<String>,
    policy_ref: &str,
) -> anyhow::Result<Option<String>> {
    let Some(description) = description else {
        return Ok(None);
    };
    if description.chars().any(char::is_control) {
        bail!("Sandbox policy '{policy_ref}' description must not contain control characters");
    }
    if description.chars().count() > MAX_DESCRIPTION_CHARS {
        bail!(
            "Sandbox policy '{policy_ref}' description exceeds {MAX_DESCRIPTION_CHARS} characters"
        );
    }
    let trimmed = description.trim();
    Ok((!trimmed.is_empty()).then(|| trimmed.to_string()))
}

fn validate_allowed_projects(
    list: Option<Vec<String>>,
    policy_ref: &str,
) -> anyhow::Result<Option<BTreeSet<String>>> {
    let Some(list) = list else {
        return Ok(None);
    };
    let mut set = BTreeSet::new();
    for id in list {
        if !is_valid_project_id(&id) {
            bail!(
                "Sandbox policy '{policy_ref}' allowed_projects contains invalid project_id '{id}'"
            );
        }
        if !set.insert(id.clone()) {
            bail!(
                "Sandbox policy '{policy_ref}' allowed_projects contains duplicate project_id '{id}'"
            );
        }
    }
    Ok(Some(set))
}

fn validate_allowed_agents(
    list: Option<Vec<String>>,
    policy_ref: &str,
) -> anyhow::Result<Option<BTreeSet<String>>> {
    let Some(list) = list else {
        return Ok(None);
    };
    let mut set = BTreeSet::new();
    for id in list {
        let trimmed = id.trim();
        if trimmed.is_empty() || trimmed != id {
            bail!(
                "Sandbox policy '{policy_ref}' allowed_agents contains blank or untrimmed agent_id '{id}'"
            );
        }
        if id.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
            bail!("Sandbox policy '{policy_ref}' allowed_agents contains invalid agent_id '{id}'");
        }
        if id.chars().count() > PROJECT_AGENT_ID_MAX_CHARS {
            bail!(
                "Sandbox policy '{policy_ref}' allowed_agents agent_id '{id}' exceeds {PROJECT_AGENT_ID_MAX_CHARS} characters"
            );
        }
        if !set.insert(id.clone()) {
            bail!(
                "Sandbox policy '{policy_ref}' allowed_agents contains duplicate agent_id '{id}'"
            );
        }
    }
    Ok(Some(set))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROJECT_A: &str = "project-11111111-1111-4111-8111-111111111111";
    const PROJECT_B: &str = "project-22222222-2222-4222-8222-222222222222";

    #[test]
    fn toml_and_json_catalogs_compile_to_identical_canonical_digest() {
        let toml_doc = format!(
            r#"
version = 1

[policies."sandbox/default"]
description = "Default isolated policy"
allowed_projects = ["{PROJECT_A}"]
allowed_agents = ["agent-1"]

[policies."sandbox/default".policy]
version = 1
enabled = true
enforcement = "required"

[policies."sandbox/default".policy.network]
mode = "deny"

[policies."sandbox/default".policy.resource.cgroup_v2]
"memory.max" = "2147483648"
"cpu.max" = "200000 100000"
"#
        );

        let json_doc = serde_json::json!({
            "version": 1,
            "policies": {
                "sandbox/default": {
                    "description": "Default isolated policy",
                    "allowed_projects": [PROJECT_A],
                    "allowed_agents": ["agent-1"],
                    "policy": {
                        "version": 1,
                        "enabled": true,
                        "enforcement": "required",
                        "network": { "mode": "deny" },
                        "resource": {
                            "cgroup_v2": {
                                "cpu.max": "200000 100000",
                                "memory.max": "2147483648"
                            }
                        }
                    }
                }
            }
        })
        .to_string();

        let from_toml = SandboxPolicyCatalog::from_toml_str(&toml_doc).unwrap();
        let from_json = SandboxPolicyCatalog::from_json_str(&json_doc).unwrap();

        let toml_resolved = from_toml
            .resolve("sandbox/default", PROJECT_A, "agent-1")
            .unwrap();
        let json_resolved = from_json
            .resolve("sandbox/default", PROJECT_A, "agent-1")
            .unwrap();

        assert_eq!(toml_resolved.digest, json_resolved.digest);
        assert_eq!(toml_resolved.policy, json_resolved.policy);
        assert_eq!(
            toml_resolved.description.as_deref(),
            Some("Default isolated policy")
        );
    }

    #[test]
    fn resolve_distinguishes_unconfigured_unknown_and_unauthorized() {
        let empty = SandboxPolicyCatalog::empty();
        let err = empty
            .resolve("sandbox/default", PROJECT_A, "agent-1")
            .unwrap_err();
        assert!(matches!(
            err,
            SandboxPolicyResolutionError::Unresolvable { .. }
        ));
        assert!(err
            .to_string()
            .contains("no trusted Sandbox policy catalog"));

        let catalog = SandboxPolicyCatalog::from_toml_str(&format!(
            r#"
version = 1

[policies."sandbox/default"]
allowed_projects = ["{PROJECT_A}"]
allowed_agents = ["agent-1"]

[policies."sandbox/default".policy]
version = 1
enabled = true
[policies."sandbox/default".policy.network]
mode = "deny"

[policies."sandbox/none-projects"]
allowed_projects = []

[policies."sandbox/none-projects".policy]
version = 1
enabled = true
[policies."sandbox/none-projects".policy.network]
mode = "deny"

[policies."sandbox/none-agents"]
allowed_agents = []

[policies."sandbox/none-agents".policy]
version = 1
enabled = true
[policies."sandbox/none-agents".policy.network]
mode = "deny"
"#
        ))
        .unwrap();

        assert!(matches!(
            catalog.resolve("sandbox/missing", PROJECT_A, "agent-1"),
            Err(SandboxPolicyResolutionError::Unresolvable { .. })
        ));
        assert!(matches!(
            catalog.resolve("sandbox/default", PROJECT_B, "agent-1"),
            Err(SandboxPolicyResolutionError::Unauthorized { .. })
        ));
        assert!(matches!(
            catalog.resolve("sandbox/default", PROJECT_A, "agent-2"),
            Err(SandboxPolicyResolutionError::Unauthorized { .. })
        ));
        assert!(matches!(
            catalog.resolve("sandbox/none-projects", PROJECT_A, "agent-1"),
            Err(SandboxPolicyResolutionError::Unauthorized { .. })
        ));
        assert!(matches!(
            catalog.resolve("sandbox/none-agents", PROJECT_A, "agent-1"),
            Err(SandboxPolicyResolutionError::Unauthorized { .. })
        ));
        assert!(catalog
            .resolve("sandbox/default", PROJECT_A, "agent-1")
            .is_ok());
    }

    #[test]
    fn rejects_invalid_catalogs_at_startup() {
        let cases = [
            ("wrong version", r#"version = 2"#.to_string()),
            (
                "unknown top-level field",
                r#"
version = 1
unexpected = true
"#
                .to_string(),
            ),
            (
                "unknown entry field",
                r#"
version = 1
[policies.default]
extra = 1
[policies.default.policy]
version = 1
enabled = true
"#
                .to_string(),
            ),
            (
                "unknown policy field",
                r#"
version = 1
[policies.default.policy]
version = 1
enabled = true
bogus = true
"#
                .to_string(),
            ),
            (
                "disabled policy",
                r#"
version = 1
[policies.default.policy]
version = 1
enabled = false
"#
                .to_string(),
            ),
            (
                "wrong policy version",
                r#"
version = 1
[policies.default.policy]
version = 2
enabled = true
"#
                .to_string(),
            ),
            (
                "composition not allowed in catalog",
                r#"
version = 1
[policies.default.policy]
version = 1
enabled = true
[policies.default.policy.filesystem.access]
read = []
write = []
[policies.default.policy.filesystem.composition]
"#
                .to_string(),
            ),
            (
                "leading slash ref",
                r#"
version = 1
[policies."/default".policy]
version = 1
enabled = true
"#
                .to_string(),
            ),
            (
                "traversal ref",
                r#"
version = 1
[policies."a/../b".policy]
version = 1
enabled = true
"#
                .to_string(),
            ),
            (
                "blank ref",
                r#"
version = 1
[policies."".policy]
version = 1
enabled = true
"#
                .to_string(),
            ),
            (
                "invalid allowed_projects id",
                r#"
version = 1
[policies.default]
allowed_projects = ["not-a-project-id"]
[policies.default.policy]
version = 1
enabled = true
"#
                .to_string(),
            ),
            (
                "duplicate allowed_projects",
                format!(
                    r#"
version = 1
[policies.default]
allowed_projects = ["{PROJECT_A}", "{PROJECT_A}"]
[policies.default.policy]
version = 1
enabled = true
"#
                ),
            ),
            (
                "invalid allowed_agents",
                r#"
version = 1
[policies.default]
allowed_agents = ["bad agent"]
[policies.default.policy]
version = 1
enabled = true
"#
                .to_string(),
            ),
            (
                "duplicate allowed_agents",
                r#"
version = 1
[policies.default]
allowed_agents = ["a1", "a1"]
[policies.default.policy]
version = 1
enabled = true
"#
                .to_string(),
            ),
        ];

        for (name, doc) in cases {
            assert!(
                SandboxPolicyCatalog::from_toml_str(&doc).is_err(),
                "expected catalog case '{name}' to be rejected"
            );
        }
    }

    #[test]
    fn load_from_path_validates_file_type_and_size() {
        let dir = tempfile::tempdir().unwrap();

        let missing = dir.path().join("missing.toml");
        assert!(SandboxPolicyCatalog::load_from_path(&missing).is_err());

        let subdir = dir.path().join("dir.toml");
        std::fs::create_dir(&subdir).unwrap();
        assert!(SandboxPolicyCatalog::load_from_path(&subdir).is_err());

        let bad_ext = dir.path().join("policies.yaml");
        std::fs::write(&bad_ext, "version: 1\n").unwrap();
        assert!(SandboxPolicyCatalog::load_from_path(&bad_ext).is_err());

        let relative = Path::new("sandbox_policies.toml");
        assert!(SandboxPolicyCatalog::load_from_path(relative).is_err());

        let oversized = dir.path().join("huge.json");
        let file = std::fs::File::create(&oversized).unwrap();
        file.set_len(MAX_CATALOG_BYTES + 1).unwrap();
        assert!(SandboxPolicyCatalog::load_from_path(&oversized).is_err());

        let valid = dir.path().join("policies.toml");
        std::fs::write(
            &valid,
            r#"
version = 1
[policies."sandbox/default".policy]
version = 1
enabled = true
[policies."sandbox/default".policy.network]
mode = "deny"
"#,
        )
        .unwrap();
        let catalog = SandboxPolicyCatalog::load_from_path(&valid).unwrap();
        assert!(catalog.is_configured());
        assert_eq!(catalog.len(), 1);
    }
}
