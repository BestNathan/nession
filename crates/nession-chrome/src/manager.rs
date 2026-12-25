//! Agent-local durable identities and live generation ownership.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use nession_common::extension::ExtensionContext;
use tokio::sync::{Mutex, OwnedMutexGuard};
use uuid::Uuid;

use crate::adapter::ExternalCommandBridge;
use crate::auth::{
    AuthDecideParams, AuthRequestOutcome, AuthRequestParams, ChromeAuthStore,
    ExternalRemoteControlCapabilities,
};
use crate::control::InstanceControlHub;
use crate::model::{
    supported_operations_for, validate_display_name, ChromeAuthAuditEntry, ChromeAuthDecision,
    ChromeAuthRequestView, ChromeAuthScope, ChromeConnectionState as Connection, ChromeDiagnostics,
    ChromeEventKind, ChromeInstanceView, ChromeLifecycleState as Lifecycle, ChromeMode,
    ChromeOriginPolicyView, ChromeOutcomeCode as Code, ChromeOwnership, ChromePersistence,
    ChromeRemoteControlView, ChromeRemoteReadiness, ChromeRuntimeAvailability, ChromeSharedTab,
    ChromeTabAccess, ChromeTabHandle, ChromeTabOwnership,
};
use crate::probe::Browser;
use crate::process::{pid_absent, HandshakeFailure, Process, HANDSHAKE};
use crate::storage::{Launch, Record, Source, Storage, LIMIT};

/// Distinct startup failure categories for managed Chrome launches (#5563).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupFailureKind {
    SpawnFailed,
    PidMarkFailed,
    PipeEof,
    EarlyExit,
    HandshakeTimeout,
    InvalidResponse,
}

impl StartupFailureKind {
    pub const fn as_error_code(self) -> &'static str {
        match self {
            Self::SpawnFailed => "chrome_spawn_failed",
            Self::PidMarkFailed => "chrome_pid_mark_failed",
            Self::PipeEof => "chrome_handshake_pipe_eof",
            Self::EarlyExit => "chrome_process_exited_early",
            Self::HandshakeTimeout => "chrome_handshake_timeout",
            Self::InvalidResponse => "chrome_handshake_invalid_response",
        }
    }

    pub const fn as_label(self) -> &'static str {
        match self {
            Self::SpawnFailed => "spawn_failed",
            Self::PidMarkFailed => "pid_mark_failed",
            Self::PipeEof => "pipe_eof",
            Self::EarlyExit => "early_exit",
            Self::HandshakeTimeout => "handshake_timeout",
            Self::InvalidResponse => "invalid_response",
        }
    }
}

/// Structured per-attempt startup timings and failure diagnostics (#5563).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupReport {
    pub chrome_id: Uuid,
    pub instance_id: Uuid,
    pub mode: ChromeMode,
    pub pid: Option<u32>,
    pub spawn_ms: u64,
    pub pid_mark_ms: Option<u64>,
    pub first_cdp_ms: Option<u64>,
    pub rollback_ms: Option<u64>,
    pub failure_kind: Option<StartupFailureKind>,
    pub exit_code: Option<i32>,
    pub exit_signal: Option<i32>,
    pub stderr_tail: Option<String>,
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

const fn mode_label(mode: ChromeMode) -> &'static str {
    match mode {
        ChromeMode::Headful => "headful",
        ChromeMode::Headless => "headless",
        ChromeMode::Unknown => "unknown",
    }
}

type EntryRef = Arc<Mutex<Entry>>;
type Result<T> = std::result::Result<T, Fault>;
const MAX_SHARED_TABS: usize = 32;

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct Fault {
    pub code: Code,
    pub message: &'static str,
}

impl Fault {
    pub fn new(code: Code, message: &'static str) -> Self {
        Self { code, message }
    }
}

impl From<io::Error> for Fault {
    fn from(_: io::Error) -> Self {
        Self::new(Code::Unavailable, "chrome_storage_or_process_unavailable")
    }
}

/// A connection's authority, minted by the registry after local authentication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    agent_id: String,
    pub chrome_id: Uuid,
    pub instance_id: Uuid,
}

/// An authorized grant observed at the external adapter. Its private key is
/// mapped to a fresh public handle within the attachment's generation.
#[derive(Debug)]
pub struct AuthorizedTab {
    pub local_id: Uuid,
    pub origin: String,
    pub access: ChromeTabAccess,
    pub ownership: ChromeTabOwnership,
}

pub(crate) struct Entry {
    pub(crate) record: Record,
    pub(crate) process: Option<Process>,
    pub(crate) launch: Option<Launch>,
    pub(crate) attachment: Option<Attachment>,
    pub(crate) external_bridge: Option<Arc<dyn ExternalCommandBridge>>,
    pub(crate) external_caps: ExternalRemoteControlCapabilities,
    pub(crate) owned_expiries: HashMap<Uuid, i64>,
    pub(crate) tabs: HashMap<Uuid, ChromeSharedTab>,
    pub(crate) control: InstanceControlHub,
    pub(crate) error: Option<&'static str>,
    pub(crate) last_startup: Option<StartupReport>,
    pub(crate) deleted: bool,
}

#[derive(Default)]
struct Registry {
    entries: BTreeMap<Uuid, EntryRef>,
    external: HashMap<Uuid, Uuid>,
    shutting_down: bool,
}

pub struct ChromeManager {
    agent_id: String,
    context: ExtensionContext,
    browser: Browser,
    storage: Storage,
    pub(crate) auth: Arc<Mutex<ChromeAuthStore>>,
    registry: Mutex<Registry>,
    handshake_timeout: Duration,
    #[cfg(test)]
    fail_pid_mark: bool,
}

impl Entry {
    fn new(record: Record, launch: Option<Launch>) -> Self {
        Self {
            record,
            process: None,
            launch,
            attachment: None,
            external_bridge: None,
            external_caps: ExternalRemoteControlCapabilities::default(),
            owned_expiries: HashMap::new(),
            tabs: HashMap::new(),
            control: InstanceControlHub::default(),
            error: None,
            last_startup: None,
            deleted: false,
        }
    }

    pub(crate) fn remote_readiness(&self) -> ChromeRemoteReadiness {
        self.external_caps
            .readiness(self.attachment.is_some(), true)
    }

    pub(crate) fn generation(&self) -> Option<Uuid> {
        self.attachment
            .as_ref()
            .map(|attachment| attachment.instance_id)
            .or_else(|| self.launch.as_ref().map(|launch| launch.generation))
    }

    pub(crate) fn check(&self, expected: Option<&str>) -> Result<()> {
        if self.deleted {
            return Err(Fault::new(Code::NotFound, "chrome_instance_not_found"));
        }
        if expected != self.generation().map(|id| id.to_string()).as_deref() {
            return Err(Fault::new(
                Code::Stale,
                "chrome_instance_generation_changed",
            ));
        }
        Ok(())
    }

    fn view(&self, browser: &Browser) -> ChromeInstanceView {
        let (ownership, mode, persistence, transport) = match self.record.source {
            Source::External { .. } => (
                ChromeOwnership::External,
                ChromeMode::Unknown,
                ChromePersistence::External,
                crate::model::ChromeTransport::Extension,
            ),
            Source::Managed { mode, persistence } => (
                ChromeOwnership::Managed,
                mode,
                persistence,
                crate::model::ChromeTransport::Cdp,
            ),
        };
        let (lifecycle, connection) =
            if self.error.is_some() || (self.launch.is_some() && self.process.is_none()) {
                (Lifecycle::Error, Connection::Unavailable)
            } else if self.process.is_some() || self.attachment.is_some() {
                (Lifecycle::Running, Connection::Connected)
            } else {
                (Lifecycle::Stopped, Connection::Offline)
            };
        let mut shared_tabs: Vec<_> = self.tabs.values().cloned().collect();
        shared_tabs.sort_unstable_by(|a, b| a.handle.tab_id.cmp(&b.handle.tab_id));
        let diagnostics = if let Some(launch) = &self.launch {
            ChromeDiagnostics {
                pid: launch.pid,
                started_at_ms: Some(launch.started_at_ms),
                executable_version: browser.availability.executable_version.clone(),
                sandbox_enabled: self.process.is_some(),
                last_error: self.error.map(str::to_owned).or_else(|| {
                    self.process
                        .is_none()
                        .then(|| "chrome_previous_launch_unverified".into())
                }),
            }
        } else {
            ChromeDiagnostics {
                last_error: self.error.map(str::to_owned),
                ..ChromeDiagnostics::default()
            }
        };
        ChromeInstanceView {
            agent_id: self.record.agent_id.clone(),
            chrome_id: self.record.id.to_string(),
            instance_id: self.generation().map(|id| id.to_string()),
            display_name: self.record.name.clone(),
            ownership,
            mode,
            transport,
            persistence,
            lifecycle,
            connection,
            supported_operations: supported_operations_for(
                ownership,
                persistence,
                lifecycle,
                connection,
            ),
            shared_tabs,
            diagnostics,
            remote_control: (ownership == ChromeOwnership::External).then(|| {
                let owned_tab_count = u32::try_from(
                    self.tabs
                        .values()
                        .filter(|t| t.tab_ownership == ChromeTabOwnership::Owned)
                        .count(),
                )
                .unwrap_or(u32::MAX);
                ChromeRemoteControlView {
                    supported: self.external_caps.supported,
                    opt_in_enabled: self.external_caps.opt_in_enabled,
                    chrome_permissions_ready: self.external_caps.chrome_permissions_ready,
                    default_profile: self.external_caps.default_profile,
                    readiness: self.remote_readiness(),
                    policy_revision: 0,
                    active_policy_count: 0,
                    pending_request_count: 0,
                    owned_tab_count,
                }
            }),
        }
    }
}

