//! Bounded `fuse-overlayfs` mount/unmount primitive for one physical Merged
//! View (#3582).
//!
//! This is a *primitive*: it merges one already-authorized read-only lower
//! mount with an Agent-owned upper/work pair. Consumers, single-flight,
//! ownership fencing, durable identity and recovery stay with
//! [`crate::mount::overlay::manager`]. Missing helpers, a missing `/dev/fuse` or a
//! mount that never appears fail closed; there is no lazy-unmount escape hatch
//! for a shared physical Overlay.

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result};

use nession_erofs::mount::{self, MountSettings};

/// The host helpers one physical Overlay mount needs.
#[derive(Debug, Clone)]
pub struct OverlaySettings {
    pub fuse_overlayfs: std::path::PathBuf,
    pub fusermount: std::path::PathBuf,
}

impl OverlaySettings {
    pub fn new(
        fuse_overlayfs: impl Into<std::path::PathBuf>,
        fusermount: impl Into<std::path::PathBuf>,
    ) -> Self {
        Self {
            fuse_overlayfs: fuse_overlayfs.into(),
            fusermount: fusermount.into(),
        }
    }
}

/// Unprivileged Overlay capability: executable helpers plus `/dev/fuse`.
pub fn probe(settings: &OverlaySettings) -> (bool, Option<String>) {
    if !mount::executable(&settings.fuse_overlayfs) {
        return (
            false,
            Some(format!(
                "{} is not executable",
                settings.fuse_overlayfs.display()
            )),
        );
    }
    if !mount::executable(&settings.fusermount) {
        return (
            false,
            Some(format!(
                "{} is not executable",
                settings.fusermount.display()
            )),
        );
    }
    match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/fuse")
    {
        Ok(_) => (true, None),
        Err(error) => (
            false,
            Some(format!("/dev/fuse is not readable and writable: {error}")),
        ),
    }
}

/// The inputs of one physical Overlay mount. Every path is manager-derived.
#[derive(Debug, Clone)]
pub struct OverlayMountSpec {
    pub lowers: Vec<std::path::PathBuf>,
    pub upper: std::path::PathBuf,
    pub work: std::path::PathBuf,
    pub merged: std::path::PathBuf,
}

/// Mount one `fuse-overlayfs` Merged View, with a bounded helper and a
/// verified mountinfo observation.
pub fn mount_overlay(spec: &OverlayMountSpec, settings: &OverlaySettings) -> Result<()> {
    mount_overlay_with_options(spec, settings, false)
}

