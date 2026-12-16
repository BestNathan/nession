//! Bridge from the installer journal to a verified systemd user service.
//! The manager alone stops or starts the job. Its child borrows the installer's
//! real lifecycle exclusion over a private, peer-authenticated Unix socket.

use super::{
    intent, listener, manager_peer::peer_pid, path_fingerprint, ready, Journal, Mode, Original,
    Role, Running, Step, MANAGED_SCHEMA,
};
use crate::{
    configuration::{load_agent, load_server, ConfigSelection},
    lifecycle::{discovery, lock::LifecycleLock, pid_file},
    service::maintenance::Registration,
    update::download,
};
use anyhow::{ensure, Context, Result};
use nession_common::{paths, tmux_socket};
use std::{
    ffi::OsString,
    fs,
    io::ErrorKind,
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::{sleep, Instant};

const POLL: Duration = Duration::from_millis(50);

fn selection(recipe: &super::Recipe) -> ConfigSelection {
    ConfigSelection {
        path: recipe.config.clone(),
        explicit: true,
    }
}

fn require_file_credential(component: pid_file::Component, recipe: &super::Recipe) -> Result<()> {
    ensure!(
        recipe.config
            == recipe
                .home
                .join(format!("{}-config.toml", component.as_str())),
        "managed maintenance requires the installation's default config path"
    );
    match component {
        pid_file::Component::Agent => ensure!(
            !load_agent(&selection(recipe), &None, &None)?
                .config
                .agent_token
                .trim()
                .is_empty(),
            "managed Agent maintenance requires an inbound credential in its verified config"
        ),
        pid_file::Component::Server => {
            let config = load_server(&selection(recipe))?.config;
            ensure!(
                !config.auth_token.trim().is_empty()
                    && config.tls_cert_path.is_empty()
                    && config.tls_key_path.is_empty(),
                "managed Server maintenance requires file-backed authentication and a loopback listener without external TLS files"
            );
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(super) fn require_no_server_registration() -> Result<()> {
    let unit = crate::service::systemd_unit_path(pid_file::Component::Server)?;
    match fs::symlink_metadata(&unit) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
        Ok(_) => anyhow::bail!(
            "the registered systemd Server has no verified running instance for this installation"
        ),
    }
}

pub(super) async fn plan(
    running: &Running,
    recipe: &super::Recipe,
    executable: &Path,
) -> Result<Registration> {
    let component = running.identity.kind;
    require_file_credential(component, recipe)?;
    rendezvous(uuid::Uuid::nil())?;
    Registration::prove_manager(
        component,
        executable,
        &recipe.config,
        Path::new(&running.state_path),
        &recipe.home,
        &paths::runtime_dir()?.canonicalize()?,
        running.identity.pid,
    )
    .await
}

fn native_observation(role: &Role) -> Result<Option<Box<Running>>> {
    let files = pid_file::StateFiles::explicit(role.state_path.clone());
    match discovery::observe(&files, role.component()?)? {
        discovery::Observation::Stopped => Ok(None),
        discovery::Observation::Running(running) => Ok(Some(running)),
    }
}

pub(super) async fn observe(role: &Role, manager: &Registration) -> Result<Option<Box<Running>>> {
    let before = manager.observe_manager().await?;
    let native = native_observation(role)?;
    ensure!(
        before == manager.observe_manager().await?
            && before.0 == native.as_ref().map(|running| running.identity.pid)
            && native.as_ref().is_none_or(|running| running.recorded
                && running.managed
                && running.state_path == role.state_path
                && (!role.recipe.identity.matches(&running.identity)
                    || before.1 == manager.invocation)),
        "service manager and native observations do not identify the same instance"
    );
    Ok(native)
}

pub(super) async fn stop(role: &Role, manager: &Registration, running: &Running) -> Result<()> {
    ensure!(
        role.recipe.identity.matches(&running.identity),
        "managed service instance changed before stop"
    );
    let old = &role.recipe.identity;
    LifecycleLock::require_manager_peer(old.pid, &old.boot, old.start)?;
    manager.manager_stop(old.pid).await?;
    ensure!(
        observe(role, manager).await?.is_none(),
        "managed service did not stop"
    );
    Ok(())
}

fn rendezvous_path(directory: &Path, attempt: uuid::Uuid) -> PathBuf {
    // Unix domain sockets are limited to 103 bytes on macOS (104 including the
    // terminating NUL). Keep the per-attempt name short so a private runtime
    // directory such as the disposable native Case fixture still fits.
    directory.join(format!(".i-{attempt}"))
}

fn rendezvous(attempt: uuid::Uuid) -> Result<PathBuf> {
    let directory = paths::runtime_dir()?.canonicalize()?;
    use std::os::unix::fs::MetadataExt;
    let metadata = directory.metadata()?;
    // SAFETY: geteuid does not take arguments.
    let uid = unsafe { libc::geteuid() };
    ensure!(
        metadata.uid() == uid && metadata.mode() & 0o077 == 0,
        "managed activation requires a private installation runtime"
    );
    let path = rendezvous_path(&directory, attempt);
    std::os::unix::net::SocketAddr::from_pathname(&path)
        .context("invalid managed activation runtime socket path")?;
    Ok(path)
}

struct Socket(PathBuf);

impl Drop for Socket {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn activation_executable(journal: &Journal, cli: &Path) -> Result<()> {
    let digests = match intent(journal)?.mode {
        Mode::RestoringOld => &journal.old_digests,
        Mode::CandidateMayWrite => &journal.new_digests,
        Mode::Quiescing => anyhow::bail!("managed activation is not authorized while quiescing"),
    };
    ensure!(
        cli.canonicalize()? == journal.install_dir.join("nession")
            && digests.get("nession") == Some(&download::sha256_file(cli)?),
        "unverified managed activation executable"
    );
    Ok(())
}

pub(super) async fn activate(
    lock: &LifecycleLock,
    journal: &Journal,
    role: &Role,
    manager: &Registration,
    version: &str,
) -> Result<()> {
    activation_executable(journal, &journal.install_dir.join("nession"))?;
    let path = rendezvous(role.attempt.context("missing manager activation attempt")?)?;
    let endpoint =
        UnixListener::bind(&path).context("cannot create the private manager rendezvous")?;
    let socket = Socket(path);
    fs::set_permissions(&socket.0, fs::Permissions::from_mode(0o600))?;
    endpoint.set_nonblocking(true)?;
    manager.manager_start().await?;
    let deadline = Instant::now() + crate::lifecycle::startup::STARTUP_TIMEOUT;
    let (generation, pid) = loop {
        match endpoint.accept() {
            Ok((channel, _)) => {
                let pid = peer_pid(&channel)?;
                let (main_pid, generation) = manager.observe_manager().await?;
                ensure!(
                    main_pid == Some(pid) && generation != manager.invocation,
                    "the rendezvous peer is not a new registered service manager invocation"
                );
                lock.lend_to_manager_child(&channel)?;
                break (generation, pid);
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            Err(error) => return Err(error.into()),
        }
        ensure!(
            Instant::now() < deadline,
            "managed service did not request authorized startup"
        );
        sleep(POLL).await;
    };
    drop(endpoint);
    drop(socket); // One handoff only, including automatic manager retries.
    loop {
        let (observed, invocation) = manager.observe_manager().await?;
        ensure!(
            observed == Some(pid) && invocation == generation,
            "managed service invocation changed before readiness"
        );
        // Readiness may be in flight. Only a matching native serving record
        // and the owning listener can complete this operation.
        if let Some(running) = native_observation(role)? {
            if ready(role, &running, version) {
                ensure!(
                    running.identity.pid == pid
                        && running.executable == journal.install_dir.join("nession"),
                    "managed service readiness does not match the activation"
                );
                listener::require_owned(&role.recipe.listener, &running).await?;
                ensure!(
                    manager.observe_manager().await? == (Some(pid), generation),
                    "managed service changed after readiness"
                );
                return Ok(());
            }
        }
        ensure!(
            Instant::now() < deadline,
            "managed service did not reach verified readiness"
        );
        sleep(POLL).await;
    }
}

pub(super) async fn try_activate(args: &[OsString]) -> Result<bool> {
    let Some((name, action)) = crate::versions::lifecycle_command(args) else {
        return Ok(false);
    };
    let component = match name.as_str() {
        "agent" => pid_file::Component::Agent,
        "server" => pid_file::Component::Server,
        _ => return Ok(false),
    };
    if !crate::service::maintenance::manager_invoked_for(component)
        || action != "start"
        || !args.iter().any(|arg| arg == "--foreground")
    {
        return Ok(false);
    }
    let home = paths::installation_home()?;
    let bytes = match fs::read(super::super::journal_path(&home)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let journal: Journal = serde_json::from_slice(&bytes)?;
    ensure!(
        journal.schema == MANAGED_SCHEMA && journal.home == home,
        "invalid managed activation scope"
    );
    let intent = intent(&journal)?;
    let role = intent
        .roles
        .iter()
        .find(|role| role.name == name && role.manager.is_some() && role.step == Step::StartIssued)
        .context("installer has no authorized managed start for this role")?;
    let manager = role
        .manager
        .as_ref()
        .context("missing manager registration proof")?;
    ensure!(
        manager.supports(component),
        "manager registration is bound to a different role"
    );
    let cli = std::env::current_exe()?;
    activation_executable(&journal, &cli)?;
    let expected: Vec<OsString> = [
        cli.as_os_str(),
        component.as_str().as_ref(),
        "start".as_ref(),
        "--config".as_ref(),
        role.recipe.config.as_os_str(),
        "--foreground".as_ref(),
        "--pid-file".as_ref(),
        role.state_path.as_ref(),
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    ensure!(
        args == expected,
        "managed command does not match its verified registration"
    );
    role.verify_config()?;
    role.validate_restart_state(&home)?;
    require_file_credential(component, &role.recipe)?;
    ensure!(
        std::env::var_os("HOME").is_some_and(|home| home == role.recipe.user_home.as_os_str())
            && path_fingerprint() == role.recipe.path_sha256,
        "managed service launch context changed"
    );
    verify_effective_context(component, &role.recipe)?;
    let attempt = role.attempt.context("missing manager activation attempt")?;
    let owner: &Original = intent
        .activator
        .as_ref()
        .context("missing installer activation owner")?;
    let channel = UnixStream::connect(rendezvous(attempt)?)
        .context("installer is not accepting managed activation")?;
    ensure!(
        peer_pid(&channel)? == owner.pid,
        "manager activation rendezvous belongs to another process"
    );
    LifecycleLock::require_manager_peer(owner.pid, &owner.boot, owner.start)?;
    let (pid, invocation) = manager.observe_manager().await?;
    ensure!(
        pid == Some(std::process::id()) && invocation != manager.invocation,
        "managed process is not the authorized service manager invocation"
    );
    channel.set_read_timeout(Some(Duration::from_secs(5)))?;
    let lock = LifecycleLock::receive_from_installer(&channel, attempt)?;
    let selection = selection(&role.recipe);
    let state = pid_file::StateFiles::explicit(role.state_path.clone());
    match component {
        pid_file::Component::Agent => {
            crate::commands::agent::start::run_with(
                selection, true, state, None, None, false, lock,
            )
            .await?;
        }
        pid_file::Component::Server => {
            crate::commands::server::start::run_with(selection, true, state, lock).await?;
        }
    }
    Ok(true)
}

fn verify_effective_context(component: pid_file::Component, recipe: &super::Recipe) -> Result<()> {
    let overridden = std::cell::Cell::new(false);
    let no_overrides = |key: &str| {
        overridden.set(overridden.get() || std::env::var_os(key).is_some());
        None
    };
    match component {
        pid_file::Component::Agent => {
            let mut config = load_agent(&selection(recipe), &None, &None)?.config;
            config.apply_env_overrides_from(no_overrides)?;
            ensure!(
                config.listen_address == recipe.listener
                    && Some(tmux_socket::resolve_socket_path(
                        config.tmux_socket_path.as_deref()
                    )) == recipe.socket,
                "managed Agent listener or tmux socket changed"
            );
        }
        pid_file::Component::Server => {
            let mut config = load_server(&selection(recipe))?.config;
            config.apply_env_overrides_from(no_overrides)?;
            ensure!(
                config.listen_address == recipe.listener,
                "managed Server listener changed"
            );
        }
    }
    ensure!(
        !overridden.get(),
        "managed service has unverified environment overrides"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rendezvous_socket_path_fits_the_native_unix_limit() {
        let directory = Path::new("/private/tmp/nession-test-runtime.abcdef-n5178-sc05/runtime");
        let path = rendezvous_path(directory, uuid::Uuid::nil());
        assert!(
            path.as_os_str().len() <= 103,
            "rendezvous path exceeds the 103-byte macOS Unix socket limit: {} bytes",
            path.as_os_str().len()
        );
        std::os::unix::net::SocketAddr::from_pathname(&path)
            .expect("rendezvous path must fit the native Unix socket limit");
    }
}
