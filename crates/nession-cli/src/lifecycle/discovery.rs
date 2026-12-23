//! Installation-scoped observation used by lifecycle commands and the installer.

use super::native;
use super::pid_file::{self, Component, ConfigRecord, Inspection, ProcessIdentity, StateFiles};
use anyhow::{bail, ensure, Context, Result};
use nession_common::paths;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub struct Running {
    pub identity: ProcessIdentity,
    pub state_path: String,
    pub recorded: bool,
    pub managed: bool,
    pub(crate) executable: PathBuf,
}

#[derive(Debug)]
pub enum Observation {
    Stopped,
    Running(Box<Running>),
}

fn normalized(path: &Path) -> Result<PathBuf> {
    let path = std::path::absolute(path)?;
    if let Ok(canonical) = path.canonicalize() {
        return Ok(canonical);
    }
    Ok(path)
}

fn equal_paths(a: &Path, b: &Path) -> bool {
    normalized(a)
        .ok()
        .zip(normalized(b).ok())
        .is_some_and(|(a, b)| a == b)
}

fn executable_role(path: &Path, argv: &[String], component: Component) -> bool {
    match path.file_name().and_then(|name| name.to_str()) {
        Some("nession-agent") => component == Component::Agent,
        Some("nession-server") => component == Component::Server,
        Some("nession") => {
            let args: Vec<_> = argv.iter().map(std::ffi::OsString::from).collect();
            crate::versions::lifecycle_command(&args).is_some_and(|(family, action)| {
                family == component.as_str()
                    && matches!(action.as_str(), "start" | "restart")
                    && argv
                        .iter()
                        .any(|arg| matches!(arg.as_str(), "-f" | "--foreground"))
            })
        }
        _ => false,
    }
}

// Linux cmdline can still be read when executable/environment inspection
// races a short-lived command. Exclude proven CLI helpers only. A possible
// daemon, unreadable argv, or an existing identity still fails closed.
fn other_cli_command(process: &native::Process, component: Component) -> bool {
    #[cfg(target_os = "linux")]
    if process.name == "nession" {
        return native::argv(process.pid).is_ok_and(|argv| {
            argv.len() > 1
                && argv
                    .first()
                    .is_some_and(|entry| Path::new(entry).ends_with("nession"))
                && !executable_role(Path::new("nession"), &argv, component)
        });
    }
    let _ = (process, component);
    false
}

// procfs can deny access while a short-lived command is exiting or between
// exec and establishment of its credentials. Retry only for the same kernel
// instance. A stable permission failure remains unknown.
fn inspect_instance<T>(
    candidate: &native::Process,
    boot: &str,
    mut read: impl FnMut() -> Result<T>,
) -> Result<Option<T>> {
    let same_instance = || -> Result<bool> {
        Ok(native::process(candidate.pid, boot)?
            .is_some_and(|observed| observed.instance == candidate.instance))
    };
    match read() {
        Ok(value) => Ok(Some(value)),
        Err(_) if !same_instance()? => Ok(None),
        Err(_) => {
            std::thread::sleep(std::time::Duration::from_millis(15));
            if !same_instance()? {
                return Ok(None);
            }
            match read() {
                Ok(value) => Ok(Some(value)),
                Err(_) if !same_instance()? => Ok(None),
                Err(error) => Err(error),
            }
        }
    }
}

fn known_name(value: &str) -> bool {
    matches!(value, "nession" | "nession-agent" | "nession-server")
}

fn option(args: &[String], flag: &str) -> Option<String> {
    args.iter().enumerate().find_map(|(i, arg)| {
        if arg == flag {
            args.get(i + 1).cloned()
        } else {
            arg.strip_prefix(flag)?.strip_prefix('=').map(str::to_owned)
        }
    })
}

fn archive_bin(anchor: &Path, dir: &Path) -> bool {
    dir.strip_prefix(anchor.join("versions"))
        .ok()
        .is_some_and(|relative| {
            let parts: Vec<_> = relative.iter().collect();
            matches!(parts.as_slice(), [version, bin]
            if *bin == "bin" && version.to_str().is_some_and(|s| semver::Version::parse(s).is_ok()))
        })
}

fn executable_provenance(anchor: &Path, install: &Path, cli: &Path, path: &Path) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    let Ok(parent) = parent.canonicalize() else {
        return false;
    };
    if !equal_paths(&parent, install)
        && !archive_bin(anchor, &parent)
        && !equal_paths(&parent, &anchor.join("bin"))
        && !cli.parent().is_some_and(|dir| equal_paths(dir, &parent))
    {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let Ok(metadata) = parent.metadata() else {
            return false;
        };
        // The kernel supplied the executable directory. A directory other
        // users can replace binaries in cannot establish provenance.
        (metadata.uid() == native::uid() || metadata.uid() == 0) && metadata.mode() & 0o022 == 0
    }
    #[cfg(not(unix))]
    false
}