/// Mount one OverlayFS view, optionally squashing ownership to the calling
/// Agent user's effective UID/GID (`squash_to_uid`/`squash_to_gid`) for
/// execution-owned transient writable Base RootFS mounts (#4247).
///
/// Because `bwrap --unshare-user --uid 0 --gid 0` maps userns UID/GID `0:0` to
/// the calling host user's effective UID/GID, squashing the FUSE overlay to the
/// host caller's UID/GID keeps every file owned by `0:0` (`root:root`) inside
/// the sandbox while remaining owned by the unprivileged Agent user in the host
/// user namespace (so host preflight verification and in-sandbox `apt-get`/
/// `dpkg` writes both succeed without host root privileges).
pub fn mount_overlay_with_options(
    spec: &OverlayMountSpec,
    settings: &OverlaySettings,
    squash_to_caller: bool,
) -> Result<()> {
    if spec.lowers.is_empty() {
        anyhow::bail!("an Overlay mount needs at least one read-only lower");
    }
    for path in spec
        .lowers
        .iter()
        .chain([&spec.upper, &spec.work, &spec.merged])
    {
        let text = path.to_string_lossy();
        if text.contains(',') || text.contains(':') {
            anyhow::bail!(
                "overlay path {} must not contain `,` or `:`",
                path.display()
            );
        }
    }
    create_mountpoint(&spec.merged)?;
    let mut command = Command::new(&settings.fuse_overlayfs); // not-tmux: unprivileged OverlayFS FUSE helper
    let options = overlay_mount_options(spec, squash_to_caller);
    command.arg("-o").arg(options);
    command.arg(&spec.merged);
    let label = format!(
        "{} for {}",
        settings.fuse_overlayfs.display(),
        spec.merged.display()
    );
    let outcome = match mount::run_bounded_helper(command, &label, mount::PROBE_TIMEOUT) {
        Ok(outcome) => outcome,
        Err(error) => return finalize_mount_failure(settings, &spec.merged, error),
    };
    if !outcome.status.success() {
        let detail = mount::stderr_detail(&outcome);
        return finalize_mount_failure(
            settings,
            &spec.merged,
            anyhow::anyhow!("{label} failed: {detail}"),
        );
    }
    let deadline = std::time::Instant::now() + mount::MOUNT_READY_TIMEOUT;
    while std::time::Instant::now() < deadline {
        if is_overlay_mount(&spec.merged) {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    finalize_mount_failure(
        settings,
        &spec.merged,
        anyhow::anyhow!(
            "{} did not become an OverlayFS mount within {:?}",
            spec.merged.display(),
            mount::MOUNT_READY_TIMEOUT
        ),
    )
}

fn overlay_mount_options(spec: &OverlayMountSpec, squash_to_caller: bool) -> String {
    let lowerdir = spec
        .lowers
        .iter()
        .map(|lower| lower.display().to_string())
        .collect::<Vec<_>>()
        .join(":");
    let mut options = format!(
        "lowerdir={lowerdir},upperdir={},workdir={}",
        spec.upper.display(),
        spec.work.display()
    );
    if squash_to_caller {
        #[cfg(unix)]
        {
            use std::fmt::Write as _;
            let uid = unsafe { libc::geteuid() };
            let gid = unsafe { libc::getegid() };
            let _ = write!(options, ",squash_to_uid={uid},squash_to_gid={gid}");
        }
        #[cfg(not(unix))]
        {
            options.push_str(",squash_to_root");
        }
    }
    options
}

fn create_mountpoint(mountpoint: &Path) -> Result<()> {
    std::fs::create_dir_all(mountpoint)
        .with_context(|| format!("create Overlay mountpoint {}", mountpoint.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(mountpoint, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

/// A failed mount must not leave an unowned mount behind. Attempt a bounded
/// rollback and report both the original failure and the rollback outcome.
fn finalize_mount_failure(
    settings: &OverlaySettings,
    mountpoint: &Path,
    error: anyhow::Error,
) -> Result<()> {
    match unmount_overlay(settings, mountpoint) {
        Ok(()) => Err(error),
        Err(rollback) => Err(error.context(format!(
            "verified rollback also failed; the Overlay mount remains orphaned: {rollback:#}"
        ))),
    }
}

/// Strict shared Overlay unmount: bounded, never lazy, and it succeeds only
/// after mountinfo no longer reports the mount.
pub fn unmount_overlay(settings: &OverlaySettings, mountpoint: &Path) -> Result<()> {
    if !mount::is_mounted(mountpoint) {
        return Ok(());
    }
    let mut command = Command::new(&settings.fusermount); // not-tmux: FUSE unmount helper
    command.arg("-u").arg(mountpoint);
    let label = format!(
        "{} -u {}",
        settings.fusermount.display(),
        mountpoint.display()
    );
    let outcome = mount::run_bounded_helper(command, &label, mount::UNMOUNT_TIMEOUT)?;
    if !outcome.status.success() {
        anyhow::bail!("{label} failed: {}", mount::stderr_detail(&outcome));
    }
    if mount::is_mounted(mountpoint) {
        anyhow::bail!("{label} reported success but the mount remains");
    }
    Ok(())
}

/// Whether `path` is a live `fuse-overlayfs` mount, as observed by mountinfo.
pub fn is_overlay_mount(path: &Path) -> bool {
    mount::mount_entry(path).is_some_and(|entry| {
        entry.fs_type.to_ascii_lowercase().contains("overlayfs")
            || entry.source.to_ascii_lowercase().contains("overlayfs")
    })
}

/// The mount settings the underlying EROFS primitive uses. Re-exported so a
/// caller can build both from one operator configuration.
pub fn mount_settings(settings: &OverlaySettings) -> MountSettings {
    MountSettings::new(settings.fuse_overlayfs.clone(), settings.fusermount.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn a_missing_helper_fails_closed() {
        let root = tempfile::tempdir().unwrap();
        let settings = OverlaySettings::new(
            root.path().join("fuse-overlayfs"),
            root.path().join("fusermount3"),
        );
        let (available, reason) = probe(&settings);
        assert!(!available);
        assert!(reason.unwrap().contains("fuse-overlayfs"));
    }

    #[test]
    fn overlay_option_paths_may_not_contain_delimiters() {
        let root = tempfile::tempdir().unwrap();
        let settings = OverlaySettings::new("/bin/true", "/bin/true");
        let spec = OverlayMountSpec {
            lowers: vec![PathBuf::from("/lower,with,comma")],
            upper: root.path().join("upper"),
            work: root.path().join("work"),
            merged: root.path().join("merged"),
        };
        let error = mount_overlay(&spec, &settings).unwrap_err();
        assert!(
            format!("{error:#}").contains("must not contain"),
            "{error:#}"
        );
    }

    #[test]
    fn transient_rootfs_squashes_to_caller_uid_and_gid() {
        let spec = OverlayMountSpec {
            lowers: vec![PathBuf::from("/lower")],
            upper: PathBuf::from("/upper"),
            work: PathBuf::from("/work"),
            merged: PathBuf::from("/merged"),
        };
        let plain = overlay_mount_options(&spec, false);
        assert!(!plain.contains("squash_to_uid="), "{plain}");
        assert!(!plain.contains("squash_to_root"), "{plain}");

        let squashed = overlay_mount_options(&spec, true);
        #[cfg(unix)]
        {
            let uid = unsafe { libc::geteuid() };
            let gid = unsafe { libc::getegid() };
            assert!(
                squashed.contains(&format!(",squash_to_uid={uid},squash_to_gid={gid}")),
                "{squashed}"
            );
            assert!(!squashed.contains("squash_to_root"), "{squashed}");
        }
    }
}
