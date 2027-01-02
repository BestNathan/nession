//! Bounded durable idempotency receipt ledger for Coding Agent mutations (#5692).
//!
//! Persists `enter`, `submit`, `cancel`, and `exit` mutation receipts under an
//! owner-only (`0600`, `O_NOFOLLOW`) atomic JSON file so retries across Agent
//! restarts replay the exact recorded outcome for a matching
//! `(caller, operation, operation_request_id, payload_sha256)`, refuse
//! mismatched-digest reuse with [`Refusal::Conflict`], leave transient
//! infrastructure failures retryable, and block new submissions behind an
//! explicit reconciliation barrier whenever an [`ReceiptClassification::Indeterminate`]
//! outcome remains unresolved.

use std::{
    collections::HashMap,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    CancelOutcome, EnterOutcome, ExitOutcome, Refusal, RefusalDetail, SessionRef, SubmitOutcome,
};

pub const DEFAULT_TTL: Duration = Duration::from_secs(300);
pub const DEFAULT_MAX_ENTRIES: usize = 2048;
const SCHEMA_VERSION: u32 = 1;
const MAX_STORE_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptOperation {
    Enter,
    Submit,
    Cancel,
    Exit,
    PermissionRespond,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionDecisionOutcome {
    pub permission_ref: String,
    pub choice_id: String,
    pub already_resolved: bool,
    #[serde(default)]
    pub indeterminate: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptClassification {
    Committed,
    Indeterminate,
    TerminalRefusal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", content = "result", rename_all = "snake_case")]
pub enum ReceiptOutcome {
    Enter(Result<EnterOutcome, Refusal>),
    Submit(Result<SubmitOutcome, Refusal>),
    Cancel(Result<CancelOutcome, Refusal>),
    Exit(Result<ExitOutcome, Refusal>),
    PermissionRespond(Result<PermissionDecisionOutcome, Refusal>),
}

impl ReceiptOutcome {
    pub(crate) fn enter(result: Result<EnterOutcome, Refusal>) -> Self {
        Self::Enter(result)
    }

    pub(crate) fn submit(result: Result<SubmitOutcome, Refusal>) -> Self {
        Self::Submit(result)
    }

    pub(crate) fn cancel(result: Result<CancelOutcome, Refusal>) -> Self {
        Self::Cancel(result)
    }

    pub(crate) fn exit(result: Result<ExitOutcome, Refusal>) -> Self {
        Self::Exit(result)
    }

    pub(crate) fn into_enter(self) -> Result<Result<EnterOutcome, Refusal>, Refusal> {
        match self {
            Self::Enter(result) => Ok(result),
            _ => Err(Refusal::BackendError),
        }
    }

    pub(crate) fn into_submit(self) -> Result<Result<SubmitOutcome, Refusal>, Refusal> {
        match self {
            Self::Submit(result) => Ok(result),
            _ => Err(Refusal::BackendError),
        }
    }

    pub(crate) fn into_cancel(self) -> Result<Result<CancelOutcome, Refusal>, Refusal> {
        match self {
            Self::Cancel(result) => Ok(result),
            _ => Err(Refusal::BackendError),
        }
    }

    pub(crate) fn into_exit(self) -> Result<Result<ExitOutcome, Refusal>, Refusal> {
        match self {
            Self::Exit(result) => Ok(result),
            _ => Err(Refusal::BackendError),
        }
    }

    pub(crate) fn is_indeterminate(&self) -> bool {
        matches!(
            self,
            Self::Enter(Ok(EnterOutcome::Indeterminate))
                | Self::Submit(Ok(SubmitOutcome::Indeterminate))
                | Self::Cancel(Ok(CancelOutcome::Indeterminate))
                | Self::Exit(Ok(ExitOutcome::Indeterminate))
                | Self::PermissionRespond(Ok(PermissionDecisionOutcome {
                    indeterminate: true,
                    ..
                }))
        )
    }

    pub(crate) fn refusal(&self) -> Option<Refusal> {
        match self {
            Self::Enter(Err(refusal))
            | Self::Submit(Err(refusal))
            | Self::Cancel(Err(refusal))
            | Self::Exit(Err(refusal))
            | Self::PermissionRespond(Err(refusal)) => Some(*refusal),
            _ => None,
        }
    }
}

/// Returns `true` for transient infrastructure failures that must not poison a
/// caller's `operation_request_id` (the caller may safely retry after recovery).
pub fn is_transient_infrastructure_refusal(refusal: Refusal) -> bool {
    matches!(refusal, Refusal::Unavailable | Refusal::BackendError)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReceiptRecord {
    pub caller: String,
    pub operation: ReceiptOperation,
    pub operation_request_id: String,
    pub payload_sha256: String,
    pub session: SessionRef,
    pub session_instance_id: String,
    pub provider_id: String,
    pub classification: ReceiptClassification,
    pub outcome: ReceiptOutcome,
    pub recorded_at_ms: i64,
    pub in_flight: bool,
    pub reconciled: bool,
    /// Optional structured refusal diagnostic preserved across terminal receipt replay (`#5899`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal_detail: Option<RefusalDetail>,
}

#[derive(Debug, Clone, Copy)]
pub struct ReceiptStoreConfig {
    pub ttl: Duration,
    pub max_entries: usize,
}

impl Default for ReceiptStoreConfig {
    fn default() -> Self {
        Self {
            ttl: DEFAULT_TTL,
            max_entries: DEFAULT_MAX_ENTRIES,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReceiptEnvelope {
    schema_version: u32,
    entries: Vec<ReceiptRecord>,
}

type ReceiptKey = (String, ReceiptOperation, String);

struct StoreState {
    entries: HashMap<ReceiptKey, ReceiptRecord>,
}

pub(crate) struct AttemptContext {
    pub(crate) caller: String,
    pub(crate) operation: ReceiptOperation,
    pub(crate) operation_request_id: String,
    pub(crate) payload_sha256: String,
    pub(crate) session: SessionRef,
    pub(crate) session_instance_id: String,
    pub(crate) provider_id: String,
    pub(crate) indeterminate: ReceiptOutcome,
}

pub(crate) enum AdmitError {
    PayloadMismatch,
    InFlight,
    UnreconciledIndeterminateBarrier,
    Unavailable,
    BackendError,
}

impl AdmitError {
    pub(crate) fn into_refusal(self) -> Refusal {
        match self {
            Self::PayloadMismatch | Self::InFlight | Self::UnreconciledIndeterminateBarrier => {
                Refusal::Conflict
            }
            Self::Unavailable => Refusal::Unavailable,
            Self::BackendError => Refusal::BackendError,
        }
    }
}

pub(crate) enum Admission<'a> {
    Replay(ReceiptOutcome, Option<RefusalDetail>),
    Started(Attempt<'a>),
}

pub(crate) struct Attempt<'a> {
    store: &'a ReceiptStore,
    key: ReceiptKey,
    recorded: bool,
}

pub struct ReceiptStore {
    path: Option<PathBuf>,
    config: ReceiptStoreConfig,
    state: Mutex<StoreState>,
}

pub(crate) fn payload_sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

fn ttl_ms(ttl: Duration) -> i64 {
    i64::try_from(ttl.as_millis()).unwrap_or(i64::MAX)
}

fn record_key(record: &ReceiptRecord) -> ReceiptKey {
    (
        record.caller.clone(),
        record.operation,
        record.operation_request_id.clone(),
    )
}

fn ensure_parent_dir(path: &Path) -> std::io::Result<&Path> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "receipt store path must have a parent directory",
            )
        })?;
    match std::fs::symlink_metadata(parent) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "receipt store parent is not a real directory",
                ));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                // SAFETY: geteuid reads the current process effective UID.
                let euid = unsafe { libc::geteuid() };
                if meta.uid() != euid {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "receipt store parent is not owned by the current user",
                    ));
                }
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(parent)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
            }
        }
        Err(err) => return Err(err),
    }
    Ok(parent)
}