fn runtime_path(
    launch: &native::Launch,
    files: &StateFiles,
    component: Component,
    legacy_root: Option<&Path>,
) -> Result<String> {
    if let Some(path) = option(&launch.argv, "--pid-file") {
        ensure!(
            Path::new(&path).is_absolute(),
            "relative daemon state path is unproven"
        );
        return Ok(path);
    }
    let file = format!("{}.pid", component.as_str());
    let os_default = launch
        .runtime_base
        .as_ref()
        .map(|base| base.join("nession"));
    let root = launch
        .runtime
        .as_deref()
        .or(os_default.as_deref())
        .or(legacy_root);
    if let Some(root) = root {
        ensure!(root.is_absolute(), "relative daemon runtime is unproven");
        return Ok(root.join(file).to_string_lossy().into_owned());
    }
    Ok(files.current.clone())
}

pub fn observe(files: &StateFiles, component: Component) -> Result<Observation> {
    observe_inner(files, component, false)
}

fn observe_inner(
    files: &StateFiles,
    component: Component,
    installation_barrier: bool,
) -> Result<Observation> {
    let anchor = normalized(&paths::installation_home()?)?;
    let install = crate::versions::current_install_dir()?;
    let cli = std::env::current_exe()?.canonicalize()?;
    let legacy_root = paths::legacy_runtime_dir(false)?;
    let mut inspection = Inspection::of(files);
    if let Some(root) = &legacy_root {
        let old = root.join(format!("{}.pid", component.as_str()));
        inspection.add_path(&old.to_string_lossy());
    }
    let manager = (component == Component::Agent).then(crate::service::managed_agent);
    let matching_manager = match manager
        .as_ref()
        .and_then(|manager| manager.pid_file.as_deref())
    {
        Some(pinned) => files.targets_service_pin(Path::new(pinned))?,
        None => files.is_default_location(),
    };
    if let Some(pinned) = manager
        .as_ref()
        .and_then(|manager| manager.pid_file.as_deref())
    {
        if files.is_default_location() {
            inspection.add_path(pinned);
        }
    }
    let mut found = None;
    let boot = native::boot()?;
    for pid in native::pids()? {
        if pid == std::process::id() {
            continue;
        }
        let process = match native::process(pid, &boot) {
            Ok(Some(process)) => process,
            Ok(None) => continue,
            Err(_) if !native::pids()?.contains(&pid) => continue,
            Err(error) => {
                return Err(error).with_context(|| {
                    format!("cannot establish native process identity for PID {pid}")
                })
            }
        };
        if process.uid != native::uid() {
            continue;
        }
        let record = inspection
            .live_records()
            .into_iter()
            .find(|(_, record)| record.pid == pid);
        if record.is_none()
            && matches!(
                (process.name.as_str(), component),
                ("nession-agent", Component::Server) | ("nession-server", Component::Agent)
            )
        {
            continue;
        }
        if record.is_none() && other_cli_command(&process, component) {
            continue;
        }
        let candidate_name = known_name(&process.name) || record.is_some();
        let executable = if candidate_name {
            inspect_instance(&process, &boot, || native::executable(pid))
        } else {
            native::executable(pid).map(Some)
        };
        let executable = match executable {
            Ok(Some(path)) => path,
            Ok(None) => continue,
            Err(_) if record.is_none() && other_cli_command(&process, component) => continue,
            Err(error) if candidate_name => {
                return Err(error).with_context(|| {
                    format!(
                    "cannot inspect executable for {} candidate PID {pid}; check process ownership",
                    component.as_str()
                )
                });
            }
            Err(_) => continue,
        };
        // Linux retains the original executable path with this suffix until
        // the last running reference is released.
        let executable = executable
            .to_str()
            .and_then(|path| path.strip_suffix(" (deleted)"))
            .map(PathBuf::from)
            .unwrap_or(executable);
        if !executable
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(known_name)
        {
            continue;
        }
        let proven_executable = executable_provenance(&anchor, &install, &cli, &executable);
        let launch = match inspect_instance(&process, &boot, || native::inspect(&process, executable.clone())) {
            Ok(Some(launch)) => launch,
            Ok(None) => continue,
            Err(_) if record.is_none() && (!proven_executable || other_cli_command(&process, component)) => continue,
            Err(error) => bail!("cannot inspect launch scope for {} candidate PID {pid}: {error}; check process ownership", component.as_str()),
        };
        if !executable_role(&launch.executable, &launch.argv, component) {
            continue;
        }
        let home = launch
            .home
            .as_ref()
            .cloned()
            .or_else(|| launch.user_home.as_ref().map(|path| path.join(".nession")))
            .filter(|path| path.is_absolute())
            .with_context(|| {
                format!(
                    "cannot prove the installation scope of {} PID {pid}",
                    component.as_str()
                )
            })?;
        let home = normalized(&home)?;
        if home != anchor && !archive_bin(&anchor, &home.join("bin")) {
            if record.is_some() {
                bail!("{} state refers to PID {pid} in another installation; check the selected state path", component.as_str());
            }
            continue;
        }
        ensure!(proven_executable,
            "cannot prove executable provenance of {} PID {pid}; verify the selected installation directory and stop the process from its original installation",
            component.as_str());
        ensure!(
            native::process(pid, &boot)?
                .is_some_and(|current| current.instance == process.instance),
            "{} candidate PID {pid} changed during inspection; retry",
            component.as_str()
        );
        let launch_path = runtime_path(&launch, files, component, legacy_root.as_deref())?;
        let (record_path, verified) = record
            .filter(|(record, identity)| {
                identity.kind == component
                    && (equal_paths(Path::new(&record.path), Path::new(&launch_path))
                        || (option(&launch.argv, "--pid-file").is_none()
                            && files.is_default_location()))
                    && identity
                        .instance
                        .as_ref()
                        .is_none_or(|instance| *instance == process.instance)
            })
            .map(|(record, identity)| {
                let path = if identity.instance.is_some() {
                    launch_path.clone()
                } else {
                    record.path.clone()
                };
                (Some(path), Some(identity))
            })
            .unwrap_or_default();
        let state_path = record_path.unwrap_or(launch_path);
        if !installation_barrier
            && !files.is_default_location()
            && !equal_paths(Path::new(&state_path), Path::new(&files.current))
        {
            bail!("{} PID {pid} uses another state path in this installation; select its state file explicitly", component.as_str());
        }
        let verified = verified.filter(|record| record.instance.is_some());
        let recorded = verified.is_some();
        let identity = verified.unwrap_or(ProcessIdentity {
            pid: process.pid,
            started_at: process.started_at,
            kind: component,
            config_source: ConfigRecord::Unknown,
            release_version: None,
            log_dir: None,
            home: home.to_str().map(str::to_owned),
            mcp_enabled: None,
            mcp_path: None,
            instance: Some(process.instance),
            attempt: None,
            serving: false,
        });
        let managed = launch.managed
            || (process.parent == 1 && !launch.background)
            || manager.as_ref().is_some_and(|manager| {
                manager.state == crate::service::ManagedAgentState::Running
                    && manager
                        .pid_file
                        .as_deref()
                        .is_none_or(|path| equal_paths(Path::new(path), Path::new(&state_path)))
            });
        if let Some(previous) = &found {
            let previous: &Running = previous;
            bail!("ambiguous {} ownership; candidate PIDs {} and {pid}. Inspect the installation before retrying", component.as_str(), previous.identity.pid);
        }
        found = Some(Running {
            identity,
            state_path,
            recorded,
            managed,
            executable: launch.executable,
        });
    }
    for record in &inspection.records {
        match &record.state {
            pid_file::RecordState::Unprovable => bail!(
                "cannot prove {} ownership from state file {}; inspect and quarantine the record before retrying",
                component.as_str(), record.path
            ),
            pid_file::RecordState::Alive(identity)
                if found.as_ref().is_none_or(|running| running.identity.pid != identity.pid)
                    && native::current_instance(identity.pid)?.is_some() =>
            {
                bail!("cannot prove {} ownership for PID {} at {}; inspect the process and state file", component.as_str(), identity.pid, record.path);
            }
            _ => {}
        }
    }
    if installation_barrier
        && found.is_none()
        && matching_manager
        && manager
            .is_some_and(|manager| manager.state != crate::service::ManagedAgentState::NotInstalled)
    {
        bail!("agent supervisor still owns this installation; quiesce it through the service manager before changing Current");
    }
    Ok(found.map_or(Observation::Stopped, |running| {
        Observation::Running(Box::new(running))
    }))
}

