//! Host EROFS FUSE readiness and read-only cache/host diagnostics (#5789).
//!
//! Single ownership:
//! - On Linux, helper and `/dev/fuse` probing delegates exclusively to
//!   [`nession_erofs::mount::probe_detailed`]. This module never duplicates
//!   executable or device checks.
//! - EROFS cache inspection is strictly read-only: it never creates directories,
//!   writes probe files, or modifies permissions/mtimes.
//! - Host tmux discovery scans `PATH` metadata only and never spawns `tmux`.

use crate::config::{AgentConfig, ResolvedErofsStorage};
use nession_erofs::cache::{ProcMountsProbe, StorageProbe};
use serde::Serialize;
use std::path::{Path, PathBuf};

/// Official repository script that builds pinned `erofs-utils` (including `erofsfuse`).
pub const EROFS_UTILS_BUILD_SCRIPT: &str = "deploy/build-erofs-utils.sh";

/// Canonical documentation covering native host `erofsfuse` prerequisites.
pub const EROFS_HOST_DOC_PATH: &str = "docs/architecture/agent-erofs-cache.md";

/// Structured host EROFS FUSE readiness diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ErofsFuseDiagnostics {
    pub platform_supported: bool,
    pub mount_runtime_ready: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount_runtime_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_prerequisites: Vec<String>,
    pub erofsfuse_path: String,
    pub erofsfuse_available: bool,
    pub fusermount_path: String,
    pub fusermount_available: bool,
    pub dev_fuse_path: String,
    pub dev_fuse_accessible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dev_fuse_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
}

impl ErofsFuseDiagnostics {
    /// Classify a Linux probe result into structured diagnostics with
    /// actionable remediation when any prerequisite is missing.
    #[allow(clippy::too_many_arguments)]
    pub fn from_linux_probe(
        ready: bool,
        reason: Option<String>,
        missing_prerequisites: Vec<String>,
        erofsfuse_path: String,
        erofsfuse_available: bool,
        fusermount_path: String,
        fusermount_available: bool,
        dev_fuse_path: String,
        dev_fuse_accessible: bool,
        dev_fuse_error: Option<String>,
    ) -> Self {
        let mut steps = Vec::new();
        if !erofsfuse_available {
            steps.push(format!(
                "Ubuntu 22.04 / Debian 12 distro erofs-utils packages omit erofsfuse, and \
                 native Nession releases do not bundle third-party erofsfuse; build and install \
                 the pinned binary with {EROFS_UTILS_BUILD_SCRIPT} (see {EROFS_HOST_DOC_PATH})"
            ));
        }
        if !fusermount_available {
            steps.push(
                "install fuse3 (fusermount3) or fuse (fusermount) so unprivileged FUSE \
                 unmounts can run"
                    .to_string(),
            );
        }
        if !dev_fuse_accessible {
            steps.push(format!(
                "ensure {dev_fuse_path} exists and is readable/writable by this user \
                 (kernel FUSE module, device permissions/group, or container device mapping)"
            ));
        }
        let remediation = (!ready && !steps.is_empty()).then(|| steps.join("; "));
        Self {
            platform_supported: true,
            mount_runtime_ready: ready,
            mount_runtime_reason: if ready { None } else { reason },
            missing_prerequisites: if ready {
                Vec::new()
            } else {
                missing_prerequisites
            },
            erofsfuse_path,
            erofsfuse_available,
            fusermount_path,
            fusermount_available,
            dev_fuse_path,
            dev_fuse_accessible,
            dev_fuse_error,
            remediation,
        }
    }

    /// Honest non-Linux status: physical EROFS FUSE mounts require Linux.
    pub fn unsupported_platform(os: &str) -> Self {
        Self {
            platform_supported: false,
            mount_runtime_ready: false,
            mount_runtime_reason: Some(format!(
                "EROFS FUSE mounts require Linux (current OS: {os})"
            )),
            missing_prerequisites: Vec::new(),
            erofsfuse_path: "erofsfuse".to_string(),
            erofsfuse_available: false,
            fusermount_path: "fusermount3".to_string(),
            fusermount_available: false,
            dev_fuse_path: "/dev/fuse".to_string(),
            dev_fuse_accessible: false,
            dev_fuse_error: None,
            remediation: None,
        }
    }
}