impl ChromeManager {
    pub async fn open(
        agent_id: String,
        context: ExtensionContext,
        executable: Option<&Path>,
    ) -> io::Result<Arc<Self>> {
        let storage = Storage::open(&context)?;
        let auth = Arc::new(Mutex::new(ChromeAuthStore::open(&context, &agent_id)?));
        let mut registry = Registry::default();
        for record in storage.records(&agent_id)? {
            let id = record.id;
            let launch = storage.launch(id)?;
            if let Source::External { profile_id } = record.source {
                if profile_id.is_nil()
                    || launch.is_some()
                    || registry.external.insert(profile_id, id).is_some()
                {
                    return Err(io::Error::from(io::ErrorKind::InvalidData));
                }
            }
            registry
                .entries
                .insert(id, Arc::new(Mutex::new(Entry::new(record, launch))));
        }
        Ok(Arc::new(Self {
            agent_id,
            context,
            browser: Browser::probe(executable).await,
            storage,
            auth,
            registry: Mutex::new(registry),
            handshake_timeout: HANDSHAKE,
            #[cfg(test)]
            fail_pid_mark: false,
        }))
    }

    #[cfg(test)]
    async fn open_with_test_overrides(
        agent_id: String,
        context: ExtensionContext,
        executable: Option<&Path>,
        headful_supported: Option<bool>,
        handshake_timeout: Duration,
        fail_pid_mark: bool,
    ) -> io::Result<Arc<Self>> {
        let storage = Storage::open(&context)?;
        let auth = Arc::new(Mutex::new(ChromeAuthStore::open(&context, &agent_id)?));
        let mut browser = Browser::probe(executable).await;
        if let Some(supported) = headful_supported {
            browser.availability.headful_supported = supported;
        }
        Ok(Arc::new(Self {
            agent_id,
            context,
            browser,
            storage,
            auth,
            registry: Mutex::new(Registry::default()),
            handshake_timeout,
            fail_pid_mark,
        }))
    }

    /// Read-only structured startup report from the most recent managed launch
    /// attempt for this instance (#5563).
    pub async fn last_startup_report(&self, id: &str) -> Result<Option<StartupReport>> {
        let entry = self.lookup(id).await?.lock_owned().await;
        if entry.deleted {
            return Err(Fault::new(Code::NotFound, "chrome_instance_not_found"));
        }
        Ok(entry.last_startup.clone())
    }

    pub fn context(&self) -> &ExtensionContext {
        &self.context
    }

    pub fn agent_id(&self) -> &str {
        &self.agent_id
    }

    pub fn check_agent(&self, expected: Option<&str>) -> Result<()> {
        if expected.is_some_and(|id| id != self.agent_id) {
            return Err(Fault::new(Code::NotFound, "chrome_agent_scope_mismatch"));
        }
        Ok(())
    }

    pub fn availability(&self) -> ChromeRuntimeAvailability {
        self.browser.availability.clone()
    }

    pub(crate) async fn lookup(&self, id: &str) -> Result<EntryRef> {
        let id = Uuid::parse_str(id)
            .map_err(|_| Fault::new(Code::InvalidRequest, "invalid_chrome_id"))?;
        self.registry
            .lock()
            .await
            .entries
            .get(&id)
            .cloned()
            .ok_or_else(|| Fault::new(Code::NotFound, "chrome_instance_not_found"))
    }

    fn finish_launch(&self, entry: &mut Entry) -> Result<()> {
        let chrome_id = entry.record.id.to_string();
        let instance_id = entry
            .generation()
            .map(|id| id.to_string())
            .unwrap_or_default();
        entry
            .control
            .clear("instance_stopped", &chrome_id, &instance_id);
        if matches!(
            entry.record.source,
            Source::Managed {
                persistence: ChromePersistence::Ephemeral,
                ..
            }
        ) {
            self.storage.clear_profile(entry.record.id)?;
        }
        self.storage.clear_launch(entry.record.id)?;
        entry.launch = None;
        Ok(())
    }

    pub(crate) fn refresh(&self, entry: &mut Entry) -> Result<()> {
        if let Some(process) = &mut entry.process {
            if process.exited()? {
                entry.process = None;
                entry.error = Some("chrome_process_exited");
                self.finish_launch(entry)?;
            }
        } else if entry
            .launch
            .as_ref()
            .and_then(|launch| launch.pid)
            .is_some_and(pid_absent)
        {
            self.finish_launch(entry)?;
        }
        Ok(())
    }

    pub async fn list(&self) -> Vec<ChromeInstanceView> {
        let entries: Vec<_> = self
            .registry
            .lock()
            .await
            .entries
            .values()
            .cloned()
            .collect();
        let mut views = Vec::with_capacity(entries.len());
        for entry in entries {
            let mut entry = entry.lock().await;
            if entry.deleted {
                continue;
            }
            if self.refresh(&mut entry).is_err() {
                entry.error = Some("chrome_reconciliation_failed");
            }
            views.push(entry.view(&self.browser));
        }
        views
    }

    pub async fn status(&self, id: &str, expected: Option<&str>) -> Result<ChromeInstanceView> {
        let mut entry = self.lookup(id).await?.lock_owned().await;
        self.refresh(&mut entry)?;
        if expected.is_some() {
            entry.check(expected)?;
        }
        if entry.deleted {
            return Err(Fault::new(Code::NotFound, "chrome_instance_not_found"));
        }
        Ok(entry.view(&self.browser))
    }

    fn create_record(
        &self,
        registry: &mut Registry,
        name: String,
        source: Source,
    ) -> Result<EntryRef> {
        if registry.shutting_down {
            return Err(Fault::new(Code::Unavailable, "chrome_agent_stopping"));
        }
        if registry.entries.len() >= LIMIT {
            return Err(Fault::new(Code::QuotaExceeded, "chrome_registry_full"));
        }
        let record = Record {
            agent_id: self.agent_id.clone(),
            id: Uuid::new_v4(),
            name,
            source,
        };
        self.storage.insert(&record)?;
        let id = record.id;
        let entry = Arc::new(Mutex::new(Entry::new(record, None)));
        registry.entries.insert(id, Arc::clone(&entry));
        Ok(entry)
    }

    pub async fn create(
        self: &Arc<Self>,
        name: &str,
        mode: ChromeMode,
        persistence: ChromePersistence,
        auto_start: bool,
    ) -> Result<ChromeInstanceView> {
        let name = validate_display_name(name)
            .map_err(|_| Fault::new(Code::InvalidRequest, "invalid_chrome_name"))?;
        if mode == ChromeMode::Unknown || persistence == ChromePersistence::External {
            return Err(Fault::new(
                Code::InvalidRequest,
                "invalid_managed_chrome_configuration",
            ));
        }
        let entry = {
            let mut registry = self.registry.lock().await;
            self.create_record(&mut registry, name, Source::Managed { mode, persistence })?
        };
        let entry = entry.lock_owned().await;
        if auto_start {
            self.start_job(entry).await
        } else {
            Ok(entry.view(&self.browser))
        }
    }

    async fn mutation(&self, id: &str, expected: Option<&str>) -> Result<OwnedMutexGuard<Entry>> {
        if self.registry.lock().await.shutting_down {
            return Err(Fault::new(Code::Unavailable, "chrome_agent_stopping"));
        }
        let mut entry = self
            .lookup(id)
            .await?
            .try_lock_owned()
            .map_err(|_| Fault::new(Code::Conflict, "chrome_lifecycle_busy"))?;
        self.refresh(&mut entry)?;
        entry.check(expected)?;
        Ok(entry)
    }

    pub async fn start(
        self: &Arc<Self>,
        id: &str,
        expected: Option<&str>,
    ) -> Result<ChromeInstanceView> {
        let entry = self.mutation(id, expected).await?;
        self.start_job(entry).await
    }

    async fn start_job(
        self: &Arc<Self>,
        mut entry: OwnedMutexGuard<Entry>,
    ) -> Result<ChromeInstanceView> {
        let manager = Arc::clone(self);
        // Finishes bounded launch/rollback even if a transport caller drops.
        tokio::spawn(async move {
            manager.start_inner(&mut entry).await?;
            Ok(entry.view(&manager.browser))
        })
        .await
        .map_err(|_| Fault::new(Code::Unavailable, "chrome_launch_task_failed"))?
    }

