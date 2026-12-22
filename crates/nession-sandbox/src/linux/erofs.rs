//! Prepared EROFS composition execution (#3024, #3695).
//!
//! Sandbox policy compiles a [`MountPlan`] from the Agent-prepared composition.
//! Each planned view is acquired through its typed backend: read-only EROFS
//! through the reusable `nession_erofs::mount_manager`, the writable
//! `/workspace` view through the Sandbox-owned shared Overlay manager, and a
//! Project Location through an Agent-validated Bind. A missing helper,
//! `/dev/fuse`, kernel FUSE support or a digest mismatch fails closed; there is
//! no extraction fallback, kernel-loop mount or Native degradation.

use std::path::Path;

use nession_erofs::mount::{self, MountSettings};

use crate::error::{Result, SandboxError};
use crate::mount::{MountConsumer, MountPlan};
use crate::policy::CompiledComposition;
use crate::settings::SandboxSettings;

pub use crate::mount::{MountedComposition, ResolvedComposition, WorkspaceMount};

/// The composed mount view uses the same mountpoint oracle as the reusable
/// primitive; re-exported for the Linux runtime proof.
pub use nession_erofs::mount::is_mounted;

/// Probe whether this host can mount prepared EROFS images without privileges.
pub fn probe(settings: &SandboxSettings) -> (bool, Option<String>) {
    let Some(root) = &settings.erofs_image_root else {
        return (
            false,
            Some("no Agent-authorized EROFS image root is configured".to_string()),
        );
    };
    if !root.is_absolute() || !root.is_dir() {
        return (
            false,
            Some(format!(
                "EROFS image root {} is not an absolute directory",
                root.display()
            )),
        );
    }
    mount::probe(&mount_settings(settings))
}

fn mount_settings(settings: &SandboxSettings) -> MountSettings {
    MountSettings::new(
        settings.erofsfuse_path.clone(),
        settings.fusermount_path.clone(),
    )
}

/// Whether the unprivileged OverlayFS helper and a local writable backing
/// filesystem on `settings.state_dir` are available (#4247).
pub fn overlay_available(settings: &SandboxSettings) -> bool {
    if !mount::executable(&settings.fuse_overlayfs_path) {
        return false;
    }
    let mut probe_dir = settings.state_dir.as_path();
    while !probe_dir.exists() {
        let Some(parent) = probe_dir.parent() else {
            return true;
        };
        probe_dir = parent;
    }
    match crate::mount::overlay::probe::filesystem_type(probe_dir) {
        Ok(fs_type) => crate::mount::overlay::probe::is_local_overlay_fs(&fs_type),
        Err(_) => false,
    }
}