#[cfg(target_os = "linux")]
impl From<nession_erofs::mount::MountProbeReport> for ErofsFuseDiagnostics {
    fn from(report: nession_erofs::mount::MountProbeReport) -> Self {
        Self::from_linux_probe(
            report.ready,
            report.reason,
            report.missing_prerequisites,
            report.erofsfuse_path.display().to_string(),
            report.erofsfuse_available,
            report.fusermount_path.display().to_string(),
            report.fusermount_available,
            report.dev_fuse_path.display().to_string(),
            report.dev_fuse_accessible,
            report.dev_fuse_error,
        )
    }
}

/// Probe Linux EROFS FUSE readiness using the single `nession_erofs::mount` owner.
#[cfg(target_os = "linux")]
pub fn probe_erofs_fuse(settings: &nession_erofs::mount::MountSettings) -> ErofsFuseDiagnostics {
    ErofsFuseDiagnostics::from(nession_erofs::mount::probe_detailed(settings))
}

/// Testable Linux EROFS FUSE probe with an explicit `/dev/fuse` path.
#[cfg(target_os = "linux")]
pub fn probe_erofs_fuse_with_dev_fuse(
    settings: &nession_erofs::mount::MountSettings,
    dev_fuse: &Path,
) -> ErofsFuseDiagnostics {
    ErofsFuseDiagnostics::from(nession_erofs::mount::probe_detailed_with_dev_fuse(
        settings, dev_fuse,
    ))
}

/// Probe default Linux EROFS FUSE readiness via the single `nession_erofs::mount` owner.
#[cfg(target_os = "linux")]
pub fn probe_default_erofs_fuse() -> ErofsFuseDiagnostics {
    probe_erofs_fuse(&nession_erofs::mount::default_settings())
}

/// Report unsupported platform honestly on non-Linux hosts.
#[cfg(not(target_os = "linux"))]
pub fn probe_default_erofs_fuse() -> ErofsFuseDiagnostics {
    ErofsFuseDiagnostics::unsupported_platform(std::env::consts::OS)
}

/// Format the single Agent startup log line for EROFS FUSE readiness.
pub fn format_startup_message(diag: &ErofsFuseDiagnostics) -> String {
    if !diag.platform_supported {
        return format!(
            "EROFS FUSE mount runtime unavailable on this platform ({}); normal non-mount tmux Sessions continue unaffected",
            diag.mount_runtime_reason
                .as_deref()
                .unwrap_or("non-Linux host")
        );
    }
    if diag.mount_runtime_ready {
        return format!(
            "EROFS FUSE mount runtime ready (erofsfuse={}, fusermount={}, dev_fuse={})",
            diag.erofsfuse_path, diag.fusermount_path, diag.dev_fuse_path
        );
    }
    let reason = diag
        .mount_runtime_reason
        .as_deref()
        .unwrap_or("missing prerequisite");
    match diag.remediation.as_deref() {
        Some(remediation) => format!(
            "EROFS FUSE mount runtime unavailable: {reason}; remediation: {remediation}; normal non-mount tmux Sessions continue unaffected"
        ),
        None => format!(
            "EROFS FUSE mount runtime unavailable: {reason}; normal non-mount tmux Sessions continue unaffected"
        ),
    }
}

/// Emit one startup log line describing Linux EROFS FUSE readiness.
/// Never fails or blocks Agent startup or non-mount tmux Sessions.
#[cfg(target_os = "linux")]
pub fn log_startup_readiness(settings: &nession_erofs::mount::MountSettings) {
    let diag = probe_erofs_fuse(settings);
    let message = format_startup_message(&diag);
    if diag.mount_runtime_ready {
        tracing::info!("{message}");
    } else {
        tracing::warn!("{message}");
    }
}

/// Emit one startup log line noting EROFS FUSE mounts require Linux.
#[cfg(not(target_os = "linux"))]
pub fn log_startup_readiness() {
    let diag = probe_default_erofs_fuse();
    tracing::info!("{}", format_startup_message(&diag));
}