    async fn start_inner(&self, entry: &mut Entry) -> Result<()> {
        let Source::Managed { mode, .. } = entry.record.source else {
            return Err(Fault::new(
                Code::Unsupported,
                "chrome_external_lifecycle_unsupported",
            ));
        };
        if entry.launch.is_some() {
            return Err(Fault::new(Code::Conflict, "chrome_launch_already_present"));
        }
        let executable = self
            .browser
            .path
            .as_deref()
            .filter(|_| mode != ChromeMode::Headful || self.browser.availability.headful_supported)
            .ok_or_else(|| Fault::new(Code::Unsupported, "chrome_mode_unavailable"))?;
        let id = entry.record.id;
        let profile = self.storage.profile(id)?;
        let generation = Uuid::new_v4();
        let mut launch = Launch {
            generation,
            pid: None,
            started_at_ms: chrono::Utc::now().timestamp_millis(),
        };
        self.storage.mark(id, &launch)?;
        entry.error = None;

        let spawn_started = Instant::now();
        let process = Process::spawn(executable, &profile, mode);
        let spawn_ms = elapsed_ms(spawn_started);
        if let Ok(process) = process.as_ref() {
            launch.pid = process.pid();
        }
        let pid = launch.pid;
        entry.launch = Some(launch);

        let mut process = match process {
            Ok(process) => process,
            Err(spawn_err) => {
                let failure = StartupFailureKind::SpawnFailed;
                let error_code = failure.as_error_code();
                let rollback_started = Instant::now();
                let finish_res = self.finish_launch(entry);
                let rollback_ms = elapsed_ms(rollback_started);
                entry.error = Some(error_code);
                let report = StartupReport {
                    chrome_id: id,
                    instance_id: generation,
                    mode,
                    pid: None,
                    spawn_ms,
                    pid_mark_ms: None,
                    first_cdp_ms: None,
                    rollback_ms: Some(rollback_ms),
                    failure_kind: Some(failure),
                    exit_code: None,
                    exit_signal: None,
                    stderr_tail: None,
                };
                tracing::warn!(
                    chrome_id = %id,
                    instance_id = %generation,
                    mode = mode_label(mode),
                    pid = ?pid,
                    failure_kind = failure.as_label(),
                    error_code,
                    spawn_ms,
                    rollback_ms,
                    spawn_io_kind = ?spawn_err.kind(),
                    "managed Chrome launch failed during spawn"
                );
                entry.last_startup = Some(report);
                finish_res?;
                return Err(Fault::new(Code::Unavailable, error_code));
            }
        };

        let mark_started = Instant::now();
        #[cfg(test)]
        let force_mark_failure = self.fail_pid_mark;
        #[cfg(not(test))]
        let force_mark_failure = false;
        let marked = !force_mark_failure
            && entry.launch.as_ref().is_some_and(|launch| {
                launch.pid.is_some() && self.storage.mark(id, launch).is_ok()
            });
        let pid_mark_ms = elapsed_ms(mark_started);
        if !marked {
            let failure = StartupFailureKind::PidMarkFailed;
            let error_code = failure.as_error_code();
            let rollback_started = Instant::now();
            let kill_res = process.kill().await;
            let exit_summary = process.exit_summary();
            let stderr_tail = process.finish_stderr().await;
            let finish_res = self.finish_launch(entry);
            let rollback_ms = elapsed_ms(rollback_started);
            entry.error = Some(error_code);
            let report = StartupReport {
                chrome_id: id,
                instance_id: generation,
                mode,
                pid,
                spawn_ms,
                pid_mark_ms: Some(pid_mark_ms),
                first_cdp_ms: None,
                rollback_ms: Some(rollback_ms),
                failure_kind: Some(failure),
                exit_code: exit_summary.and_then(|s| s.code),
                exit_signal: exit_summary.and_then(|s| s.signal),
                stderr_tail: stderr_tail.clone(),
            };
            tracing::warn!(
                chrome_id = %id,
                instance_id = %generation,
                mode = mode_label(mode),
                pid = ?pid,
                failure_kind = failure.as_label(),
                error_code,
                spawn_ms,
                pid_mark_ms,
                rollback_ms,
                exit_code = ?report.exit_code,
                exit_signal = ?report.exit_signal,
                stderr_tail = ?stderr_tail,
                "managed Chrome launch failed during PID marker persistence"
            );
            entry.last_startup = Some(report);
            kill_res?;
            finish_res?;
            return Err(Fault::new(Code::Unavailable, error_code));
        }

        let cdp_started = Instant::now();
        match process.ready_with_deadline(self.handshake_timeout).await {
            Ok(()) => {
                let first_cdp_ms = elapsed_ms(cdp_started);
                let report = StartupReport {
                    chrome_id: id,
                    instance_id: generation,
                    mode,
                    pid,
                    spawn_ms,
                    pid_mark_ms: Some(pid_mark_ms),
                    first_cdp_ms: Some(first_cdp_ms),
                    rollback_ms: None,
                    failure_kind: None,
                    exit_code: None,
                    exit_signal: None,
                    stderr_tail: None,
                };
                tracing::info!(
                    chrome_id = %id,
                    instance_id = %generation,
                    mode = mode_label(mode),
                    pid = ?pid,
                    spawn_ms,
                    pid_mark_ms,
                    first_cdp_ms,
                    "managed Chrome launch ready"
                );
                entry.last_startup = Some(report);
                entry.process = Some(process);
                Ok(())
            }
            Err(handshake_err) => {
                let first_cdp_ms = elapsed_ms(cdp_started);
                let (failure, initial_exit) = match handshake_err {
                    HandshakeFailure::PipeEof => (StartupFailureKind::PipeEof, None),
                    HandshakeFailure::EarlyExit(summary) => {
                        (StartupFailureKind::EarlyExit, Some(summary))
                    }
                    HandshakeFailure::Timeout => (StartupFailureKind::HandshakeTimeout, None),
                    HandshakeFailure::InvalidResponse => {
                        (StartupFailureKind::InvalidResponse, None)
                    }
                };
                let error_code = failure.as_error_code();
                let rollback_started = Instant::now();
                let kill_res = process.kill().await;
                let exit_summary = initial_exit.or_else(|| process.exit_summary());
                let stderr_tail = process.finish_stderr().await;
                let finish_res = self.finish_launch(entry);
                let rollback_ms = elapsed_ms(rollback_started);
                entry.error = Some(error_code);
                let report = StartupReport {
                    chrome_id: id,
                    instance_id: generation,
                    mode,
                    pid,
                    spawn_ms,
                    pid_mark_ms: Some(pid_mark_ms),
                    first_cdp_ms: Some(first_cdp_ms),
                    rollback_ms: Some(rollback_ms),
                    failure_kind: Some(failure),
                    exit_code: exit_summary.and_then(|s| s.code),
                    exit_signal: exit_summary.and_then(|s| s.signal),
                    stderr_tail: stderr_tail.clone(),
                };
                tracing::warn!(
                    chrome_id = %id,
                    instance_id = %generation,
                    mode = mode_label(mode),
                    pid = ?pid,
                    failure_kind = failure.as_label(),
                    error_code,
                    spawn_ms,
                    pid_mark_ms,
                    first_cdp_ms,
                    rollback_ms,
                    exit_code = ?report.exit_code,
                    exit_signal = ?report.exit_signal,
                    stderr_tail = ?stderr_tail,
                    "managed Chrome launch failed during readiness handshake"
                );
                entry.last_startup = Some(report);
                kill_res?;
                finish_res?;
                Err(Fault::new(Code::Unavailable, error_code))
            }
        }
    }

    async fn stop_inner(&self, entry: &mut Entry) -> Result<()> {
        if !matches!(entry.record.source, Source::Managed { .. }) {
            return Err(Fault::new(
                Code::Unsupported,
                "chrome_external_lifecycle_unsupported",
            ));
        }
        if let Some(process) = &mut entry.process {
            process.stop().await?;
            entry.process = None;
            self.finish_launch(entry)?;
        } else if entry.launch.is_some() {
            return Err(Fault::new(
                Code::Unavailable,
                "chrome_previous_launch_unverified",
            ));
        }
        entry.error = None;
        Ok(())
    }

    pub async fn stop(
        self: &Arc<Self>,
        id: &str,
        expected: Option<&str>,
    ) -> Result<ChromeInstanceView> {
        let mut entry = self.mutation(id, expected).await?;
        let manager = Arc::clone(self);
        tokio::spawn(async move {
            manager.stop_inner(&mut entry).await?;
            Ok(entry.view(&manager.browser))
        })
        .await
        .map_err(|_| Fault::new(Code::Unavailable, "chrome_stop_task_failed"))?
    }

    pub async fn delete(
        self: &Arc<Self>,
        id: &str,
        expected: Option<&str>,
        confirmed: bool,
    ) -> Result<bool> {
        let mut entry = self.mutation(id, expected).await?;
        let Source::Managed { persistence, .. } = entry.record.source else {
            return Err(Fault::new(
                Code::Unsupported,
                "chrome_external_lifecycle_unsupported",
            ));
        };
        if persistence == ChromePersistence::Persistent && !confirmed {
            return Err(Fault::new(
                Code::ConfirmationRequired,
                "chrome_profile_purge_requires_confirmation",
            ));
        }
        let manager = Arc::clone(self);
        tokio::spawn(async move {
            let profile_removed_on_stop =
                entry.process.is_some() && persistence == ChromePersistence::Ephemeral;
            manager.stop_inner(&mut entry).await?;
            let id = entry.record.id;
            let purged = manager.storage.clear_profile(id)? || profile_removed_on_stop;
            manager.storage.remove(id)?;
            entry.deleted = true;
            manager.registry.lock().await.entries.remove(&id);
            Ok(purged)
        })
        .await
        .map_err(|_| Fault::new(Code::Unavailable, "chrome_delete_task_failed"))?
    }

    /// Attach an authenticated local extension adapter with an active reverse
    /// command channel for unified typed tab/action operations (#5309).
    pub async fn attach_external_with_bridge(
        &self,
        agent_id: &str,
        profile_id: Uuid,
        alias: &str,
        bridge: Arc<dyn ExternalCommandBridge>,
    ) -> Result<Attachment> {
        let attachment = self.attach_external(agent_id, profile_id, alias).await?;
        let mut entry = self
            .lookup(&attachment.chrome_id.to_string())
            .await?
            .lock_owned()
            .await;
        if entry.attachment.as_ref() == Some(&attachment) {
            entry.external_bridge = Some(bridge);
        }
        Ok(attachment)
    }