fn read_envelope(path: &Path) -> std::io::Result<ReceiptEnvelope> {
    #[cfg(unix)]
    let mut file = {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let meta = file.metadata()?;
        // SAFETY: geteuid reads the current process effective UID.
        let euid = unsafe { libc::geteuid() };
        if !meta.is_file()
            || meta.len() > MAX_STORE_BYTES
            || meta.uid() != euid
            || (meta.mode() & 0o077 != 0)
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "receipt store file failed owner-only regular-file checks",
            ));
        }
        file
    };

    #[cfg(not(unix))]
    let mut file = {
        let file = std::fs::OpenOptions::new().read(true).open(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.len() > MAX_STORE_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "receipt store file failed size/type checks",
            ));
        }
        file
    };

    let mut bytes = Vec::new();
    std::io::Read::by_ref(&mut file)
        .take(MAX_STORE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_STORE_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "receipt store exceeds maximum size",
        ));
    }
    let envelope: ReceiptEnvelope = serde_json::from_slice(&bytes)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    if envelope.schema_version != SCHEMA_VERSION {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "unsupported receipt store schema version {}",
                envelope.schema_version
            ),
        ));
    }
    Ok(envelope)
}

fn write_envelope(
    path: &Path,
    entries: &HashMap<ReceiptKey, ReceiptRecord>,
) -> std::io::Result<()> {
    let parent = ensure_parent_dir(path)?;
    let mut records: Vec<ReceiptRecord> = entries.values().cloned().collect();
    records.sort_by(|a, b| {
        a.recorded_at_ms
            .cmp(&b.recorded_at_ms)
            .then_with(|| a.caller.cmp(&b.caller))
            .then_with(|| a.operation_request_id.cmp(&b.operation_request_id))
    });
    let envelope = ReceiptEnvelope {
        schema_version: SCHEMA_VERSION,
        entries: records,
    };
    let encoded = serde_json::to_vec(&envelope)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    if encoded.len() as u64 > MAX_STORE_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "receipt store payload exceeds maximum size",
        ));
    }

    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    tmp.write_all(&encoded)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|err| err.error)?;
    Ok(())
}