/// Read-only classification of the resolved EROFS cache directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErofsCacheStatus {
    Ready,
    NotCreatedCreatable,
    NotCreatedUnwritable,
    NotWritable,
    WrongOwner,
    EphemeralFilesystem,
    InvalidPath,
    Unresolved,
}

/// Read-only diagnostics for the Agent's resolved EROFS cache directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ErofsCacheDiagnostics {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub explicit: bool,
    pub exists: bool,
    pub writable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creatable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filesystem_type: Option<String>,
    pub status: ErofsCacheStatus,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
}

/// Inspect the Agent's resolved EROFS cache directory without creating or
/// mutating any filesystem entry.
pub fn inspect_erofs_cache_readonly(config: &AgentConfig) -> ErofsCacheDiagnostics {
    match config.effective_erofs_storage_dir() {
        Ok(resolved) => inspect_erofs_cache_storage_readonly(&resolved, &ProcMountsProbe),
        Err(error) => ErofsCacheDiagnostics {
            path: None,
            explicit: config.erofs.storage_dir.is_some(),
            exists: false,
            writable: false,
            creatable: None,
            filesystem_type: None,
            status: ErofsCacheStatus::Unresolved,
            detail: format!("could not resolve EROFS cache path: {error:#}"),
            remediation: Some(
                "set an absolute [erofs] storage_dir without '..' or fix NESSION_HOME".to_string(),
            ),
        },
    }
}