    /// Called only by the authenticated local extension adapter. Replacing
    /// a connection withdraws all grants from its previous generation.
    pub async fn attach_external(
        &self,
        agent_id: &str,
        profile_id: Uuid,
        alias: &str,
    ) -> Result<Attachment> {
        self.check_agent(Some(agent_id))?;
        if profile_id.is_nil() {
            return Err(Fault::new(
                Code::InvalidRequest,
                "invalid_chrome_profile_id",
            ));
        }
        let name = validate_display_name(alias)
            .map_err(|_| Fault::new(Code::InvalidRequest, "invalid_chrome_name"))?;
        let entry =
            {
                let mut registry = self.registry.lock().await;
                if registry.shutting_down {
                    return Err(Fault::new(Code::Unavailable, "chrome_agent_stopping"));
                }
                if let Some(id) = registry.external.get(&profile_id) {
                    registry.entries.get(id).cloned().ok_or_else(|| {
                        Fault::new(Code::Unavailable, "chrome_registry_unavailable")
                    })?
                } else {
                    let new = self.create_record(
                        &mut registry,
                        name.clone(),
                        Source::External { profile_id },
                    )?;
                    let id = new
                        .try_lock()
                        .map_err(|_| Fault::new(Code::Conflict, "chrome_lifecycle_busy"))?
                        .record
                        .id;
                    registry.external.insert(profile_id, id);
                    new
                }
            };
        let mut entry = entry.lock().await;
        if entry.record.name != name {
            let mut record = entry.record.clone();
            record.name = name;
            self.storage.update(&record)?;
            entry.record = record;
        }
        let attachment = Attachment {
            agent_id: self.agent_id.clone(),
            chrome_id: entry.record.id,
            instance_id: Uuid::new_v4(),
        };
        let prev_instance = entry
            .generation()
            .map(|id| id.to_string())
            .unwrap_or_default();
        let chrome_id_str = entry.record.id.to_string();
        entry
            .control
            .clear("external_reattached", &chrome_id_str, &prev_instance);
        entry.tabs.clear();
        entry.owned_expiries.clear();
        entry.external_bridge = None;
        entry.external_caps = ExternalRemoteControlCapabilities::default();
        entry.attachment = Some(attachment.clone());
        Ok(attachment)
    }

    pub async fn update_external_capabilities(
        &self,
        attachment: &Attachment,
        caps: ExternalRemoteControlCapabilities,
    ) -> Result<()> {
        self.check_agent(Some(&attachment.agent_id))?;
        let mut entry = self
            .lookup(&attachment.chrome_id.to_string())
            .await?
            .lock_owned()
            .await;
        if entry.attachment.as_ref() != Some(attachment) {
            return Err(Fault::new(
                Code::Stale,
                "chrome_instance_generation_changed",
            ));
        }
        entry.external_caps = caps;
        Ok(())
    }

    pub async fn patch_external_capabilities(
        &self,
        attachment: &Attachment,
        opt_in_enabled: Option<bool>,
        chrome_permissions_ready: Option<bool>,
        default_profile: Option<bool>,
    ) -> Result<()> {
        self.check_agent(Some(&attachment.agent_id))?;
        let mut entry = self
            .lookup(&attachment.chrome_id.to_string())
            .await?
            .lock_owned()
            .await;
        if entry.attachment.as_ref() != Some(attachment) {
            return Err(Fault::new(
                Code::Stale,
                "chrome_instance_generation_changed",
            ));
        }
        if let Some(v) = opt_in_enabled {
            entry.external_caps.opt_in_enabled = v;
        }
        if let Some(v) = chrome_permissions_ready {
            entry.external_caps.chrome_permissions_ready = v;
        }
        if let Some(v) = default_profile {
            entry.external_caps.default_profile = v;
        }
        if !entry.external_caps.opt_in_enabled || !entry.external_caps.chrome_permissions_ready {
            let owned_local_ids: Vec<Uuid> = entry
                .tabs
                .iter()
                .filter(|(_, t)| t.tab_ownership == ChromeTabOwnership::Owned)
                .map(|(lid, _)| *lid)
                .collect();
            let chrome_id_str = attachment.chrome_id.to_string();
            let instance_id_str = attachment.instance_id.to_string();
            for lid in owned_local_ids {
                if let Some(removed) = entry.tabs.remove(&lid) {
                    entry.owned_expiries.remove(&lid);
                    let tid = removed.handle.tab_id;
                    if let Some(mut state) = entry.control.tabs.remove(&tid) {
                        state.revoke_lease_and_stream("remote_access_disabled");
                        entry.control.native_to_opaque.remove(&state.native_id);
                    }
                    entry.control.push_event(
                        &chrome_id_str,
                        &instance_id_str,
                        Some(tid),
                        ChromeEventKind::AccessRevoked,
                        None,
                        Some("remote_opt_in_or_permission_revoked".into()),
                    );
                }
            }
        }
        Ok(())
    }

    pub async fn replace_inventory(
        &self,
        attachment: &Attachment,
        tabs: Vec<AuthorizedTab>,
    ) -> Result<Vec<ChromeSharedTab>> {
        self.check_agent(Some(&attachment.agent_id))?;
        let mut entry = self
            .lookup(&attachment.chrome_id.to_string())
            .await?
            .lock_owned()
            .await;
        if entry.attachment.as_ref() != Some(attachment) {
            return Err(Fault::new(
                Code::Stale,
                "chrome_instance_generation_changed",
            ));
        }
        let mut seen = HashSet::new();
        if tabs.len() > MAX_SHARED_TABS
            || tabs.iter().any(|tab| {
                tab.local_id.is_nil()
                    || !seen.insert(tab.local_id)
                    || tab.origin.len() > 256
                    || !url::Url::parse(&tab.origin).is_ok_and(|url| {
                        matches!(url.scheme(), "http" | "https")
                            && url.origin().ascii_serialization() == tab.origin
                    })
            })
        {
            return Err(Fault::new(Code::InvalidRequest, "invalid_chrome_inventory"));
        }
        let chrome_id_str = attachment.chrome_id.to_string();
        let instance_id_str = attachment.instance_id.to_string();
        let mut next = HashMap::with_capacity(tabs.len());
        let mut surviving_opaque = HashSet::new();
        for tab in tabs {
            let previous = entry
                .tabs
                .get(&tab.local_id)
                .filter(|previous| previous.origin == tab.origin && previous.access == tab.access);
            let shared = ChromeSharedTab {
                handle: previous
                    .map(|previous| previous.handle.clone())
                    .unwrap_or_else(|| ChromeTabHandle {
                        chrome_id: chrome_id_str.clone(),
                        instance_id: instance_id_str.clone(),
                        tab_id: Uuid::new_v4().to_string(),
                    }),
                origin: tab.origin,
                access: tab.access,
                tab_ownership: tab.ownership,
            };
            let opaque_id = shared.handle.tab_id.clone();
            surviving_opaque.insert(opaque_id.clone());
            entry
                .control
                .native_to_opaque
                .insert(tab.local_id.to_string(), opaque_id.clone());
            entry.control.tabs.entry(opaque_id).or_insert_with(|| {
                crate::control::TabState::new(
                    tab.local_id.to_string(),
                    shared.origin.clone(),
                    shared.origin.clone(),
                    String::new(),
                )
            });
            next.insert(tab.local_id, shared);
        }
        // Revoke leases and view streams for any tab removed, origin-changed,
        // or downgraded from Interactive to ReadOnly.
        let removed_tabs: Vec<String> = entry
            .control
            .tabs
            .keys()
            .filter(|id| !surviving_opaque.contains(*id))
            .cloned()
            .collect();
        for removed_id in removed_tabs {
            if let Some(mut state) = entry.control.tabs.remove(&removed_id) {
                state.revoke_lease_and_stream("access_revoked_or_origin_changed");
                entry.control.native_to_opaque.remove(&state.native_id);
            }
            entry.control.push_event(
                &chrome_id_str,
                &instance_id_str,
                Some(removed_id),
                ChromeEventKind::AccessRevoked,
                None,
                Some("local_grant_changed_or_revoked".into()),
            );
        }
        let mut projected: Vec<_> = next.values().cloned().collect();
        projected.sort_unstable_by(|a, b| a.handle.tab_id.cmp(&b.handle.tab_id));
        entry.tabs = next;
        Ok(projected)
    }

    pub async fn detach_external(&self, attachment: &Attachment) -> Result<()> {
        self.check_agent(Some(&attachment.agent_id))?;
        self.disconnect(
            &attachment.chrome_id.to_string(),
            Some(&attachment.instance_id.to_string()),
        )
        .await?;
        Ok(())
    }

    pub async fn disconnect(&self, id: &str, expected: Option<&str>) -> Result<ChromeInstanceView> {
        let mut entry = self.mutation(id, expected).await?;
        if !matches!(entry.record.source, Source::External { .. }) {
            return Err(Fault::new(
                Code::Unsupported,
                "chrome_managed_disconnect_unsupported",
            ));
        }
        if entry.attachment.is_none() {
            return Err(Fault::new(Code::Offline, "chrome_extension_offline"));
        }
        let chrome_id_str = entry.record.id.to_string();
        let instance_id_str = entry
            .generation()
            .map(|id| id.to_string())
            .unwrap_or_default();
        entry
            .control
            .clear("external_disconnected", &chrome_id_str, &instance_id_str);
        entry.attachment = None;
        entry.external_bridge = None;
        entry.owned_expiries.clear();
        entry.tabs.clear();
        Ok(entry.view(&self.browser))
    }