impl ReceiptStore {
    pub fn in_memory() -> Self {
        Self::in_memory_with_config(ReceiptStoreConfig::default())
    }

    pub fn in_memory_with_config(config: ReceiptStoreConfig) -> Self {
        Self {
            path: None,
            config,
            state: Mutex::new(StoreState {
                entries: HashMap::new(),
            }),
        }
    }

    pub fn open_file(path: impl Into<PathBuf>) -> std::io::Result<Self> {
        Self::open_file_with_config(path, ReceiptStoreConfig::default())
    }

    pub fn open_file_with_config(
        path: impl Into<PathBuf>,
        config: ReceiptStoreConfig,
    ) -> std::io::Result<Self> {
        let path = path.into();
        ensure_parent_dir(&path)?;
        let mut entries = HashMap::new();
        let mut recovered_in_flight = false;

        match read_envelope(&path) {
            Ok(envelope) => {
                let cutoff = now_ms().saturating_sub(ttl_ms(config.ttl));
                for mut record in envelope.entries {
                    if record.in_flight {
                        // A persisted in-flight entry means the previous Agent
                        // crashed or stopped before recording the outcome.
                        record.in_flight = false;
                        record.classification = ReceiptClassification::Indeterminate;
                        record.reconciled = false;
                        record.outcome = match record.operation {
                            ReceiptOperation::Enter => {
                                ReceiptOutcome::Enter(Ok(EnterOutcome::Indeterminate))
                            }
                            ReceiptOperation::Submit => {
                                ReceiptOutcome::Submit(Ok(SubmitOutcome::Indeterminate))
                            }
                            ReceiptOperation::Cancel => {
                                ReceiptOutcome::Cancel(Ok(CancelOutcome::Indeterminate))
                            }
                            ReceiptOperation::Exit => {
                                ReceiptOutcome::Exit(Ok(ExitOutcome::Indeterminate))
                            }
                            ReceiptOperation::PermissionRespond => {
                                ReceiptOutcome::PermissionRespond(Ok(PermissionDecisionOutcome {
                                    permission_ref: String::new(),
                                    choice_id: String::new(),
                                    already_resolved: false,
                                    indeterminate: true,
                                }))
                            }
                        };
                        recovered_in_flight = true;
                    }
                    if record.recorded_at_ms > cutoff
                        || (record.classification == ReceiptClassification::Indeterminate
                            && !record.reconciled)
                    {
                        entries.insert(record_key(&record), record);
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }

        let store = Self {
            path: Some(path),
            config,
            state: Mutex::new(StoreState { entries }),
        };
        if recovered_in_flight {
            let state = store
                .state
                .lock()
                .map_err(|_| std::io::Error::other("receipt store lock poisoned"))?;
            if let Some(ref path) = store.path {
                write_envelope(path, &state.entries)?;
            }
        }
        Ok(store)
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn snapshot(&self) -> Result<Vec<ReceiptRecord>, Refusal> {
        let state = self.state.lock().map_err(|_| Refusal::BackendError)?;
        Ok(state.entries.values().cloned().collect())
    }

    /// Look up one durable mutation receipt by caller, Session, and
    /// `operation_request_id` (optionally filtered by `operation`).
    pub fn lookup(
        &self,
        caller: &str,
        session: &SessionRef,
        operation_request_id: &str,
        operation: Option<ReceiptOperation>,
    ) -> Result<Option<ReceiptRecord>, Refusal> {
        let mut state = self.state.lock().map_err(|_| Refusal::BackendError)?;
        self.prune_expired(&mut state.entries, now_ms());
        let found = state.entries.values().find(|record| {
            record.caller == caller
                && record.session == *session
                && record.operation_request_id == operation_request_id
                && operation.is_none_or(|op| record.operation == op)
        });
        Ok(found.cloned())
    }

    /// Persist a completed permission-decision receipt directly.
    #[allow(clippy::too_many_arguments)]
    pub fn record_permission_receipt(
        &self,
        caller: &str,
        operation_request_id: &str,
        payload_sha256: String,
        session: &SessionRef,
        session_instance_id: &str,
        provider_id: &str,
        outcome: Result<PermissionDecisionOutcome, Refusal>,
    ) -> Result<ReceiptRecord, Refusal> {
        let mut state = self.state.lock().map_err(|_| Refusal::BackendError)?;
        let now = now_ms();
        self.prune_expired(&mut state.entries, now);
        let classification = match &outcome {
            Ok(PermissionDecisionOutcome {
                indeterminate: true,
                ..
            }) => ReceiptClassification::Indeterminate,
            Ok(_) => ReceiptClassification::Committed,
            Err(_) => ReceiptClassification::TerminalRefusal,
        };
        let reconciled = classification != ReceiptClassification::Indeterminate;
        let record = ReceiptRecord {
            caller: caller.to_string(),
            operation: ReceiptOperation::PermissionRespond,
            operation_request_id: operation_request_id.to_string(),
            payload_sha256,
            session: session.clone(),
            session_instance_id: session_instance_id.to_string(),
            provider_id: provider_id.to_string(),
            classification,
            outcome: ReceiptOutcome::PermissionRespond(outcome),
            recorded_at_ms: now,
            in_flight: false,
            reconciled,
            refusal_detail: None,
        };
        state.entries.insert(record_key(&record), record.clone());
        let _ = self.persist_locked(&state.entries);
        Ok(record)
    }

    fn persist_locked(&self, entries: &HashMap<ReceiptKey, ReceiptRecord>) -> Result<(), Refusal> {
        if let Some(ref path) = self.path {
            write_envelope(path, entries).map_err(|_| Refusal::Unavailable)?;
        }
        Ok(())
    }

    fn prune_expired(&self, entries: &mut HashMap<ReceiptKey, ReceiptRecord>, now: i64) {
        let ttl = ttl_ms(self.config.ttl);
        entries.retain(|_, record| {
            record.in_flight
                || (record.classification == ReceiptClassification::Indeterminate
                    && !record.reconciled)
                || now.saturating_sub(record.recorded_at_ms) < ttl
        });
    }

    fn has_barrier_locked(
        entries: &HashMap<ReceiptKey, ReceiptRecord>,
        session: &SessionRef,
        session_instance_id: &str,
        provider_id: &str,
    ) -> bool {
        entries.values().any(|record| {
            !record.in_flight
                && record.classification == ReceiptClassification::Indeterminate
                && !record.reconciled
                && record.session == *session
                && record.session_instance_id == session_instance_id
                && record.provider_id == provider_id
        })
    }

    pub fn has_unreconciled_indeterminate(
        &self,
        session: &SessionRef,
        session_instance_id: &str,
        provider_id: &str,
    ) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return true;
        };
        self.prune_expired(&mut state.entries, now_ms());
        Self::has_barrier_locked(&state.entries, session, session_instance_id, provider_id)
    }

    /// Reconcile unresolved `Indeterminate` receipts for one Session/provider
    /// after an explicit non-`Unknown` status or history readback.
    pub fn mark_reconciled_for_session(&self, session: &SessionRef, provider_id: &str) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        let mut changed = false;
        let now = now_ms();
        for record in state.entries.values_mut() {
            if !record.in_flight
                && record.classification == ReceiptClassification::Indeterminate
                && !record.reconciled
                && record.session == *session
                && record.provider_id == provider_id
            {
                record.reconciled = true;
                record.recorded_at_ms = now;
                changed = true;
            }
        }
        if changed {
            let _ = self.persist_locked(&state.entries);
        }
        changed
    }

    /// Reconcile unresolved `Indeterminate` receipts for one Agent/provider
    /// after an explicit authorized history readback (`conversations`/`messages`).
    pub fn mark_reconciled_for_provider(&self, agent_id: &str, provider_id: &str) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        let mut changed = false;
        let now = now_ms();
        for record in state.entries.values_mut() {
            if !record.in_flight
                && record.classification == ReceiptClassification::Indeterminate
                && !record.reconciled
                && record.session.agent_id == agent_id
                && record.provider_id == provider_id
            {
                record.reconciled = true;
                record.recorded_at_ms = now;
                changed = true;
            }
        }
        if changed {
            let _ = self.persist_locked(&state.entries);
        }
        changed
    }

