use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::time::timeout;

use crate::model::ChromeRuntimeAvailability;

const MINIMUM_MAJOR: u32 = 136;

pub(crate) struct Browser {
    pub path: Option<PathBuf>,
    pub availability: ChromeRuntimeAvailability,
}

/// Keep Chrome and loader-specific environment injection out of its launch.
pub(crate) fn environment(command: &mut Command) {
    command.env_clear();
    for name in [
        "HOME",
        "USER",
        "LOGNAME",
        "PATH",
        "LANG",
        "LC_ALL",
        "TMPDIR",
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XDG_RUNTIME_DIR",
        "XAUTHORITY",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
}

#[cfg(target_os = "macos")]
async fn display_available() -> bool {
    // SAFETY: geteuid takes no arguments.
    let user_domain = format!("gui/{}", unsafe { libc::geteuid() });
    let mut command = Command::new("/bin/launchctl");
    command
        .args(["print", &user_domain])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    matches!(timeout(Duration::from_secs(2), command.status()).await, Ok(Ok(status)) if status.success())
}

#[cfg(target_os = "linux")]
async fn display_available() -> bool {
    use std::os::unix::fs::FileTypeExt;
    let x11 = std::env::var("DISPLAY").ok().and_then(|display| {
        let number = display
            .strip_prefix(':')?
            .split('.')
            .next()?
            .parse::<u16>()
            .ok()?;
        Some(PathBuf::from(format!("/tmp/.X11-unix/X{number}")))
    });
    let wayland = std::env::var_os("WAYLAND_DISPLAY").and_then(|name| {
        let mut components = Path::new(&name).components();
        if !matches!(components.next(), Some(std::path::Component::Normal(_)))
            || components.next().is_some()
        {
            return None;
        }
        Some(PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?).join(name))
    });
    [x11, wayland].into_iter().flatten().any(|path| {
        path.metadata()
            .is_ok_and(|metadata| metadata.file_type().is_socket())
    })
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
async fn display_available() -> bool {
    false
}

async fn version(path: &Path) -> Option<String> {
    let mut command = Command::new(path);
    environment(&mut command);
    let mut child = command
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    timeout(Duration::from_secs(3), async {
        let mut bytes = Vec::new();
        child
            .stdout
            .take()?
            .take(256)
            .read_to_end(&mut bytes)
            .await
            .ok()?;
        if !child.wait().await.ok()?.success() {
            return None;
        }
        let version = std::str::from_utf8(&bytes).ok()?.trim();
        let number = ["Google Chrome for Testing ", "Google Chrome ", "Chromium "]
            .iter()
            .find_map(|prefix| version.strip_prefix(prefix))?
            .split_ascii_whitespace()
            .next()?;
        if number.len() > 32
            || !number.bytes().all(|b| b.is_ascii_digit() || b == b'.')
            || number.split('.').next()?.parse::<u32>().ok()? < MINIMUM_MAJOR
        {
            return None;
        }
        Some(number.to_owned())
    })
    .await
    .ok()
    .flatten()
}

impl Browser {
    pub async fn probe(configured: Option<&Path>) -> Self {
        let path = configured
            .filter(|path| path.is_absolute())
            .and_then(|path| path.canonicalize().ok())
            .filter(|path| {
                path.metadata()
                    .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
            });
        let executable_version = match path.as_deref() {
            Some(path) => version(path).await,
            None => None,
        };
        // Linux Chromium refuses to start sandboxed as root. Chromium itself
        // performs the kernel sandbox admission check during the actual launch.
        // SAFETY: geteuid has no arguments.
        let prerequisites = cfg!(any(target_os = "macos", target_os = "linux"))
            && (!cfg!(target_os = "linux") || unsafe { libc::geteuid() } != 0);
        let headless_supported = executable_version.is_some() && prerequisites;
        let headful_supported = headless_supported && display_available().await;
        let mut issues = Vec::new();
        if executable_version.is_none() {
            issues.push("chrome_executable_unavailable".into());
        }
        if !prerequisites {
            issues.push("chrome_sandbox_prerequisites_missing".into());
        }
        if !headful_supported {
            issues.push("chrome_display_unavailable".into());
        }
        Self {
            path: path.filter(|_| headless_supported),
            availability: ChromeRuntimeAvailability {
                executable_found: executable_version.is_some(),
                executable_version,
                headless_supported,
                // Cached launch prerequisites (executable + sandbox eligibility
                // + display session check at ChromeManager::open, e.g.
                // `launchctl print gui/<uid>` on macOS). Indicates launch
                // conditions are met, not guaranteed live runtime usability;
                // actual readiness requires a successful launch + CDP handshake.
                headful_supported,
                // Indicates an eligible host. Actual readiness requires a
                // browser handshake with sandboxing left enabled.
                sandbox_supported: prerequisites,
                issues,
            },
        }
    }
}