    /// Return remote authorization status, persistent policies, pending requests,
    /// and sanitized audit entries for one external Chrome profile (#5712).
    pub async fn auth_status(
        &self,
        chrome_id: &str,
        expected_instance_id: Option<&str>,
        audit_limit: usize,
    ) -> Result<(
        ChromeRemoteControlView,
        Option<String>,
        Vec<ChromeOriginPolicyView>,
        Vec<ChromeAuthRequestView>,
        Vec<ChromeAuthAuditEntry>,
    )> {
        let entry_ref = self.lookup(chrome_id).await?;
        let (instance_id, caps, connected, owned_count) = {
            let entry = entry_ref.lock().await;
            if entry.deleted {
                return Err(Fault::new(Code::NotFound, "chrome_instance_not_found"));
            }
            if !matches!(entry.record.source, Source::External { .. }) {
                return Err(Fault::new(
                    Code::Unsupported,
                    "chrome_managed_auth_unsupported",
                ));
            }
            if let Some(expected) = expected_instance_id {
                entry.check(Some(expected))?;
            }
            let owned_count = u32::try_from(
                entry
                    .tabs
                    .values()
                    .filter(|t| t.tab_ownership == ChromeTabOwnership::Owned)
                    .count(),
            )
            .unwrap_or(u32::MAX);
            (
                entry.generation().map(|id| id.to_string()),
                entry.external_caps,
                entry.attachment.is_some(),
                owned_count,
            )
        };
        let mut auth = self.auth.lock().await;
        let policies = auth.policies_for_profile(chrome_id);
        let pending = auth.recent_requests_for_profile(chrome_id);
        let pending_count = u32::try_from(
            pending
                .iter()
                .filter(|r| r.status == crate::model::ChromeAuthRequestStatus::Pending)
                .count(),
        )
        .unwrap_or(u32::MAX);
        let audit = auth.audit_for_profile(chrome_id, audit_limit);
        let view = ChromeRemoteControlView {
            supported: caps.supported,
            opt_in_enabled: caps.opt_in_enabled,
            chrome_permissions_ready: caps.chrome_permissions_ready,
            default_profile: caps.default_profile,
            readiness: caps.readiness(connected, true),
            policy_revision: auth.policy_revision(),
            active_policy_count: u32::try_from(policies.len()).unwrap_or(u32::MAX),
            pending_request_count: pending_count,
            owned_tab_count: owned_count,
        };
        Ok((view, instance_id, policies, pending, audit))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn auth_request(
        &self,
        chrome_id: &str,
        expected_instance_id: &str,
        principal_id: &str,
        origin_or_url: &str,
        purpose: &str,
        scope: ChromeAuthScope,
        task_id: &str,
        ttl_ms: Option<i64>,
    ) -> Result<(ChromeRemoteReadiness, AuthRequestOutcome)> {
        let entry_ref = self.lookup(chrome_id).await?;
        let readiness = {
            let entry = entry_ref.lock().await;
            entry.check(Some(expected_instance_id))?;
            if !matches!(entry.record.source, Source::External { .. }) {
                return Err(Fault::new(
                    Code::Unsupported,
                    "chrome_managed_auth_unsupported",
                ));
            }
            entry.remote_readiness()
        };
        match readiness {
            ChromeRemoteReadiness::Ready => {}
            ChromeRemoteReadiness::Unsupported => {
                return Err(Fault::new(
                    Code::Unsupported,
                    "chrome_remote_auth_unsupported",
                ));
            }
            ChromeRemoteReadiness::Offline | ChromeRemoteReadiness::Unpaired => {
                return Err(Fault::new(Code::Offline, "chrome_extension_offline"));
            }
            ChromeRemoteReadiness::LocalSetupRequired => {
                return Err(Fault::new(Code::PermissionDenied, "local_setup_required"));
            }
            ChromeRemoteReadiness::ManualOnly => {
                return Err(Fault::new(
                    Code::PermissionDenied,
                    "chrome_remote_opt_in_required",
                ));
            }
        }
        let mut auth = self.auth.lock().await;
        let outcome = auth.request(AuthRequestParams {
            principal_id: principal_id.to_owned(),
            agent_id: self.agent_id.clone(),
            chrome_id: chrome_id.to_owned(),
            instance_id: expected_instance_id.to_owned(),
            origin_or_url: origin_or_url.to_owned(),
            purpose: purpose.to_owned(),
            scope,
            task_id: task_id.to_owned(),
            ttl_ms,
        })?;
        Ok((readiness, outcome))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn auth_decide(
        &self,
        authenticated_principal: &str,
        auth_request_id: &str,
        nonce: &str,
        chrome_id: &str,
        expected_instance_id: &str,
        origin_or_url: &str,
        scope: ChromeAuthScope,
        decision: ChromeAuthDecision,
        idempotency_key: Option<String>,
        once_ttl_ms: Option<i64>,
        reason: Option<String>,
    ) -> Result<ChromeAuthRequestView> {
        let entry_ref = self.lookup(chrome_id).await?;
        {
            let entry = entry_ref.lock().await;
            entry.check(Some(expected_instance_id))?;
            if !matches!(entry.record.source, Source::External { .. }) {
                return Err(Fault::new(
                    Code::Unsupported,
                    "chrome_managed_auth_unsupported",
                ));
            }
            if entry.remote_readiness() != ChromeRemoteReadiness::Ready {
                return Err(Fault::new(Code::PermissionDenied, "local_setup_required"));
            }
        }
        let mut auth = self.auth.lock().await;
        auth.decide(AuthDecideParams {
            authenticated_principal: authenticated_principal.to_owned(),
            auth_request_id: auth_request_id.to_owned(),
            nonce: nonce.to_owned(),
            chrome_id: chrome_id.to_owned(),
            expected_instance_id: expected_instance_id.to_owned(),
            origin_or_url: origin_or_url.to_owned(),
            scope,
            decision,
            idempotency_key,
            once_ttl_ms,
            reason,
        })
    }

    pub async fn auth_revoke(
        &self,
        authenticated_principal: &str,
        chrome_id: &str,
        expected_instance_id: Option<&str>,
        origin: Option<&str>,
        reason: Option<&str>,
    ) -> Result<(u64, u32)> {
        let entry_ref = self.lookup(chrome_id).await?;
        let (instance_id_opt, bridge_opt) = {
            let entry = entry_ref.lock().await;
            if entry.deleted {
                return Err(Fault::new(Code::NotFound, "chrome_instance_not_found"));
            }
            if !matches!(entry.record.source, Source::External { .. }) {
                return Err(Fault::new(
                    Code::Unsupported,
                    "chrome_managed_auth_unsupported",
                ));
            }
            if let Some(expected) = expected_instance_id {
                entry.check(Some(expected))?;
            }
            (
                entry.generation().map(|id| id.to_string()),
                entry.external_bridge.clone(),
            )
        };
        let (new_rev, revoked_origins) = {
            let mut auth = self.auth.lock().await;
            auth.revoke(
                authenticated_principal,
                chrome_id,
                instance_id_opt.as_deref(),
                origin,
                reason,
            )?
        };
        let mut detached = 0u32;
        {
            let mut entry = entry_ref.lock().await;
            let revoke_all = origin.is_none();
            let matching_local_ids: Vec<Uuid> = entry
                .tabs
                .iter()
                .filter(|(_, t)| {
                    t.tab_ownership == ChromeTabOwnership::Owned
                        && (revoke_all || revoked_origins.iter().any(|o| o == &t.origin))
                })
                .map(|(lid, _)| *lid)
                .collect();
            let inst_str = entry
                .generation()
                .map(|id| id.to_string())
                .unwrap_or_default();
            for lid in matching_local_ids {
                if let Some(removed) = entry.tabs.remove(&lid) {
                    entry.owned_expiries.remove(&lid);
                    let tid = removed.handle.tab_id;
                    if let Some(mut state) = entry.control.tabs.remove(&tid) {
                        state.revoke_lease_and_stream("origin_policy_revoked");
                        entry.control.native_to_opaque.remove(&state.native_id);
                    }
                    entry.control.push_event(
                        chrome_id,
                        &inst_str,
                        Some(tid),
                        ChromeEventKind::AccessRevoked,
                        None,
                        Some("origin_policy_revoked".into()),
                    );
                    detached += 1;
                }
            }
        }
        if let Some(bridge) = bridge_opt {
            if let Some(orig) = origin {
                if let Ok(norm) = crate::auth::normalize_exact_origin(orig) {
                    let _ = bridge
                        .execute(crate::adapter::ExternalTabCommand::RevokeOriginTabs {
                            origin: norm,
                        })
                        .await;
                }
            } else {
                for orig in revoked_origins {
                    let _ = bridge
                        .execute(crate::adapter::ExternalTabCommand::RevokeOriginTabs {
                            origin: orig,
                        })
                        .await;
                }
            }
        }
        Ok((new_rev, detached))
    }

    /// Reap externally closed managed children even if no caller lists them.
    pub fn start_reaper(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut ticks = tokio::time::interval(std::time::Duration::from_secs(5));
            loop {
                ticks.tick().await;
                let Some(manager) = weak.upgrade() else { break };
                let entries: Vec<_> = manager
                    .registry
                    .lock()
                    .await
                    .entries
                    .values()
                    .cloned()
                    .collect();
                for entry in entries {
                    let expired_owned: Vec<(Uuid, Arc<dyn ExternalCommandBridge>)> =
                        if let Ok(mut entry) = entry.try_lock() {
                            if !entry.deleted && manager.refresh(&mut entry).is_err() {
                                entry.error = Some("chrome_reconciliation_failed");
                            }
                            let now = chrono::Utc::now().timestamp_millis();
                            let due: Vec<Uuid> = entry
                                .owned_expiries
                                .iter()
                                .filter(|(_, exp)| **exp <= now)
                                .map(|(lid, _)| *lid)
                                .collect();
                            let mut closing = Vec::new();
                            if !due.is_empty() {
                                let chrome_id = entry.record.id.to_string();
                                let inst_id = entry
                                    .generation()
                                    .map(|id| id.to_string())
                                    .unwrap_or_default();
                                let bridge = entry.external_bridge.clone();
                                for lid in due {
                                    entry.owned_expiries.remove(&lid);
                                    if entry.tabs.get(&lid).is_some_and(|t| {
                                        t.tab_ownership == ChromeTabOwnership::Owned
                                    }) {
                                        if let Some(removed) = entry.tabs.remove(&lid) {
                                            let tid = removed.handle.tab_id;
                                            if let Some(mut st) = entry.control.tabs.remove(&tid) {
                                                st.revoke_lease_and_stream("owned_tab_expired");
                                                entry
                                                    .control
                                                    .native_to_opaque
                                                    .remove(&st.native_id);
                                            }
                                            entry.control.push_event(
                                                &chrome_id,
                                                &inst_id,
                                                Some(tid),
                                                ChromeEventKind::TabRemoved,
                                                None,
                                                Some("owned_tab_expired".into()),
                                            );
                                            if let Some(ref b) = bridge {
                                                closing.push((lid, Arc::clone(b)));
                                            }
                                        }
                                    }
                                }
                            }
                            closing
                        } else {
                            Vec::new()
                        };
                    for (lid, bridge) in expired_owned {
                        let _ = bridge
                            .execute(crate::adapter::ExternalTabCommand::CloseOwnedTab {
                                local_id: lid,
                            })
                            .await;
                    }
                }
            }
        })
    }