    pub(crate) fn admit(&self, ctx: AttemptContext) -> Result<Admission<'_>, Refusal> {
        self.admit_detailed(ctx).map_err(AdmitError::into_refusal)
    }

    pub(crate) fn admit_detailed(&self, ctx: AttemptContext) -> Result<Admission<'_>, AdmitError> {
        let key = (
            ctx.caller.clone(),
            ctx.operation,
            ctx.operation_request_id.clone(),
        );
        let now = now_ms();
        let mut state = self.state.lock().map_err(|_| AdmitError::BackendError)?;
        self.prune_expired(&mut state.entries, now);

        if let Some(existing) = state.entries.get(&key) {
            if existing.payload_sha256 != ctx.payload_sha256 {
                return Err(AdmitError::PayloadMismatch);
            }
            if existing.in_flight {
                return Err(AdmitError::InFlight);
            }
            return Ok(Admission::Replay(
                existing.outcome.clone(),
                existing.refusal_detail.clone(),
            ));
        }

        // SC-02 barrier: refuse a new mutation key until an unresolved
        // Indeterminate outcome for the same Session incarnation/provider is
        // reconciled via explicit status or history readback.
        if Self::has_barrier_locked(
            &state.entries,
            &ctx.session,
            &ctx.session_instance_id,
            &ctx.provider_id,
        ) {
            return Err(AdmitError::UnreconciledIndeterminateBarrier);
        }

        if state.entries.len() >= self.config.max_entries {
            let evict_key = state
                .entries
                .iter()
                .filter(|(_, record)| {
                    !record.in_flight
                        && (record.reconciled
                            || record.classification != ReceiptClassification::Indeterminate)
                })
                .min_by_key(|(_, record)| record.recorded_at_ms)
                .map(|(k, _)| k.clone());
            match evict_key {
                Some(old_key) => {
                    state.entries.remove(&old_key);
                }
                None => return Err(AdmitError::Unavailable),
            }
        }

        let record = ReceiptRecord {
            caller: ctx.caller,
            operation: ctx.operation,
            operation_request_id: ctx.operation_request_id,
            payload_sha256: ctx.payload_sha256,
            session: ctx.session,
            session_instance_id: ctx.session_instance_id,
            provider_id: ctx.provider_id,
            classification: ReceiptClassification::Indeterminate,
            outcome: ctx.indeterminate,
            recorded_at_ms: now,
            in_flight: true,
            reconciled: false,
            refusal_detail: None,
        };
        state.entries.insert(key.clone(), record);
        if let Err(err) = self.persist_locked(&state.entries) {
            // Failed to durably record before dispatch: do not dispatch or poison key.
            state.entries.remove(&key);
            return Err(match err {
                Refusal::Unavailable => AdmitError::Unavailable,
                _ => AdmitError::BackendError,
            });
        }

        Ok(Admission::Started(Attempt {
            store: self,
            key,
            recorded: false,
        }))
    }
}