/// Compile and execute the typed Mount plan for one composition.
///
/// The writable `/workspace` Merged View is a manager-owned shared resource
/// (#3582); it is never created below the execution directory.
pub fn mount_composition(
    composition: &CompiledComposition,
    execution_dir: &Path,
    execution_id: &str,
    settings: &SandboxSettings,
) -> Result<MountedComposition> {
    let plan = MountPlan::compile(composition, settings)?;
    if composition.base.is_none() {
        // A Host-root composition binds the ordinary read-only host root, so
        // Bubblewrap cannot create a missing top-level mountpoint. Fail closed
        // before any host resource exists with an actionable prerequisite
        // (#3792).
        if composition.workspace.is_some() && !Path::new("/workspace").is_dir() {
            return Err(SandboxError::UnsupportedPolicy(
                "the Host-root composition requires a /workspace mountpoint on this Agent;                  create it (or choose an image RootFS)"
                    .to_string(),
            ));
        }
        if !composition.toolchains.is_empty() && !Path::new("/opt").is_dir() {
            return Err(SandboxError::UnsupportedPolicy(
                "the Host-root composition requires an /opt mountpoint on this Agent for                  toolchains"
                    .to_string(),
            ));
        }
    }
    let consumer = MountConsumer::new(execution_id)?;
    let mut mounted = plan.execute(&consumer, settings, execution_dir)?;
    let expected_machine = crate::elf::host_elf_machine();
    let mut need_private_opt_tmpfs = false;
    let mut need_compose_root_from_entries = false;

    // An image-root composition mounts over directories the Base image
    // provides, or over a private `/opt` tmpfs when the immutable Base ships an
    // empty `/opt` without pre-baked toolchain mountpoints (#4255). A Host-root
    // composition needs no Base checks: its toolchain targets live under a
    // private /opt mountpoint (#3792).
    if let Some(base) = mounted.resolved().base.clone() {
        let base_sh = if base.join("bin/sh").symlink_metadata().is_ok() {
            Path::new("/bin/sh")
        } else if base.join("usr/bin/sh").symlink_metadata().is_ok() {
            Path::new("/usr/bin/sh")
        } else {
            return Err(SandboxError::Prepare(format!(
                "the Base Runtime image has no /bin/sh at {}",
                base.display()
            )));
        };
        let resolved_sh = crate::elf::resolve_path_in_root(&base, base_sh)?;
        let base_machine = crate::elf::validate_executable_in_root(
            &base,
            &resolved_sh,
            &base_sh.display().to_string(),
            expected_machine,
        )?;
        let effective_machine = expected_machine.or(base_machine);

        for required in ["dev", "proc", "home", "tmp", "run"] {
            require_dir(&base, Path::new(required))?;
        }
        if composition.workspace.is_some() {
            match std::fs::symlink_metadata(base.join("workspace")) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() || !meta.is_dir() {
                        return Err(SandboxError::Prepare(
                            "the Base Runtime mountpoint /workspace must be a real directory"
                                .to_string(),
                        ));
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    if !mounted.resolved().base_writable {
                        need_compose_root_from_entries = true;
                    }
                }
                Err(error) => {
                    return Err(SandboxError::Prepare(format!(
                        "cannot inspect Base Runtime mountpoint /workspace: {error}"
                    )));
                }
            }
        }
        for toolchain in &composition.toolchains {
            let rel = toolchain
                .target
                .strip_prefix("/")
                .unwrap_or(toolchain.target.as_path());
            let target_path = base.join(rel);
            match std::fs::symlink_metadata(&target_path) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() || !meta.is_dir() {
                        return Err(SandboxError::Prepare(format!(
                            "the Base Runtime mountpoint /{} must be a real directory",
                            rel.display()
                        )));
                    }
                    if !dir_is_empty(&target_path)? {
                        return Err(SandboxError::Prepare(format!(
                            "toolchain target /{} would shadow non-empty files in the Base Runtime image",
                            rel.display()
                        )));
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    need_private_opt_tmpfs = true;
                }
                Err(error) => {
                    return Err(SandboxError::Prepare(format!(
                        "cannot inspect Base Runtime mountpoint /{}: {error}",
                        rel.display()
                    )));
                }
            }
        }
        if need_private_opt_tmpfs {
            require_dir(&base, Path::new("opt"))?;
            if !dir_is_empty(&base.join("opt"))? {
                return Err(SandboxError::Prepare(
                    "the Base Runtime image /opt is non-empty and lacks the requested toolchain mountpoint; refusing to shadow Base /opt files"
                        .to_string(),
                ));
            }
        }
        for (toolchain, (target, path)) in composition
            .toolchains
            .iter()
            .zip(&mounted.resolved().toolchains)
        {
            if target != &toolchain.target {
                return Err(SandboxError::Prepare(format!(
                    "the resolved toolchain target {} does not match the compiled target {}",
                    target.display(),
                    toolchain.target.display()
                )));
            }
            if let Some(prepend) = &toolchain.path_prepend {
                let executable_dir = path.join(prepend);
                let metadata = std::fs::symlink_metadata(&executable_dir).map_err(|error| {
                    SandboxError::Prepare(format!(
                        "toolchain image {} at {} declares io.nession.path.prepend `{}`, but \
                         {}/{} is not an executable directory: {error}",
                        toolchain.digest,
                        toolchain.target.display(),
                        prepend.display(),
                        path.display(),
                        prepend.display()
                    ))
                })?;
                if metadata.file_type().is_symlink() || !metadata.is_dir() {
                    return Err(SandboxError::Prepare(format!(
                        "toolchain image {} at {} declares io.nession.path.prepend `{}`, but \
                         {}/{} must be a real directory",
                        toolchain.digest,
                        toolchain.target.display(),
                        prepend.display(),
                        path.display(),
                        prepend.display()
                    )));
                }
                crate::elf::validate_toolchain_executables(
                    &base,
                    &toolchain.target,
                    &executable_dir,
                    effective_machine,
                )?;
            }
        }
    } else {
        for (toolchain, (target, path)) in composition
            .toolchains
            .iter()
            .zip(&mounted.resolved().toolchains)
        {
            if target != &toolchain.target {
                return Err(SandboxError::Prepare(format!(
                    "the resolved toolchain target {} does not match the compiled target {}",
                    target.display(),
                    toolchain.target.display()
                )));
            }
            if let Some(prepend) = &toolchain.path_prepend {
                let executable_dir = path.join(prepend);
                let metadata = std::fs::symlink_metadata(&executable_dir).map_err(|error| {
                    SandboxError::Prepare(format!(
                        "toolchain image {} at {} declares io.nession.path.prepend `{}`, but \
                         {}/{} is not an executable directory: {error}",
                        toolchain.digest,
                        toolchain.target.display(),
                        prepend.display(),
                        path.display(),
                        prepend.display()
                    ))
                })?;
                if metadata.file_type().is_symlink() || !metadata.is_dir() {
                    return Err(SandboxError::Prepare(format!(
                        "toolchain image {} at {} declares io.nession.path.prepend `{}`, but \
                         {}/{} must be a real directory",
                        toolchain.digest,
                        toolchain.target.display(),
                        prepend.display(),
                        path.display(),
                        prepend.display()
                    )));
                }
                crate::elf::validate_toolchain_executables(
                    Path::new("/"),
                    &toolchain.target,
                    &executable_dir,
                    expected_machine,
                )?;
            }
        }
    }
    if need_private_opt_tmpfs {
        mounted.set_private_opt_tmpfs(true);
    }
    if need_compose_root_from_entries {
        mounted.set_compose_root_from_entries(true);
    }
    Ok(mounted)
}