/// Testable read-only inspection for an already resolved EROFS storage root.
pub fn inspect_erofs_cache_storage_readonly(
    resolved: &ResolvedErofsStorage,
    probe: &dyn StorageProbe,
) -> ErofsCacheDiagnostics {
    let path = &resolved.path;
    let path_str = path.display().to_string();

    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return ErofsCacheDiagnostics {
                    path: Some(path_str.clone()),
                    explicit: resolved.explicit,
                    exists: true,
                    writable: false,
                    creatable: None,
                    filesystem_type: None,
                    status: ErofsCacheStatus::InvalidPath,
                    detail: format!("EROFS cache path must not be a symlink: {path_str}"),
                    remediation: Some(
                        "replace the symlink with a real directory or point [erofs] storage_dir at a durable directory"
                            .to_string(),
                    ),
                };
            }
            if !metadata.is_dir() {
                return ErofsCacheDiagnostics {
                    path: Some(path_str.clone()),
                    explicit: resolved.explicit,
                    exists: true,
                    writable: false,
                    creatable: None,
                    filesystem_type: None,
                    status: ErofsCacheStatus::InvalidPath,
                    detail: format!("EROFS cache path is not a directory: {path_str}"),
                    remediation: Some(
                        "point [erofs] storage_dir or NESSION_HOME at a directory path".to_string(),
                    ),
                };
            }

            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let euid = unsafe { libc::geteuid() };
                if euid != 0 && metadata.uid() != euid {
                    return ErofsCacheDiagnostics {
                        path: Some(path_str.clone()),
                        explicit: resolved.explicit,
                        exists: true,
                        writable: false,
                        creatable: None,
                        filesystem_type: None,
                        status: ErofsCacheStatus::WrongOwner,
                        detail: format!(
                            "EROFS cache {path_str} is owned by uid {}, expected {euid}",
                            metadata.uid()
                        ),
                        remediation: Some(format!(
                            "chown {path_str} to uid {euid} or configure a writable [erofs] storage_dir"
                        )),
                    };
                }
            }

            let writable = has_effective_access(path, true, true);
            if !writable {
                return ErofsCacheDiagnostics {
                    path: Some(path_str.clone()),
                    explicit: resolved.explicit,
                    exists: true,
                    writable: false,
                    creatable: None,
                    filesystem_type: None,
                    status: ErofsCacheStatus::NotWritable,
                    detail: format!(
                        "EROFS cache directory is not readable/writable/searchable by current user: {path_str}"
                    ),
                    remediation: Some(format!(
                        "grant rwx permission on {path_str} or configure a writable [erofs] storage_dir"
                    )),
                };
            }

            let filesystem_type = probe.mount_type(path).ok();
            if resolved.explicit {
                if let Some(ref fs_type) = filesystem_type {
                    if nession_erofs::cache::is_ephemeral_mount(fs_type) {
                        return ErofsCacheDiagnostics {
                            path: Some(path_str.clone()),
                            explicit: true,
                            exists: true,
                            writable: true,
                            creatable: None,
                            filesystem_type: Some(fs_type.clone()),
                            status: ErofsCacheStatus::EphemeralFilesystem,
                            detail: format!(
                                "explicit erofs.storage_dir {path_str} is on ephemeral filesystem `{fs_type}`"
                            ),
                            remediation: Some(
                                "mount a durable filesystem at erofs.storage_dir or choose a persistent directory"
                                    .to_string(),
                            ),
                        };
                    }
                }
            }

            ErofsCacheDiagnostics {
                path: Some(path_str.clone()),
                explicit: resolved.explicit,
                exists: true,
                writable: true,
                creatable: None,
                filesystem_type,
                status: ErofsCacheStatus::Ready,
                detail: format!("EROFS cache directory exists and is writable: {path_str}"),
                remediation: None,
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let ancestor = nearest_existing_ancestor(path);
            let (creatable, detail, status, remediation) = match ancestor {
                Some(parent) => {
                    let can_create = has_effective_access(parent, true, true);
                    if can_create {
                        (
                            Some(true),
                            format!(
                                "EROFS cache directory does not exist yet, but ancestor {} is writable (can be created on Agent start)",
                                parent.display()
                            ),
                            ErofsCacheStatus::NotCreatedCreatable,
                            None,
                        )
                    } else {
                        (
                            Some(false),
                            format!(
                                "EROFS cache directory does not exist and ancestor {} is not writable by current user",
                                parent.display()
                            ),
                            ErofsCacheStatus::NotCreatedUnwritable,
                            Some(format!(
                                "create and chown {path_str} for this user, or set a writable [erofs] storage_dir / NESSION_HOME"
                            )),
                        )
                    }
                }
                None => (
                    Some(false),
                    format!(
                        "EROFS cache directory does not exist and no existing ancestor was found for {path_str}"
                    ),
                    ErofsCacheStatus::NotCreatedUnwritable,
                    Some(
                        "create the directory or configure a writable [erofs] storage_dir / NESSION_HOME"
                            .to_string(),
                    ),
                ),
            };
            ErofsCacheDiagnostics {
                path: Some(path_str),
                explicit: resolved.explicit,
                exists: false,
                writable: false,
                creatable,
                filesystem_type: None,
                status,
                detail,
                remediation,
            }
        }
        Err(error) => ErofsCacheDiagnostics {
            path: Some(path_str.clone()),
            explicit: resolved.explicit,
            exists: false,
            writable: false,
            creatable: None,
            filesystem_type: None,
            status: ErofsCacheStatus::InvalidPath,
            detail: format!("could not inspect EROFS cache path {path_str}: {error}"),
            remediation: Some(
                "check directory permissions or configure a valid [erofs] storage_dir".to_string(),
            ),
        },
    }
}

fn nearest_existing_ancestor(path: &Path) -> Option<&Path> {
    let mut current = path.parent();
    while let Some(dir) = current {
        if dir.exists() {
            return Some(dir);
        }
        current = dir.parent();
    }
    None
}

fn has_effective_access(path: &Path, require_write: bool, require_exec: bool) -> bool {
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        let mut mode = libc::R_OK;
        if require_write {
            mode |= libc::W_OK;
        }
        if require_exec {
            mode |= libc::X_OK;
        }
        // Read-only effective permission check: creates or touches nothing.
        unsafe { libc::faccessat(libc::AT_FDCWD, c_path.as_ptr(), mode, libc::AT_EACCESS) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = (path, require_write, require_exec);
        std::fs::metadata(path).is_ok_and(|meta| meta.is_dir() && !meta.permissions().readonly())
    }
}