    pub async fn shutdown(&self) {
        let entries: Vec<_> = {
            let mut registry = self.registry.lock().await;
            registry.shutting_down = true;
            registry.entries.values().cloned().collect()
        };
        let mut jobs = tokio::task::JoinSet::new();
        for entry in entries {
            jobs.spawn(async move { entry.lock_owned().await });
        }
        // Acquire independently before closing the process. Browser.close
        // commands are issued concurrently by the cleanup below.
        let mut closers = tokio::task::JoinSet::new();
        while let Some(Ok(mut entry)) = jobs.join_next().await {
            let cid = entry.record.id.to_string();
            let iid = entry
                .generation()
                .map(|id| id.to_string())
                .unwrap_or_default();
            entry.control.clear("agent_shutdown", &cid, &iid);
            entry.tabs.clear();
            entry.attachment = None;
            entry.external_bridge = None;
            if let Some(mut child) = entry.process.take() {
                closers.spawn(async move {
                    let stopped = child.stop().await.is_ok();
                    (entry, stopped)
                });
            }
        }
        while let Some(Ok((mut entry, stopped))) = closers.join_next().await {
            if stopped {
                let _ = self.finish_launch(&mut entry);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nession_common::extension::AgentExtension;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    fn fixture() -> (tempfile::TempDir, ExtensionContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let context = ExtensionContext::new("chrome", path);
        (dir, context)
    }

    #[tokio::test]
    async fn external_attachment_withdraws_replaced_grants_and_fences_stale_cleanup() {
        let (_root, context) = fixture();
        let manager = ChromeManager::open("agent-a".into(), context.clone(), None)
            .await
            .unwrap();
        assert!(ChromeManager::open("agent-a".into(), context.clone(), None)
            .await
            .is_err());
        let profile = Uuid::new_v4();
        let first = manager
            .attach_external("agent-a", profile, "Fixture A")
            .await
            .unwrap();
        let second_profile = manager
            .attach_external("agent-a", Uuid::new_v4(), "Fixture B")
            .await
            .unwrap();
        assert_ne!(first.chrome_id, second_profile.chrome_id);
        assert_eq!(
            manager
                .attach_external("agent-b", profile, "Fixture A")
                .await
                .unwrap_err()
                .code,
            Code::NotFound
        );
        let key = Uuid::new_v4();
        let grant = || AuthorizedTab {
            local_id: key,
            origin: "https://fixture.invalid".into(),
            access: ChromeTabAccess::ReadOnly,
            ownership: ChromeTabOwnership::Manual,
        };
        let before = manager
            .replace_inventory(&first, vec![grant()])
            .await
            .unwrap();
        assert_eq!(
            manager
                .replace_inventory(&first, vec![grant()])
                .await
                .unwrap(),
            before
        );
        assert!(manager
            .replace_inventory(&first, vec![grant(), grant()])
            .await
            .is_err());
        let replacement = manager
            .attach_external("agent-a", profile, "Fixture A")
            .await
            .unwrap();
        assert_eq!(first.chrome_id, replacement.chrome_id);
        assert_ne!(first.instance_id, replacement.instance_id);
        let empty = manager
            .status(&replacement.chrome_id.to_string(), None)
            .await
            .unwrap();
        assert!(empty.shared_tabs.is_empty());
        assert_eq!(
            manager.detach_external(&first).await.unwrap_err().code,
            Code::Stale
        );
        assert_eq!(
            manager
                .replace_inventory(&first, vec![grant()])
                .await
                .unwrap_err()
                .code,
            Code::Stale
        );
        let after = manager
            .replace_inventory(&replacement, vec![grant()])
            .await
            .unwrap();
        assert_ne!(after[0].handle, before[0].handle);
        manager.detach_external(&replacement).await.unwrap();
        assert!(manager
            .status(&replacement.chrome_id.to_string(), None)
            .await
            .unwrap()
            .shared_tabs
            .is_empty());
        drop(manager);
        let restarted = ChromeManager::open("agent-a".into(), context, None)
            .await
            .unwrap();
        let next = restarted
            .attach_external("agent-a", profile, "Fixture A")
            .await
            .unwrap();
        assert_eq!(next.chrome_id, first.chrome_id);
        assert_ne!(next.instance_id, replacement.instance_id);
    }

    #[tokio::test]
    async fn routes_typed_outcomes_and_refuses_unverified_launches() {
        let (_root, context) = fixture();
        let manager = ChromeManager::open("agent-a".into(), context.clone(), None)
            .await
            .unwrap();
        let extension = crate::agent::ChromeExtension(Arc::clone(&manager));
        let foreign = extension
            .handle_command("chrome.list", json!({ "agent_id": "agent-b" }))
            .await
            .unwrap();
        assert_eq!(foreign["outcome"], "not_found");
        let configured = extension.handle_command("chrome.create", json!({
            "display_name": "Fixture", "mode": "headless", "persistence": "persistent", "auto_start": false,
        })).await.unwrap();
        assert_eq!(configured["outcome"], "ok");
        let id = configured["instance"]["chrome_id"].as_str().unwrap();
        assert_eq!(
            manager.start(id, None).await.unwrap_err().code,
            Code::Unsupported
        );
        assert_eq!(
            manager.delete(id, None, false).await.unwrap_err().code,
            Code::ConfirmationRequired
        );
        let held = manager.lookup(id).await.unwrap().lock_owned().await;
        assert_eq!(
            manager.start(id, None).await.unwrap_err().code,
            Code::Conflict
        );
        drop(held);

        let id = Uuid::parse_str(id).unwrap();
        let generation = Uuid::new_v4();
        manager
            .storage
            .mark(
                id,
                &Launch {
                    generation,
                    pid: Some(std::process::id()),
                    started_at_ms: 0,
                },
            )
            .unwrap();
        drop(extension);
        drop(manager);
        let restarted = ChromeManager::open("agent-a".into(), context, None)
            .await
            .unwrap();
        let current = restarted.status(&id.to_string(), None).await.unwrap();
        assert_eq!(current.connection, Connection::Unavailable);
        assert_eq!(
            restarted
                .delete(&id.to_string(), None, true)
                .await
                .unwrap_err()
                .code,
            Code::Stale
        );
        assert_eq!(
            restarted
                .delete(&id.to_string(), Some(&generation.to_string()), true)
                .await
                .unwrap_err()
                .code,
            Code::Unavailable
        );
    }

    #[tokio::test]
    async fn rapid_reopen_succeeds_under_concurrent_pre_exec_spawns_while_live_owner_blocks() {
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};
        use std::sync::atomic::{AtomicBool, Ordering};

        let (_root, context) = fixture();
        let stop_spawning = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop_spawning);
        // Continuously fork+exec with pre_exec in the same process to stress the
        // fork..execve O_CLOEXEC inheritance window against registry.lock (#5603).
        let spawner = std::thread::spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                let mut cmd = Command::new("/bin/sh");
                cmd.args(["-c", "exit 0"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                // SAFETY: no-op pre_exec callback forces fork()+execve() path.
                unsafe {
                    cmd.pre_exec(|| Ok(()));
                }
                let status = cmd.status().expect("spawn concurrent child");
                assert!(status.success());
            }
        });

        let mut expected_id = None;
        for iteration in 0..25 {
            let manager = ChromeManager::open("agent-a".into(), context.clone(), None)
                .await
                .unwrap_or_else(|err| panic!("reopen failed on iteration {iteration}: {err:?}"));
            // A genuinely live second owner must still fail closed with WouldBlock.
            let contention = ChromeManager::open("agent-a".into(), context.clone(), None)
                .await
                .err()
                .expect("second live ChromeManager must fail closed");
            assert_eq!(contention.kind(), io::ErrorKind::WouldBlock);

            if let Some(id) = expected_id.as_deref() {
                let view = manager.status(id, None).await.unwrap();
                assert_eq!(view.display_name, "Reopen Fixture");
            } else {
                let created = manager
                    .create(
                        "Reopen Fixture",
                        ChromeMode::Headless,
                        ChromePersistence::Persistent,
                        false,
                    )
                    .await
                    .unwrap();
                expected_id = Some(created.chrome_id);
            }
            drop(manager);
        }

        stop_spawning.store(true, Ordering::Relaxed);
        spawner.join().unwrap();
    }