fn dir_is_empty(path: &Path) -> Result<bool> {
    let mut entries = std::fs::read_dir(path).map_err(|error| {
        SandboxError::Prepare(format!(
            "cannot inspect Base Runtime directory {}: {error}",
            path.display()
        ))
    })?;
    Ok(entries.next().is_none())
}

fn require_dir(base: &Path, relative: &Path) -> Result<()> {
    let path = base.join(relative);
    let metadata = std::fs::symlink_metadata(&path).map_err(|error| {
        SandboxError::Prepare(format!(
            "the Base Runtime image lacks the required mountpoint /{}: {error}",
            relative.display()
        ))
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(SandboxError::Prepare(format!(
            "the Base Runtime mountpoint /{} must be a real directory",
            relative.display()
        )));
    }
    Ok(())
}

/// Unmount paths recorded by a previous Agent process, before removing their
/// execution directory. Only paths that are mounts are touched.
///
/// This handles records written before #3582, when the writable Overlay was
/// execution-scoped. A manager-owned Overlay mountpoint is never passed here:
/// reconciliation releases it through the Overlay manager instead.
/// A mount that cannot be strictly unmounted is an error: the caller must
/// retain the durable record and the execution directory rather than forget
/// resources the Agent still owns.
pub fn unmount_recorded(
    paths: &[String],
    execution_dir: &Path,
    fusermount: &Path,
    report: &mut crate::exec::CleanupReport,
) -> Result<()> {
    let owned_root =
        std::fs::canonicalize(execution_dir).unwrap_or_else(|_| execution_dir.to_path_buf());
    for raw in paths {
        let path = Path::new(raw);
        if !path.is_absolute() {
            continue;
        }
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if !canonical.starts_with(&owned_root) {
            continue;
        }
        if mount::is_mounted(path) {
            match mount::unmount_one(fusermount, path) {
                Ok(()) => report
                    .evidence
                    .push(("reconciled-unmount".to_string(), raw.clone())),
                Err(error) => {
                    report.evidence.push((
                        "reconcile-unmount-failed".to_string(),
                        format!("{raw}: {error}"),
                    ));
                    return Err(SandboxError::Cleanup(format!(
                        "could not unmount the recorded execution mount {raw}: {error:#}"
                    )));
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mount::ErofsSource;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    fn settings(root: &Path) -> SandboxSettings {
        let images = root.join("images");
        std::fs::create_dir_all(&images).unwrap();
        let mut settings = SandboxSettings::new(
            root.join("state"),
            PathBuf::from("/bin/true"),
            PathBuf::from("/bin/true"),
            PathBuf::from("/bin/true"),
        );
        settings.erofs_image_root = Some(images);
        settings.erofsfuse_path = root.join("erofsfuse");
        settings.fusermount_path = root.join("fusermount3");
        settings.fuse_overlayfs_path = root.join("fuse-overlayfs");
        settings
    }

    fn executable(path: &Path) {
        std::fs::write(path, b"#!/bin/sh\nexit 0\n").unwrap();
        let mut permissions = std::fs::metadata(path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions).unwrap();
    }

    #[test]
    fn a_missing_erofsfuse_fails_closed() {
        let root = tempfile::tempdir().unwrap();
        let (available, reason) = probe(&settings(root.path()));
        assert!(!available);
        assert!(reason.unwrap().contains("erofsfuse"));
    }

    #[test]
    fn a_missing_fusermount_fails_closed() {
        let root = tempfile::tempdir().unwrap();
        let settings = settings(root.path());
        executable(&settings.erofsfuse_path);
        let (available, reason) = probe(&settings);
        assert!(!available);
        assert!(reason.unwrap().contains("fusermount3"));
    }

    #[test]
    fn a_missing_overlay_helper_reports_overlay_unavailable() {
        let root = tempfile::tempdir().unwrap();
        assert!(!overlay_available(&settings(root.path())));
    }

    #[test]
    fn a_digest_mismatch_is_refused_before_mounting() {
        let root = tempfile::tempdir().unwrap();
        let images = root.path().join("images");
        std::fs::create_dir_all(&images).unwrap();
        let image = images.join("base.erofs");
        std::fs::write(&image, b"real bytes").unwrap();
        let source = ErofsSource::new(
            nession_erofs::digest::digest_of_bytes(b"different bytes"),
            image,
        );
        let error = crate::mount::backends::verify_erofs_source(&source, &images).unwrap_err();
        assert!(
            format!("{error}").contains("does not match the prepared digest"),
            "{error}"
        );
    }

    #[test]
    fn a_source_outside_the_authorized_root_is_refused_before_mounting() {
        let root = tempfile::tempdir().unwrap();
        let images = root.path().join("images");
        std::fs::create_dir_all(&images).unwrap();
        let outside = root.path().join("outside.erofs");
        std::fs::write(&outside, b"bytes").unwrap();
        let source = ErofsSource::new(nession_erofs::digest::digest_of_bytes(b"bytes"), outside);
        let error = crate::mount::backends::verify_erofs_source(&source, &images).unwrap_err();
        assert!(
            format!("{error}").contains("outside the Agent-authorized image root"),
            "{error}"
        );
    }
}