impl Attempt<'_> {
    pub(crate) fn record(self, outcome: &ReceiptOutcome) -> Result<(), Refusal> {
        self.record_with_detail(outcome, None)
    }

    pub(crate) fn record_with_detail(
        mut self,
        outcome: &ReceiptOutcome,
        detail: Option<RefusalDetail>,
    ) -> Result<(), Refusal> {
        let mut state = self.store.state.lock().map_err(|_| Refusal::BackendError)?;
        if let Some(refusal) = outcome.refusal() {
            if is_transient_infrastructure_refusal(refusal) {
                state.entries.remove(&self.key);
                let res = self.store.persist_locked(&state.entries);
                self.recorded = true;
                return res;
            }
        }

        let entry = state
            .entries
            .get_mut(&self.key)
            .ok_or(Refusal::BackendError)?;
        entry.in_flight = false;
        entry.recorded_at_ms = now_ms();
        entry.outcome = outcome.clone();
        entry.refusal_detail = detail;
        if outcome.is_indeterminate() {
            entry.classification = ReceiptClassification::Indeterminate;
            entry.reconciled = false;
        } else if outcome.refusal().is_some() {
            entry.classification = ReceiptClassification::TerminalRefusal;
            entry.reconciled = true;
        } else {
            entry.classification = ReceiptClassification::Committed;
            entry.reconciled = true;
        }
        let res = self.store.persist_locked(&state.entries);
        self.recorded = true;
        res
    }
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        if self.recorded {
            return;
        }
        if let Ok(mut state) = self.store.state.lock() {
            if let Some(entry) = state.entries.get_mut(&self.key) {
                entry.in_flight = false;
                entry.classification = ReceiptClassification::Indeterminate;
                entry.reconciled = false;
                entry.recorded_at_ms = now_ms();
                let _ = self.store.persist_locked(&state.entries);
            }
        }
    }
}
