//! Direct-daemon maintenance within the installer journal. Process discovery,
//! signalling and readiness remain with the lifecycle owner.
use super::{Journal, Phase, Recovery, TransactionFailure};
use crate::configuration::ConfigSelection;
use crate::lifecycle::{
    discovery::{self, Observation, Running},
    listener,
    lock::LifecycleLock,
    pid_file::{Component, ConfigRecord, ProcessIdentity, StateFiles},
    startup, terminate,
};
use crate::update::{
    download,
    progress::{CancelToken, Event, Phase as InstallPhase, Reporter},
    snapshot,
};
use anyhow::{bail, ensure, Context, Result};
use nession_common::paths;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use uuid::Uuid;

const SCHEMA: u32 = 4;
pub(super) const MANAGED_SCHEMA: u32 = 5;

pub(super) fn service_schema(schema: u64) -> bool {
    schema == u64::from(SCHEMA) || schema == u64::from(MANAGED_SCHEMA)
}
const ACTIVATION: &str = "NESSION_INSTALL_ACTIVATION";
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod managed;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod manager_peer;
use crate::service::maintenance::{require_supported_platform, Registration};

const ROLES: [Component; 2] = [Component::Server, Component::Agent];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Original {
    pid: u32,
    boot: String,
    start: u64,
}

impl Original {
    fn prove(identity: &ProcessIdentity) -> Result<Self> {
        let instance = identity
            .instance
            .as_ref()
            .context("missing native instance")?;
        Ok(Self {
            pid: identity.pid,
            boot: instance.boot.clone(),
            start: instance.start,
        })
    }

    fn matches(&self, identity: &ProcessIdentity) -> bool {
        identity.pid == self.pid
            && identity
                .instance
                .as_ref()
                .is_some_and(|instance| instance.boot == self.boot && instance.start == self.start)
    }
}

/// A narrow file-based launch proof, written by the daemon that actually
/// loaded the configuration. It carries no argv or environment credentials.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Recipe {
    identity: Original,
    home: PathBuf,
    user_home: PathBuf,
    config: PathBuf,
    config_sha256: String,
    listener: String,
    path_sha256: String,
    socket: Option<PathBuf>,
}

fn recipe_path(state: &str) -> PathBuf {
    PathBuf::from(format!("{state}.install-recipe.json"))
}

pub(crate) fn config_fingerprint(config: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::symlink_metadata(config).ok()?;
    let home = paths::installation_home().ok()?.canonicalize().ok()?;
    if !config.is_absolute()
        || !metadata.is_file()
        || config.canonicalize().ok()?.parent()? != home
        || metadata.mode() & 0o022 != 0
    {
        return None;
    }
    download::sha256_file(config).ok()
}

/// Best effort at normal daemon startup. Failure leaves the daemon running
/// with no eligible recipe, so replacement will refuse before signalling it.
pub(crate) fn record_recipe(
    identity: &ProcessIdentity,
    state: &str,
    config: &Path,
    fingerprint: Option<String>,
    address: &str,
    socket: Option<PathBuf>,
) {
    let result = (|| -> Result<()> {
        let runtime = paths::runtime_dir()?.canonicalize()?;
        ensure!(
            Path::new(state)
                .parent()
                .context("missing state parent")?
                .canonicalize()?
                == runtime,
            "restart recipe requires state in the installation runtime"
        );
        ensure!(
            valid_address(address),
            "restart recipe requires a fixed loopback listener"
        );
        let config_sha256 =
            fingerprint.context("launch did not prove a file-only configuration")?;
        ensure!(
            config_fingerprint(config).as_deref() == Some(&config_sha256),
            "configuration changed during startup"
        );
        if identity.kind == Component::Agent {
            ensure!(
                socket.as_deref().is_some_and(Path::is_absolute),
                "unproven tmux socket"
            );
        }
        let user_home = PathBuf::from(std::env::var_os("HOME").context("missing home")?);
        ensure!(user_home.is_absolute(), "relative user home");
        super::write_journal(
            &recipe_path(state),
            &Recipe {
                identity: Original::prove(identity)?,
                home: paths::installation_home()?.canonicalize()?,
                user_home,
                config: config.to_owned(),
                config_sha256,
                listener: address.to_owned(),
                path_sha256: path_fingerprint(),
                socket,
            },
        )
    })();
    if result.is_err() {
        tracing::debug!("daemon startup cannot provide an installer restart recipe");
    }
}