/// Basic read-only host environment facts (zero subprocess spawns).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HostDiagnostics {
    pub os: String,
    pub arch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nession_home: Option<String>,
    pub tmux_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmux_path: Option<String>,
}

/// Collect basic read-only host diagnostics without spawning any subprocess.
pub fn inspect_host_readonly() -> HostDiagnostics {
    let nession_home = std::env::var(nession_common::paths::NESSION_HOME_ENV)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let tmux_path = find_executable_on_path("tmux").map(|p| p.display().to_string());
    HostDiagnostics {
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        nession_home,
        tmux_available: tmux_path.is_some(),
        tmux_path,
    }
}

fn find_executable_on_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    std::env::split_paths(&path_var)
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable_file(candidate))
}

fn is_executable_file(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FixedProbe(&'static str);
    impl StorageProbe for FixedProbe {
        fn mount_type(&self, _path: &Path) -> anyhow::Result<String> {
            Ok(self.0.to_string())
        }
    }

    #[test]
    fn linux_missing_erofsfuse_reports_build_script_remediation() {
        let diag = ErofsFuseDiagnostics::from_linux_probe(
            false,
            Some("erofsfuse is not executable".to_string()),
            vec!["erofsfuse".to_string()],
            "erofsfuse".to_string(),
            false,
            "fusermount3".to_string(),
            true,
            "/dev/fuse".to_string(),
            true,
            None,
        );
        assert!(diag.platform_supported);
        assert!(!diag.mount_runtime_ready);
        assert_eq!(diag.missing_prerequisites, vec!["erofsfuse"]);
        let rem = diag.remediation.as_deref().unwrap();
        assert!(rem.contains(EROFS_UTILS_BUILD_SCRIPT), "{rem}");
        assert!(rem.contains(EROFS_HOST_DOC_PATH), "{rem}");
        let msg = format_startup_message(&diag);
        assert!(msg.contains("erofsfuse is not executable"), "{msg}");
        assert!(msg.contains(EROFS_UTILS_BUILD_SCRIPT), "{msg}");
        assert!(msg.contains("unaffected"), "{msg}");
    }

    #[test]
    fn linux_ready_probe_clears_reason_and_remediation() {
        let diag = ErofsFuseDiagnostics::from_linux_probe(
            true,
            None,
            Vec::new(),
            "/usr/local/bin/erofsfuse".to_string(),
            true,
            "fusermount3".to_string(),
            true,
            "/dev/fuse".to_string(),
            true,
            None,
        );
        assert!(diag.mount_runtime_ready);
        assert_eq!(diag.mount_runtime_reason, None);
        assert!(diag.missing_prerequisites.is_empty());
        assert_eq!(diag.remediation, None);
        let msg = format_startup_message(&diag);
        assert!(msg.contains("ready"), "{msg}");
    }

    #[test]
    fn linux_missing_fusermount_and_dev_fuse_name_both_remediations() {
        let diag = ErofsFuseDiagnostics::from_linux_probe(
            false,
            Some(
                "fusermount3 is not executable; /dev/fuse is not readable and writable: denied"
                    .to_string(),
            ),
            vec!["fusermount3".to_string(), "/dev/fuse".to_string()],
            "erofsfuse".to_string(),
            true,
            "fusermount3".to_string(),
            false,
            "/dev/fuse".to_string(),
            false,
            Some("denied".to_string()),
        );
        let rem = diag.remediation.unwrap();
        assert!(rem.contains("fuse3"), "{rem}");
        assert!(rem.contains("/dev/fuse"), "{rem}");
        assert!(!rem.contains(EROFS_UTILS_BUILD_SCRIPT), "{rem}");
    }

    #[test]
    fn non_linux_platform_is_reported_honestly() {
        let diag = ErofsFuseDiagnostics::unsupported_platform("macos");
        assert!(!diag.platform_supported);
        assert!(!diag.mount_runtime_ready);
        assert!(diag.missing_prerequisites.is_empty());
        assert!(diag
            .mount_runtime_reason
            .as_deref()
            .unwrap()
            .contains("macos"));
        assert_eq!(diag.remediation, None);
        let msg = format_startup_message(&diag);
        assert!(msg.contains("unaffected"), "{msg}");
    }

    #[test]
    fn readonly_cache_inspection_creates_no_directories_or_files() {
        let temp = tempfile::tempdir().unwrap();
        let missing = temp.path().join("does/not/exist/erofs");
        let resolved = ResolvedErofsStorage {
            path: missing.clone(),
            explicit: false,
        };
        let diag = inspect_erofs_cache_storage_readonly(&resolved, &FixedProbe("ext4"));
        assert!(
            !missing.exists(),
            "doctor must never create cache directories"
        );
        assert!(!temp.path().join("does").exists());
        assert!(!diag.exists);
        assert!(!diag.writable);
        assert_eq!(diag.creatable, Some(true));
        assert_eq!(diag.status, ErofsCacheStatus::NotCreatedCreatable);

        let existing = temp.path().join("existing");
        std::fs::create_dir_all(&existing).unwrap();
        let resolved_existing = ResolvedErofsStorage {
            path: existing.clone(),
            explicit: false,
        };
        let diag_existing =
            inspect_erofs_cache_storage_readonly(&resolved_existing, &FixedProbe("ext4"));
        assert_eq!(diag_existing.status, ErofsCacheStatus::Ready);
        assert!(diag_existing.exists);
        assert!(diag_existing.writable);
        assert_eq!(
            std::fs::read_dir(&existing).unwrap().count(),
            0,
            "doctor must never create probe files"
        );
    }

    #[test]
    fn readonly_cache_inspection_detects_ephemeral_file_and_symlink() {
        let temp = tempfile::tempdir().unwrap();
        let cache_dir = temp.path().join("cache");
        std::fs::create_dir_all(&cache_dir).unwrap();
        let explicit_tmpfs = ResolvedErofsStorage {
            path: cache_dir.clone(),
            explicit: true,
        };
        let diag = inspect_erofs_cache_storage_readonly(&explicit_tmpfs, &FixedProbe("tmpfs"));
        assert_eq!(diag.status, ErofsCacheStatus::EphemeralFilesystem);
        assert_eq!(diag.filesystem_type.as_deref(), Some("tmpfs"));

        let file_path = temp.path().join("not-a-dir");
        std::fs::write(&file_path, b"x").unwrap();
        let diag_file = inspect_erofs_cache_storage_readonly(
            &ResolvedErofsStorage {
                path: file_path,
                explicit: false,
            },
            &FixedProbe("ext4"),
        );
        assert_eq!(diag_file.status, ErofsCacheStatus::InvalidPath);

        #[cfg(unix)]
        {
            let link_path = temp.path().join("symlink-cache");
            std::os::unix::fs::symlink(&cache_dir, &link_path).unwrap();
            let diag_link = inspect_erofs_cache_storage_readonly(
                &ResolvedErofsStorage {
                    path: link_path,
                    explicit: false,
                },
                &FixedProbe("ext4"),
            );
            assert_eq!(diag_link.status, ErofsCacheStatus::InvalidPath);
        }
    }

    #[test]
    fn host_diagnostics_report_os_and_arch() {
        let host = inspect_host_readonly();
        assert_eq!(host.os, std::env::consts::OS);
        assert_eq!(host.arch, std::env::consts::ARCH);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_probe_reuses_canonical_mount_probe() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let erofsfuse = temp.path().join("erofsfuse");
        let fusermount = temp.path().join("fusermount3");
        let dev_fuse = temp.path().join("fuse");
        std::fs::write(&fusermount, b"#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&fusermount, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(&dev_fuse, b"").unwrap();
        let settings = nession_erofs::mount::MountSettings::new(&erofsfuse, &fusermount);

        let diag = probe_erofs_fuse_with_dev_fuse(&settings, &dev_fuse);
        assert!(!diag.mount_runtime_ready);
        assert!(!diag.erofsfuse_available);
        assert!(diag.fusermount_available);
        assert!(diag.dev_fuse_accessible);
        assert!(diag
            .remediation
            .as_deref()
            .unwrap()
            .contains(EROFS_UTILS_BUILD_SCRIPT));
    }
}