/// Observe both roles while holding the lifecycle exclusion. This also sees
/// custom paths outside the default record locations through native discovery.
pub fn observe_installation(
    _lock: &super::lock::LifecycleLock,
    component: Component,
) -> Result<Observation> {
    let files = StateFiles::from_cli(None, component)?;
    observe_inner(&files, component, true)
}

pub fn require_stopped(lock: &super::lock::LifecycleLock) -> Result<()> {
    for component in [Component::Agent, Component::Server] {
        if let Observation::Running(running) = observe_installation(lock, component)? {
            bail!(
                "{} is running (PID {}, state file {}); stop it before replacing Current",
                component.as_str(),
                running.identity.pid,
                running.state_path
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{executable_role, Component};
    use std::path::Path;

    #[test]
    fn foreground_short_and_long_flags_are_lifecycle_candidates() {
        for flag in ["-f", "--foreground"] {
            let argv = ["nession", "agent", "start", flag].map(str::to_owned);
            assert!(executable_role(
                Path::new("nession"),
                &argv,
                Component::Agent
            ));
            assert!(!executable_role(
                Path::new("nession"),
                &argv,
                Component::Server
            ));
        }
        let argv = ["nession", "agent", "status"].map(str::to_owned);
        assert!(!executable_role(
            Path::new("nession"),
            &argv,
            Component::Agent
        ));
    }
}