fn path_fingerprint() -> String {
    use sha2::{Digest, Sha256};
    let path = std::env::var_os("PATH").unwrap_or_default();
    format!("{:x}", Sha256::digest(path.as_encoded_bytes()))
}

fn valid_address(address: &str) -> bool {
    address
        .parse::<std::net::SocketAddr>()
        .is_ok_and(|address| address.ip().is_loopback() && address.port() != 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Step {
    Planned,
    StopIssued,
    Stopped,
    StartIssued,
    Serving,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Role {
    name: String,
    state_path: String,
    recipe: Recipe,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    manager: Option<Registration>,
    step: Step,
    attempt: Option<Uuid>,
}

impl Role {
    fn component(&self) -> Result<Component> {
        ROLES
            .into_iter()
            .find(|role| role.as_str() == self.name)
            .context("invalid journal role")
    }

    fn verify_config(&self) -> Result<()> {
        ensure!(
            config_fingerprint(&self.recipe.config).as_deref() == Some(&self.recipe.config_sha256),
            "the recorded {} configuration changed; recovery blocked",
            self.name
        );
        Ok(())
    }

    fn check_controller_path(&self) -> Result<()> {
        ensure!(
            self.manager.is_some() || self.recipe.path_sha256 == path_fingerprint(),
            "activation PATH does not match the recorded launch"
        );
        Ok(())
    }

    fn can_start_candidate(&self) -> bool {
        self.step == Step::Stopped && self.attempt.is_none()
    }

    fn validate_restart_state(&self, home: &Path) -> Result<()> {
        match self.component()? {
            Component::Agent => {
                for file in snapshot::AGENT_RESTART_PREIMAGES {
                    snapshot::owned_restart_preimage(home, file)?;
                }
                Ok(())
            }
            Component::Server => {
                let config = crate::configuration::load_server(&ConfigSelection {
                    path: self.recipe.config.clone(),
                    explicit: true,
                })?
                .config;
                snapshot::require_restart_database(home, Path::new(&config.db_path))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Mode {
    Quiescing,
    RestoringOld,
    CandidateMayWrite,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Intent {
    roles: Vec<Role>,
    mode: Mode,
    activator: Option<Original>,
}

fn observe(lock: &LifecycleLock, component: Component) -> Result<Option<Box<Running>>> {
    match discovery::observe_installation(lock, component)? {
        Observation::Stopped => Ok(None),
        Observation::Running(running) => Ok(Some(running)),
    }
}

async fn observe_role(lock: &LifecycleLock, role: &Role) -> Result<Option<Box<Running>>> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Some(manager) = &role.manager {
        return managed::observe(role, manager).await;
    }
    ensure!(
        role.manager.is_none(),
        "journal requires an unsupported service manager"
    );
    let component = role.component()?;
    #[cfg(target_os = "linux")]
    if component == Component::Server {
        managed::require_no_server_registration()?;
    }
    observe(lock, component)
}

async fn require_quiesced(lock: &LifecycleLock, journal: &Journal) -> Result<()> {
    for component in ROLES {
        let role = intent(journal)?
            .roles
            .iter()
            .find(|role| role.name == component.as_str());
        let running = match role {
            Some(role) => observe_role(lock, role).await?,
            None => observe(lock, component)?,
        };
        #[cfg(target_os = "linux")]
        if component == Component::Server && role.is_none() {
            managed::require_no_server_registration()?;
        }
        ensure!(
            running.is_none(),
            "{} began serving during maintenance",
            component.as_str()
        );
    }
    Ok(())
}

async fn plan_roles(lock: &LifecycleLock, layout: &crate::versions::Layout) -> Result<Vec<Role>> {
    let home = layout.home.canonicalize()?;
    let executable = layout.install_dir.join("nession").canonicalize()?;
    let mut roles = Vec::new();
    for component in ROLES {
        let running = observe(lock, component)?;
        #[cfg(target_os = "linux")]
        if component == Component::Server && running.as_ref().is_none_or(|role| !role.managed) {
            managed::require_no_server_registration()?;
        }
        let Some(running) = running else {
            continue;
        };
        if running.managed {
            require_supported_platform(component)?;
        }
        ensure!(
            running.recorded
                && running.identity.serving
                && running.identity.release_version.as_deref() == Some(&layout.current.to_string())
                && running.executable == executable,
            "{} has no verified Current restart recipe",
            component.as_str()
        );
        let path = recipe_path(&running.state_path);
        let recipe: Recipe = serde_json::from_slice(&fs::read(&path).with_context(|| {
            format!(
                "{} has no installer restart receipt; stop it explicitly before replacing Current",
                component.as_str()
            )
        })?)?;
        ensure!(
            recipe.identity.matches(&running.identity)
                && recipe.home == home
                && running.identity.config_source
                    == ConfigRecord::File(recipe.config.display().to_string())
                && valid_address(&recipe.listener)
                && (running.managed || recipe.path_sha256 == path_fingerprint()),
            "{} restart receipt does not match the observed instance",
            component.as_str()
        );
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let manager = if running.managed {
            Some(managed::plan(&running, &recipe, &executable).await?)
        } else {
            None
        };
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let manager = None;
        let role = Role {
            name: component.as_str().into(),
            state_path: running.state_path.clone(),
            recipe,
            manager,
            step: Step::Planned,
            attempt: None,
        };
        role.verify_config()?;
        role.validate_restart_state(&home)?;
        roles.push(role);
    }
    Ok(roles)
}

fn intent(journal: &Journal) -> Result<&Intent> {
    journal.services.as_ref().context("missing service intent")
}

fn intent_mut(journal: &mut Journal) -> Result<&mut Intent> {
    journal.services.as_mut().context("missing service intent")
}

fn role_at(journal: &Journal, index: usize) -> Result<&Role> {
    intent(journal)?
        .roles
        .get(index)
        .context("missing service role")
}

fn role_at_mut(journal: &mut Journal, index: usize) -> Result<&mut Role> {
    intent_mut(journal)?
        .roles
        .get_mut(index)
        .context("missing service role")
}

fn consent(roles: &[Role]) -> Result<String> {
    use sha2::{Digest, Sha256};
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(roles)?)))
}

pub(crate) async fn preview(
    lock: &LifecycleLock,
    layout: &crate::versions::Layout,
) -> Result<(String, Vec<String>)> {
    let roles = plan_roles(lock, layout).await?;
    Ok((
        consent(&roles)?,
        roles.into_iter().map(|role| role.name).collect(),
    ))
}

#[allow(clippy::too_many_arguments)]
pub(in crate::update) async fn replace(
    lock: &LifecycleLock,
    layout: &crate::versions::Layout,
    target: &semver::Version,
    archive: &Path,
    staged: &Path,
    no_restart: bool,
    approved: Option<&str>,
    cancel: &CancelToken,
    reporter: &Reporter,
) -> Result<PathBuf> {
    let path = super::journal_path(&layout.home);
    if path.try_exists().context(InstallPhase::Recovery)? {
        return Err(anyhow::anyhow!("an install journal is already pending"))
            .context(TransactionFailure::RecoveryBlocked)
            .context(InstallPhase::Recovery);
    }
    if no_restart {
        #[cfg(target_os = "linux")]
        managed::require_no_server_registration().context(InstallPhase::Preflight)?;
        discovery::require_stopped(lock)
            .context("--no-restart forbids stopping a daemon")
            .context(InstallPhase::Preflight)?;
        return super::replace_current(
            &layout.home,
            &layout.install_dir,
            &layout.current,
            target,
            archive,
            staged,
        );
    }
    let roles = async {
        let roles = plan_roles(lock, layout).await?;
        if let Some(approved) = approved {
            ensure!(
                consent(&roles)? == approved,
                "running service topology changed after consent; retry the upgrade"
            );
        }
        for role in &roles {
            let running = observe_role(lock, role)
                .await?
                .context("planned daemon exited during preflight")?;
            ensure!(
                role.recipe.identity.matches(&running.identity),
                "planned daemon instance changed"
            );
            listener::require_owned(&role.recipe.listener, &running).await?;
        }
        cancel.check(InstallPhase::Preflight)?;
        Ok::<_, anyhow::Error>(roles)
    }
    .await
    .context(InstallPhase::Preflight)?;
    if roles.is_empty() {
        return super::replace_current(
            &layout.home,
            &layout.install_dir,
            &layout.current,
            target,
            archive,
            staged,
        );
    }
    println!(
        "Installer will briefly stop and restart: {}",
        roles
            .iter()
            .map(|role| role.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );
    let (mut journal, _) = super::prepare_replacement(
        &layout.home,
        &layout.install_dir,
        &layout.current,
        target,
        archive,
        staged,
    )
    .context(InstallPhase::Preflight)?;
    let managed = roles.iter().any(|role| role.manager.is_some());
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    for role in roles.iter().filter(|role| role.manager.is_some()) {
        let component = role.component().context(InstallPhase::Preflight)?;
        crate::update::handoff::require_manager_maintenance(
            &layout.install_dir.join("nession"),
            &layout.current,
            component,
        )
        .context(InstallPhase::Preflight)?;
        crate::update::handoff::require_manager_maintenance(
            &staged.join("nession"),
            target,
            component,
        )
        .context(InstallPhase::Preflight)?;
    }
    journal.schema = if managed { MANAGED_SCHEMA } else { SCHEMA };
    journal.services = Some(Intent {
        roles,
        mode: Mode::Quiescing,
        activator: None,
    });
    super::write_journal(&path, &journal).context(InstallPhase::Preflight)?;

    let result: Result<PathBuf> = async {
        reporter.emit(Event::PhaseStarted {
            phase: InstallPhase::StopServices,
        });
        async {
            for index in (0..intent(&journal)?.roles.len()).rev() {
                cancel.check(InstallPhase::StopServices)?;
                let role = role_at(&journal, index)?;
                role.verify_config()?;
                role.validate_restart_state(&journal.home)?;
                let running = observe_role(lock, role)
                    .await?
                    .context("planned daemon exited before stop")?;
                ensure!(
                    role.recipe.identity.matches(&running.identity)
                        && running.managed == role.manager.is_some()
                        && running.state_path == role.state_path,
                    "planned daemon instance, supervisor, or state path changed before stop"
                );
                role_at_mut(&mut journal, index)?.step = Step::StopIssued;
                super::write_journal(&path, &journal)?;
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                if let Some(manager) = &role_at(&journal, index)?.manager {
                    managed::stop(role_at(&journal, index)?, manager, &running).await?;
                } else {
                    terminate::stop_instance(lock, &running).await?;
                }
                #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                terminate::stop_instance(lock, &running).await?;
                listener::wait_released(&role_at(&journal, index)?.recipe.listener).await?;
                role_at_mut(&mut journal, index)?.step = Step::Stopped;
                super::write_journal(&path, &journal)?;
                super::inject(
                    super::fault_plan_from_env(),
                    super::FaultPoint::ServiceStopped,
                )?;
            }
            require_quiesced(lock, &journal).await?;
            for role in &intent(&journal)?.roles {
                role.validate_restart_state(&journal.home)?;
            }
            Ok::<_, anyhow::Error>(())
        }
        .await
        .context(InstallPhase::StopServices)?;
        reporter.emit(Event::PhaseStarted {
            phase: InstallPhase::Snapshot,
        });
        let snapshot = snapshot::plan(&layout.home).context(InstallPhase::Snapshot)?;
        require_quiesced(lock, &journal)
            .await
            .context(InstallPhase::Snapshot)?;
        super::apply(
            &path,
            &mut journal,
            staged,
            &snapshot,
            super::fault_plan_from_env(),
        )?;
        validate_service_preimages(&journal).context(InstallPhase::Validate)?;
        cancel
            .check(InstallPhase::Publish)
            .context(InstallPhase::Publish)?;
        // Durable high-water mark: the next launch may write installation data.
        // From here recovery must never downgrade or restore data preimages.
        intent_mut(&mut journal)?.mode = Mode::CandidateMayWrite;
        super::write_journal(&path, &journal).context(InstallPhase::Publish)?;
        reporter.emit(Event::PhaseStarted {
            phase: InstallPhase::StartServices,
        });
        restore_roles(lock, &path, &mut journal, Mode::CandidateMayWrite)
            .await
            .context(InstallPhase::StartServices)?;
        verify_candidate(lock, &journal, false)
            .await
            .context(InstallPhase::Validate)?;
        finish(&path).context(InstallPhase::Commit)?;
        Ok(archive.to_path_buf())
    }
    .await;
    match result {
        Ok(archive) => Ok(archive),
        Err(error) if intent(&journal)?.mode == Mode::Quiescing => {
            match recover_services(lock, &path, &mut journal).await {
                Ok(_) => Err(error.context(TransactionFailure::RolledBack)),
                Err(recovery) => Err(error.context(format!("service restore failed: {recovery:#}")).context(TransactionFailure::RecoveryBlocked)),
            }
        }
        Err(error) => Err(error.context("candidate may have written durable state; the preserved journal is required for recovery")
            .context(TransactionFailure::RecoveryBlocked)),
    }
}

fn validate_service_preimages(journal: &Journal) -> Result<()> {
    let manifest = snapshot::read_manifest(&journal.archive_dir)
        .context("missing rollback archive manifest")?;
    ensure!(
        manifest.release == journal.from && manifest.binaries == journal.old_digests,
        "rollback archive does not match the journal"
    );
    for role in &intent(journal)?.roles {
        role.validate_restart_state(&journal.home)?;
        match role.component()? {
            Component::Agent => {
                for file in snapshot::AGENT_RESTART_PREIMAGES {
                    ensure!(
                        !snapshot::owned_restart_preimage(&journal.home, file)?
                            || manifest.state.contains_key(file),
                        "required Agent identity or credential preimage was not captured"
                    );
                }
            }
            Component::Server => ensure!(
                manifest.state.contains_key(snapshot::SERVER_DATABASE),
                "required Server database preimage was not captured"
            ),
        }
    }
    Ok(())
}

fn finish(path: &Path) -> Result<()> {
    fs::remove_file(path)?;
    if let Some(parent) = path.parent() {
        super::sync_directory(parent);
    }
    Ok(())
}

pub(in crate::update) async fn recover_pending(
    lock: &LifecycleLock,
    home: &Path,
    install_dir: &Path,
    no_restart: bool,
) -> Result<Option<Recovery>> {
    let path = super::journal_path(home);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let raw: serde_json::Value = serde_json::from_slice(&bytes)?;
    if !raw
        .get("schema")
        .and_then(serde_json::Value::as_u64)
        .is_some_and(service_schema)
    {
        return Ok(None);
    }
    if no_restart {
        return Err(anyhow::anyhow!(
            "a service transaction is pending; complete recovery without --no-restart"
        ))
        .context(TransactionFailure::RecoveryBlocked);
    }
    let mut journal: Journal =
        serde_json::from_value(raw).context(TransactionFailure::RecoveryBlocked)?;
    validate_scope(&journal, home, install_dir).context(TransactionFailure::RecoveryBlocked)?;
    recover_services(lock, &path, &mut journal)
        .await
        .map(Some)
        .context(TransactionFailure::RecoveryBlocked)
}

fn validate_scope(journal: &Journal, home: &Path, install_dir: &Path) -> Result<()> {
    let from = semver::Version::parse(&journal.from)?;
    let to = semver::Version::parse(&journal.to)?;
    ensure!(
        to > from && journal.home == home && journal.install_dir == install_dir,
        "service journal is anchored to a different installation or release"
    );
    ensure!(
        journal.archive_dir == home.join("versions").join(from.to_string())
            && journal.staging_dir
                == home.join("versions").join(format!(
                    "{}{from}-{}",
                    super::STAGING_PREFIX,
                    journal.pid
                )),
        "service journal contains inconsistent archive paths"
    );
    let runtime = paths::runtime_dir()?.canonicalize()?;
    let roles = &intent(journal)?.roles;
    ensure!(
        (journal.schema == MANAGED_SCHEMA) == roles.iter().any(|role| role.manager.is_some()),
        "service journal schema does not match its manager intent"
    );
    ensure!(!roles.is_empty() && roles.len() <= ROLES.len() &&
        roles.windows(2).all(|pair| matches!(pair, [server, agent] if server.name == "server" && agent.name == "agent")),
        "service journal has an invalid role inventory");
    for role in roles {
        let component = role.component()?;
        ensure!(
            role.manager
                .as_ref()
                .is_none_or(|manager| manager.supports(component)),
            "service journal has an unsupported supervisor or mismatched role"
        );
        ensure!(
            role.recipe.home == home.canonicalize()?
                && Path::new(&role.state_path)
                    .parent()
                    .and_then(|dir| dir.canonicalize().ok())
                    .as_ref()
                    == Some(&runtime),
            "service journal has an out-of-scope restart path"
        );
    }
    Ok(())
}

async fn recover_services(
    lock: &LifecycleLock,
    path: &Path,
    journal: &mut Journal,
) -> Result<Recovery> {
    if intent(journal)?.mode == Mode::CandidateMayWrite {
        // Check every role before starting any previously unattempted role.
        // A missing process after StartIssued may already have written state.
        verify_candidate(lock, journal, true).await?;
        restore_roles(lock, path, journal, Mode::CandidateMayWrite).await?;
        verify_candidate(lock, journal, false).await?;
        finish(path)?;
        return Ok(Recovery::Completed {
            from: journal.from.clone(),
            to: journal.to.clone(),
        });
    }
    if intent(journal)?.mode == Mode::Quiescing {
        // No daemon activation was authorized. Reconcile partial stops before
        // touching files and use the existing digest-checked binary rollback.
        for role in &intent(journal)?.roles {
            if let Some(running) = observe_role(lock, role).await? {
                ensure!(
                    running.managed == role.manager.is_some()
                        && role.recipe.identity.matches(&running.identity),
                    "unexpected writer during service rollback"
                );
                ensure!(
                    journal.phase == Phase::Staging,
                    "writer appeared during binary publication"
                );
            }
        }
        if journal.phase == Phase::Staging {
            super::remove_dir_if_exists(&journal.staging_dir)?;
        } else {
            require_quiesced(lock, journal).await?;
            super::rollback(journal)?;
        }
        intent_mut(journal)?.mode = Mode::RestoringOld;
        super::write_journal(path, journal)?;
    }
    ensure!(
        super::rollback_already_complete(journal)?,
        "installed binaries or configuration do not match the old release preimages"
    );
    restore_roles(lock, path, journal, Mode::RestoringOld).await?;
    finish(path)?;
    Ok(Recovery::RolledBack {
        from: journal.from.clone(),
        to: journal.to.clone(),
    })
}

fn ready(role: &Role, running: &Running, version: &str) -> bool {
    running.managed == role.manager.is_some()
        && running.recorded
        && running.identity.serving
        && running.identity.release_version.as_deref() == Some(version)
        && role.attempt.is_some()
        && running.identity.attempt == role.attempt
        && running.state_path == role.state_path
}

async fn verify_candidate(
    lock: &LifecycleLock,
    journal: &Journal,
    allow_unattempted: bool,
) -> Result<()> {
    super::verify_config_preimages(journal)?;
    ensure!(
        super::all_installed_match_new(journal)?,
        "candidate binaries changed"
    );
    validate_service_preimages(journal)?;
    for component in ROLES {
        let expected = intent(journal)?
            .roles
            .iter()
            .find(|role| role.name == component.as_str());
        if let Some(role) = expected {
            role.verify_config()?;
        }
        let running = match expected {
            Some(role) => observe_role(lock, role).await?,
            None => observe(lock, component)?,
        };
        match (expected, running) {
            (None, None) => {}
            (Some(role), Some(running)) if ready(role, &running, &journal.to) => {
                listener::require_owned(&role.recipe.listener, &running).await?;
            }
            (Some(role), None) if allow_unattempted && role.can_start_candidate() => {
                role.check_controller_path()?;
                listener::check(&role.recipe.listener, None).await?;
            }
            _ => bail!(
                "{} has no verified candidate readiness; candidate data and journal retained",
                component.as_str()
            ),
        }
    }
    Ok(())
}

async fn restore_roles(
    lock: &LifecycleLock,
    path: &Path,
    journal: &mut Journal,
    mode: Mode,
) -> Result<()> {
    for index in 0..intent(journal)?.roles.len() {
        let role = role_at(journal, index)?;
        role.verify_config()?;
        role.validate_restart_state(&journal.home)?;
        role.check_controller_path()?;
        let version = if mode == Mode::RestoringOld {
            journal.from.clone()
        } else {
            journal.to.clone()
        };
        if let Some(running) = observe_role(lock, role).await? {
            ensure!(
                ready(role, &running, &version)
                    || (mode == Mode::RestoringOld
                        && running.managed == role.manager.is_some()
                        && running.identity.serving
                        && role.recipe.identity.matches(&running.identity)),
                "unexpected {} instance during activation",
                role.name
            );
            listener::require_owned(&role.recipe.listener, &running).await?;
            continue;
        }
        ensure!(
            (mode == Mode::RestoringOld && (role.manager.is_none() || role.attempt.is_none()))
                || role.can_start_candidate(),
            "{} has a previous candidate start intent without verified readiness; recovery blocked",
            role.name
        );
        listener::check(&role.recipe.listener, None).await?;
        let marker = startup::ReadyMarker::beside_state_file(&role.state_path);
        let parent = ProcessIdentity::of_current_process(Component::Server)?;
        intent_mut(journal)?.activator = Some(Original::prove(&parent)?);
        let role = role_at_mut(journal, index)?;
        role.step = Step::StartIssued;
        role.attempt = Some(marker.attempt());
        super::write_journal(path, journal)?;
        if mode == Mode::CandidateMayWrite {
            super::inject(
                super::fault_plan_from_env(),
                super::FaultPoint::ServiceStartIssued,
            )?;
        }
        let role = role_at(journal, index)?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(manager) = &role.manager {
            managed::activate(lock, journal, role, manager, &version).await?;
        } else {
            activate(lock, journal, role, &marker, &version).await?;
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        activate(lock, journal, role, &marker, &version).await?;
        role_at_mut(journal, index)?.step = Step::Serving;
        super::write_journal(path, journal)?;
        if mode == Mode::CandidateMayWrite {
            super::inject(
                super::fault_plan_from_env(),
                super::FaultPoint::ServiceReady,
            )?;
        }
    }
    Ok(())
}

async fn activate(
    lock: &LifecycleLock,
    journal: &Journal,
    role: &Role,
    marker: &startup::ReadyMarker,
    version: &str,
) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let cli = journal.install_dir.join("nession");
    let digest = if intent(journal)?.mode == Mode::RestoringOld {
        &journal.old_digests
    } else {
        &journal.new_digests
    };
    ensure!(
        digest.get("nession") == Some(&download::sha256_file(&cli)?),
        "activation binary digest changed"
    );
    let mut command = Command::new(cli); // not-tmux: activate the selected Nession role
    command
        .env_clear()
        .args([role.name.as_str(), "start", "--foreground"])
        .arg("--config")
        .arg(&role.recipe.config)
        .args(["--pid-file", &role.state_path])
        .env("HOME", &role.recipe.user_home)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env(paths::NESSION_HOME_ENV, &journal.home)
        .env(paths::NESSION_RUNTIME_DIR_ENV, paths::runtime_dir()?)
        .env(
            crate::versions::NESSION_INSTALL_DIR_ENV,
            &journal.install_dir,
        )
        .env("NESSION_NO_UPDATE_CHECK", "1")
        .env(ACTIVATION, marker.attempt().to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    if let Some(socket) = &role.recipe.socket {
        command.env(nession_common::tmux_socket::NESSION_TMUX_SOCKET_ENV, socket);
    }
    // SAFETY: this closure only detaches our newly forked child.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    marker.arm(&mut command);
    lock.handoff(&mut command);
    let mut child = command.spawn()?;
    let _stderr = startup::capture_child_stderr(&mut child);
    if !matches!(
        startup::wait_for_ready(&mut child, marker, startup::STARTUP_TIMEOUT).await,
        startup::Startup::Serving
    ) {
        startup::terminate(&mut child);
        marker.cleanup(&role.state_path, child.id());
        bail!("{} did not reach local readiness", role.name);
    }
    marker.startup_identity(&role.state_path, child.id())?;
    let running = observe(lock, role.component()?)?.context("daemon exited after readiness")?;
    ensure!(
        ready(role, &running, version),
        "{} readiness or installation ownership changed",
        role.name
    );
    listener::require_owned(&role.recipe.listener, &running).await?;
    Ok(())
}

/// Entry point for the installer-owned startup child. The normal CLI startup
/// path keeps its pending-journal barrier.
pub async fn activate_service_child(args: &[OsString]) -> Result<bool> {
    let Some(nonce) = std::env::var_os(ACTIVATION) else {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        return managed::try_activate(args).await;
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        return Ok(false);
    };
    let lock = LifecycleLock::for_install_activation()?;
    let home = paths::installation_home()?;
    let journal: Journal = serde_json::from_slice(&fs::read(super::journal_path(&home))?)?;
    ensure!(
        service_schema(u64::from(journal.schema)) && journal.home == home,
        "invalid service activation scope"
    );
    let attempt = Uuid::parse_str(nonce.to_str().context("invalid activation attempt")?)?;
    let owner = intent(&journal)?
        .activator
        .as_ref()
        .context("missing activation owner")?;
    lock.require_activation_parent(owner.pid, &owner.boot, owner.start)?;
    let role = intent(&journal)?
        .roles
        .iter()
        .find(|role| role.step == Step::StartIssued && role.attempt == Some(attempt))
        .context("activation attempt is not authorized by the journal")?;
    ensure!(
        role.manager.is_none(),
        "a managed role must be started by its service manager"
    );
    ensure!(
        crate::versions::lifecycle_command(args)
            .as_ref()
            .is_some_and(|(name, action)| name == &role.name && action == "start")
            && args.iter().any(|arg| arg == "--foreground"),
        "wrong activation role"
    );
    ensure!(
        std::env::current_exe()?.canonicalize()?
            == journal.install_dir.join("nession").canonicalize()?,
        "wrong activation executable"
    );
    let mode = intent(&journal)?.mode;
    ensure!(
        mode != Mode::Quiescing,
        "activation is not authorized while quiescing"
    );
    let digests = if mode == Mode::RestoringOld {
        &journal.old_digests
    } else {
        &journal.new_digests
    };
    ensure!(
        digests.get("nession") == Some(&download::sha256_file(&std::env::current_exe()?)?),
        "activation digest changed"
    );
    ensure!(
        startup::attempt_id(&lock)? == attempt,
        "startup marker does not match activation"
    );
    role.verify_config()?;
    role.validate_restart_state(&home)?;
    let selection = ConfigSelection {
        path: role.recipe.config.clone(),
        explicit: true,
    };
    let state = StateFiles::explicit(role.state_path.clone());
    match role.component()? {
        Component::Agent => {
            ensure!(
                matches!(
                    crate::service::guard_agent_lifecycle(
                        crate::service::AgentLifecycleAction::Start,
                        &state
                    )?,
                    crate::service::AgentLifecycleGuard::Proceed
                ),
                "agent is now supervisor-owned"
            );
            crate::commands::agent::start::run_with(
                selection, true, state, None, None, false, lock,
            )
            .await?;
        }
        Component::Server => {
            crate::commands::server::start::run_with(selection, true, state, lock).await?
        }
    }
    Ok(true)
}