    #[tokio::test]
    async fn failed_launch_cleans_owned_ephemeral_storage() {
        let (_root, context) = fixture();
        let executable = context.data_dir().join("fixture-browser");
        std::fs::write(&executable, "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'Chromium 151.0.0.1'; exit 0; fi\necho 'Authorization: Bearer leaked-secret-xyz' >&2\necho 'fatal: mock early crash' >&2\nexit 9\n").unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let manager = ChromeManager::open("agent-a".into(), context.clone(), Some(&executable))
            .await
            .unwrap();
        let instance = manager
            .create(
                "Fixture",
                ChromeMode::Headless,
                ChromePersistence::Ephemeral,
                false,
            )
            .await
            .unwrap();
        let id = &instance.chrome_id;
        let err = manager.start(id, None).await.unwrap_err();
        assert_eq!(err.code, Code::Unavailable);
        assert_eq!(err.message, "chrome_process_exited_early");
        let state = manager.status(id, None).await.unwrap();
        assert_eq!(state.connection, Connection::Unavailable);
        assert_eq!(
            state.diagnostics.last_error.as_deref(),
            Some("chrome_process_exited_early")
        );
        assert!(state.instance_id.is_none());
        assert!(!context
            .data_dir()
            .join("instances")
            .join(id)
            .join("profile")
            .exists());
        let report = manager
            .last_startup_report(id)
            .await
            .unwrap()
            .expect("startup report recorded");
        assert_eq!(report.failure_kind, Some(StartupFailureKind::EarlyExit));
        assert_eq!(report.exit_code, Some(9));
        assert_eq!(report.exit_signal, None);
        assert!(report.pid.is_some());
        assert!(report.pid_mark_ms.is_some());
        assert!(report.first_cdp_ms.is_some());
        assert!(report.rollback_ms.is_some());
        let stderr_tail = report.stderr_tail.expect("redacted stderr tail captured");
        assert!(stderr_tail.contains("fatal: mock early crash"));
        assert!(!stderr_tail.contains("leaked-secret-xyz"));

        // Verify signal-terminated early exit captures exit_signal and cleans up.
        let sig_exec = context.data_dir().join("fixture-browser-sig");
        std::fs::write(&sig_exec, "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'Chromium 151.0.0.1'; exit 0; fi\necho 'killed by signal' >&2\nkill -KILL $$\n").unwrap();
        std::fs::set_permissions(&sig_exec, std::fs::Permissions::from_mode(0o700)).unwrap();
        let (_root2, context2) = fixture();
        let sig_manager = ChromeManager::open("agent-a".into(), context2.clone(), Some(&sig_exec))
            .await
            .unwrap();
        let sig_inst = sig_manager
            .create(
                "SigFixture",
                ChromeMode::Headless,
                ChromePersistence::Ephemeral,
                false,
            )
            .await
            .unwrap();
        let sig_err = sig_manager
            .start(&sig_inst.chrome_id, None)
            .await
            .unwrap_err();
        assert_eq!(sig_err.code, Code::Unavailable);
        assert_eq!(sig_err.message, "chrome_process_exited_early");
        let sig_report = sig_manager
            .last_startup_report(&sig_inst.chrome_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(sig_report.failure_kind, Some(StartupFailureKind::EarlyExit));
        assert_eq!(sig_report.exit_code, None);
        assert_eq!(sig_report.exit_signal, Some(libc::SIGKILL));
        assert!(!context2
            .data_dir()
            .join("instances")
            .join(&sig_inst.chrome_id)
            .join("profile")
            .exists());
    }

    #[tokio::test]
    async fn startup_classifies_pid_mark_pipe_eof_timeout_invalid_and_ready_across_modes() {
        for mode in [ChromeMode::Headless, ChromeMode::Headful] {
            // 1. Successful launch records spawn, pid_mark, and first_cdp timings with no rollback.
            {
                let (_root, context) = fixture();
                let executable = context.data_dir().join("fixture-ok");
                std::fs::write(
                    &executable,
                    "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'Chromium 151.0.0.1'; exit 0; fi\npython3 -c 'import os,sys,json\nbuf=b\"\"\nwhile True:\n c=os.read(3,4096)\n if not c: break\n buf+=c\n while b\"\\x00\" in buf:\n  frame,buf=buf.split(b\"\\x00\",1)\n  msg=json.loads(frame.decode())\n  if msg.get(\"method\")==\"Browser.getVersion\":\n   os.write(4,(json.dumps({\"id\":msg[\"id\"],\"result\":{\"product\":\"Chromium/151.0.0.1\"}})+\"\\x00\").encode())\n  elif msg.get(\"method\")==\"Browser.close\":\n   sys.exit(0)\n'\n",
                )
                .unwrap();
                std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700))
                    .unwrap();
                let manager = ChromeManager::open_with_test_overrides(
                    "agent-a".into(),
                    context.clone(),
                    Some(&executable),
                    Some(true),
                    Duration::from_secs(5),
                    false,
                )
                .await
                .unwrap();
                let created = manager
                    .create("Ok", mode, ChromePersistence::Ephemeral, false)
                    .await
                    .unwrap();
                let started = manager.start(&created.chrome_id, None).await.unwrap();
                assert_eq!(started.lifecycle, Lifecycle::Running);
                let report = manager
                    .last_startup_report(&created.chrome_id)
                    .await
                    .unwrap()
                    .expect("startup report recorded");
                assert_eq!(report.mode, mode);
                assert_eq!(report.failure_kind, None);
                assert!(report.pid.is_some());
                assert!(report.pid_mark_ms.is_some());
                assert!(report.first_cdp_ms.is_some());
                assert_eq!(report.rollback_ms, None);
                manager
                    .stop(&created.chrome_id, started.instance_id.as_deref())
                    .await
                    .unwrap();
            }

            // 2. PID mark failure fails closed, kills child, and cleans ephemeral profile.
            {
                let (_root, context) = fixture();
                let executable = context.data_dir().join("fixture-sleep");
                std::fs::write(
                    &executable,
                    "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'Chromium 151.0.0.1'; exit 0; fi\necho 'stderr before mark rollback' >&2\nsleep 30\n",
                )
                .unwrap();
                std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700))
                    .unwrap();
                let manager = ChromeManager::open_with_test_overrides(
                    "agent-a".into(),
                    context.clone(),
                    Some(&executable),
                    Some(true),
                    Duration::from_secs(2),
                    true,
                )
                .await
                .unwrap();
                let created = manager
                    .create("MarkFail", mode, ChromePersistence::Ephemeral, false)
                    .await
                    .unwrap();
                let err = manager.start(&created.chrome_id, None).await.unwrap_err();
                assert_eq!(err.code, Code::Unavailable);
                assert_eq!(err.message, "chrome_pid_mark_failed");
                let report = manager
                    .last_startup_report(&created.chrome_id)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(report.failure_kind, Some(StartupFailureKind::PidMarkFailed));
                assert!(report.pid_mark_ms.is_some());
                assert_eq!(report.first_cdp_ms, None);
                assert!(report.rollback_ms.is_some());
                assert!(pid_absent(report.pid.unwrap()));
                assert!(!context
                    .data_dir()
                    .join("instances")
                    .join(&created.chrome_id)
                    .join("profile")
                    .exists());
            }

            // 3. Pipe EOF while child remains alive classifies as PipeEof and kills child.
            {
                let (_root, context) = fixture();
                let executable = context.data_dir().join("fixture-pipe-eof");
                std::fs::write(
                    &executable,
                    "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'Chromium 151.0.0.1'; exit 0; fi\necho 'closing devtools fds token=ghp_secret1234567890' >&2\nexec 3>&- 4>&-\nsleep 30\n",
                )
                .unwrap();
                std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700))
                    .unwrap();
                let manager = ChromeManager::open_with_test_overrides(
                    "agent-a".into(),
                    context.clone(),
                    Some(&executable),
                    Some(true),
                    Duration::from_secs(2),
                    false,
                )
                .await
                .unwrap();
                let created = manager
                    .create("PipeEof", mode, ChromePersistence::Ephemeral, false)
                    .await
                    .unwrap();
                let err = manager.start(&created.chrome_id, None).await.unwrap_err();
                assert_eq!(err.code, Code::Unavailable);
                assert_eq!(err.message, "chrome_handshake_pipe_eof");
                let report = manager
                    .last_startup_report(&created.chrome_id)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(report.failure_kind, Some(StartupFailureKind::PipeEof));
                assert!(report.rollback_ms.is_some());
                assert!(pid_absent(report.pid.unwrap()));
                let tail = report.stderr_tail.unwrap_or_default();
                assert!(!tail.contains("ghp_secret1234567890"));
                assert!(!context
                    .data_dir()
                    .join("instances")
                    .join(&created.chrome_id)
                    .join("profile")
                    .exists());
            }

            // 4. Handshake timeout classifies as HandshakeTimeout and kills child.
            {
                let (_root, context) = fixture();
                let executable = context.data_dir().join("fixture-timeout");
                std::fs::write(
                    &executable,
                    "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'Chromium 151.0.0.1'; exit 0; fi\necho 'hanging before CDP ready' >&2\nsleep 30\n",
                )
                .unwrap();
                std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700))
                    .unwrap();
                let manager = ChromeManager::open_with_test_overrides(
                    "agent-a".into(),
                    context.clone(),
                    Some(&executable),
                    Some(true),
                    Duration::from_millis(150),
                    false,
                )
                .await
                .unwrap();
                let created = manager
                    .create("Timeout", mode, ChromePersistence::Ephemeral, false)
                    .await
                    .unwrap();
                let err = manager.start(&created.chrome_id, None).await.unwrap_err();
                assert_eq!(err.code, Code::Unavailable);
                assert_eq!(err.message, "chrome_handshake_timeout");
                let report = manager
                    .last_startup_report(&created.chrome_id)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    report.failure_kind,
                    Some(StartupFailureKind::HandshakeTimeout)
                );
                assert!(report.first_cdp_ms.unwrap() >= 100);
                assert!(report.rollback_ms.is_some());
                assert!(pid_absent(report.pid.unwrap()));
                assert!(!context
                    .data_dir()
                    .join("instances")
                    .join(&created.chrome_id)
                    .join("profile")
                    .exists());
            }

            // 5. Invalid CDP response classifies as InvalidResponse and fails closed.
            {
                let (_root, context) = fixture();
                let executable = context.data_dir().join("fixture-invalid");
                std::fs::write(
                    &executable,
                    "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'Chromium 151.0.0.1'; exit 0; fi\npython3 -c 'import os,time,json\nbuf=b\"\"\nwhile b\"\\x00\" not in buf:\n c=os.read(3,4096)\n if not c: break\n buf+=c\nmsg=json.loads(buf.split(b\"\\x00\",1)[0].decode())\nos.write(4,(json.dumps({\"id\":msg[\"id\"],\"result\":{}})+\"\\x00\").encode())\ntime.sleep(30)\n'\n",
                )
                .unwrap();
                std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700))
                    .unwrap();
                let manager = ChromeManager::open_with_test_overrides(
                    "agent-a".into(),
                    context.clone(),
                    Some(&executable),
                    Some(true),
                    Duration::from_secs(2),
                    false,
                )
                .await
                .unwrap();
                let created = manager
                    .create("Invalid", mode, ChromePersistence::Ephemeral, false)
                    .await
                    .unwrap();
                let err = manager.start(&created.chrome_id, None).await.unwrap_err();
                assert_eq!(err.code, Code::Unavailable);
                assert_eq!(err.message, "chrome_handshake_invalid_response");
                let report = manager
                    .last_startup_report(&created.chrome_id)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    report.failure_kind,
                    Some(StartupFailureKind::InvalidResponse)
                );
                assert!(pid_absent(report.pid.unwrap()));
            }
        }
    }

    #[tokio::test]
    #[ignore = "requires an explicitly configured disposable sandboxed Chrome fixture"]
    async fn disposable_real_chrome_keeps_instances_and_profiles_independent() {
        let browser = std::env::var_os("NESSION_CHROME_FIXTURE_EXECUTABLE")
            .expect("set NESSION_CHROME_FIXTURE_EXECUTABLE to Chrome for Testing or Chromium");
        let (_root, context) = fixture();
        let manager =
            ChromeManager::open("agent-a".into(), context.clone(), Some(Path::new(&browser)))
                .await
                .unwrap();
        let persistent = manager
            .create(
                "Persistent",
                ChromeMode::Headless,
                ChromePersistence::Persistent,
                true,
            )
            .await
            .unwrap();
        let ephemeral = manager
            .create(
                "Ephemeral",
                ChromeMode::Headless,
                ChromePersistence::Ephemeral,
                true,
            )
            .await
            .unwrap();
        let persistent_pid = persistent.diagnostics.pid.unwrap();
        let ephemeral_pid = ephemeral.diagnostics.pid.unwrap();
        assert_ne!(persistent_pid, ephemeral_pid);
        #[cfg(target_os = "linux")]
        let mut renderer_pids = HashMap::new();
        let origin = "https://fixture.invalid";
        for (instance, path, other_path) in [
            (&persistent, "/persistent", "/ephemeral"),
            (&ephemeral, "/ephemeral", "/persistent"),
        ] {
            let mut entry = manager
                .lookup(&instance.chrome_id)
                .await
                .unwrap()
                .lock_owned()
                .await;
            let process = entry.process.as_mut().unwrap();
            let page_url = format!("data:text/plain,{path}");
            let other_url = format!("data:text/plain,{other_path}");
            let target = process
                .test_request(
                    "Target.createTarget",
                    json!({
                        "url": page_url,
                    }),
                )
                .await
                .unwrap();
            let target_id = target["targetId"].as_str().unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    let targets = process
                        .test_request("Target.getTargets", json!({}))
                        .await
                        .unwrap();
                    let targets = targets["targetInfos"].as_array().unwrap();
                    assert!(!targets.iter().any(|target| target["url"] == other_url));
                    if targets
                        .iter()
                        .any(|target| target["targetId"] == target_id && target["url"] == page_url)
                    {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            })
            .await
            .expect("the fixture page did not load in its own Chrome instance");
            process
                .test_request(
                    "Storage.setCookies",
                    json!({ "cookies": [{
                "name": "fixture", "value": path, "url": origin,
                "expires": chrono::Utc::now().timestamp() + 3600,
            }] }),
                )
                .await
                .unwrap();
            let cookies = process
                .test_request("Storage.getCookies", json!({}))
                .await
                .unwrap();
            assert_eq!(cookies["cookies"][0]["value"], path);
            #[cfg(target_os = "linux")]
            renderer_pids.insert(
                process.pid().unwrap(),
                assert_linux_renderer_sandbox(process).await,
            );
        }
        let stopped = manager
            .stop(&ephemeral.chrome_id, ephemeral.instance_id.as_deref())
            .await
            .unwrap();
        assert_eq!(stopped.lifecycle, Lifecycle::Stopped);
        assert!(crate::process::pid_absent(ephemeral_pid));
        #[cfg(target_os = "linux")]
        assert_linux_renderer_exited(renderer_pids[&ephemeral_pid]).await;
        assert!(!context
            .data_dir()
            .join("instances")
            .join(&ephemeral.chrome_id)
            .join("profile")
            .exists());
        let running = manager
            .status(&persistent.chrome_id, persistent.instance_id.as_deref())
            .await
            .unwrap();
        assert_eq!(running.lifecycle, Lifecycle::Running);
        assert!(!crate::process::pid_absent(persistent_pid));
        manager
            .stop(&persistent.chrome_id, persistent.instance_id.as_deref())
            .await
            .unwrap();
        assert!(crate::process::pid_absent(persistent_pid));
        #[cfg(target_os = "linux")]
        assert_linux_renderer_exited(renderer_pids[&persistent_pid]).await;
        let restarted = manager.start(&persistent.chrome_id, None).await.unwrap();
        assert_ne!(restarted.instance_id, persistent.instance_id);
        {
            let mut entry = manager
                .lookup(&restarted.chrome_id)
                .await
                .unwrap()
                .lock_owned()
                .await;
            let cookies = entry
                .process
                .as_mut()
                .unwrap()
                .test_request("Storage.getCookies", json!({}))
                .await
                .unwrap();
            assert_eq!(cookies["cookies"][0]["value"], "/persistent");
        }
        manager
            .stop(&restarted.chrome_id, restarted.instance_id.as_deref())
            .await
            .unwrap();
        assert!(crate::process::pid_absent(
            restarted.diagnostics.pid.unwrap()
        ));
        eprintln!("Chrome lifecycle verified: separate processes, pages and cookies; stop independent; persistent cookie restored; ephemeral profile removed");
    }

    #[cfg(target_os = "linux")]
    async fn assert_linux_renderer_sandbox(process: &mut Process) -> u32 {
        use std::time::Duration;

        fn status_field<'a>(status: &'a str, name: &str) -> &'a str {
            status
                .lines()
                .filter_map(|line| line.split_once(':'))
                .find_map(|(key, value)| (key == name).then(|| value.trim()))
                .unwrap_or_else(|| panic!("Linux process status is missing {name}"))
        }

        let browser_pid = process.pid().unwrap();
        let browser = std::fs::read_to_string(format!("/proc/{browser_pid}/status")).unwrap();
        let uid: u32 = status_field(&browser, "Uid")
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        assert_ne!(uid, 0, "Chrome ran as root");
        let browser_depth = status_field(&browser, "NSpid").split_whitespace().count();
        let browser_filters: u32 = status_field(&browser, "Seccomp_filters").parse().unwrap();

        // Read renderer PIDs from this browser's private pipe. Compare to the
        // browser process so a runner-wide seccomp filter or PID namespace
        // cannot satisfy the assertion on its own.
        let observation = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let inventory = process
                    .test_request("SystemInfo.getProcessInfo", json!({}))
                    .await
                    .unwrap();
                for renderer in inventory["processInfo"].as_array().unwrap() {
                    if renderer["type"] != "renderer" {
                        continue;
                    }
                    let pid = u32::try_from(renderer["id"].as_u64().unwrap()).unwrap();
                    let status = match std::fs::read_to_string(format!("/proc/{pid}/status")) {
                        Ok(status) => status,
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                        Err(error) => panic!("read renderer process status: {error}"),
                    };
                    let depth = status_field(&status, "NSpid").split_whitespace().count();
                    let filters: u32 = status_field(&status, "Seccomp_filters").parse().unwrap();
                    if depth > browser_depth
                        && filters > browser_filters
                        && status_field(&status, "Seccomp") == "2"
                        && status_field(&status, "NoNewPrivs") == "1"
                    {
                        return (pid, depth, filters);
                    }
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("Chrome renderer never entered a nested PID namespace with additional seccomp filters and NoNewPrivs");
        let (renderer_pid, renderer_depth, renderer_filters) = observation;
        eprintln!(
            "Linux Chrome renderer sandbox verified: PID namespace depth {browser_depth}->{renderer_depth}, seccomp filters {browser_filters}->{renderer_filters}, Seccomp=2, NoNewPrivs=1"
        );
        renderer_pid
    }

    #[cfg(target_os = "linux")]
    async fn assert_linux_renderer_exited(pid: u32) {
        use std::time::Duration;

        tokio::time::timeout(Duration::from_secs(5), async {
            while !crate::process::pid_absent(pid) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the recorded Chrome renderer survived shutdown");
    }
}
