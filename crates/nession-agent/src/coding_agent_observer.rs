//! Single Agent-owned continuous Coding Agent binding & activity observer (#5707).
//!
//! Responsibilities:
//! - Maintains the single current-state projection cache per `(session_name, provider_id)`
//!   plus a separate `last_verified_conversation_ref` preserved across process exit /
//!   conversation switch within the same Session incarnation (cleared on incarnation change).
//! - Runs event-driven coalesced reconciliation (max 4 concurrent Sessions, exponential
//!   backoff 2s..30s) triggered by Session create/attach/change, Coding Agent mutations,
//!   hook binding file metadata (`mtime`, `len`) changes (1s lightweight stat watch, zero
//!   subprocesses, zero transcript reads), Agent startup/reconnect, and a bounded 10s
//!   periodic reconcile tick — without requiring any external status polling client.
//! - Translates meaningful state changes into idempotent `#5581` Session Events
//!   (`binding.established`, `binding.restored`, `binding.invalidated`,
//!   `attention.required`, `attention.resolved`) with strict instance fencing and ZERO
//!   duplicate emissions on unchanged polls.
//! - Records bounded, redacted operational diagnostics (`CodingAgentObserverMetrics`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, Utc};
use nession_coding_agent::{
    Binding, CodingAgentService, ConversationRef, Discovery, Freshness, ProcessPresence,
    RuntimeActivity, RuntimeControlMode, RuntimeObservation, SessionRef,
};
use nession_protocol::contracts::session::v1::{
    SessionAttentionReason, SessionAttentionSeverity, SessionAttentionStatus,
    SessionEventProvenance, SessionEventSourceKind, SessionEventType,
};
use tokio::sync::{mpsc, Semaphore};
use tracing::{debug, info};

use crate::session::activity::osc7501::Osc7501Store;
use crate::session::events::{NativeWorkloadObservation, SessionEventProducer};
use crate::tmux::manager::SessionManager;

/// Maximum Sessions reconciled concurrently across the Agent.
pub const MAX_CONCURRENT_RECONCILES: usize = 4;
/// Bounded periodic full reconcile interval (meets `<= 15s` convergence target).
pub const DEFAULT_PERIODIC_RECONCILE_INTERVAL: Duration = Duration::from_secs(10);
/// Lightweight hook-file metadata (`mtime`, `len`) poll interval (meets `<= 5s` native event target).
pub const DEFAULT_HOOK_STAT_INTERVAL: Duration = Duration::from_secs(1);
/// Backoff floor / ceiling on consecutive per-Session reconcile failures.
const MIN_BACKOFF: Duration = Duration::from_secs(2);
const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// Bounded channel capacity for coalescing triggers.
const TRIGGER_CHANNEL_CAPACITY: usize = 256;

/// Coalescing trigger events delivered to [`CodingAgentObserver`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodingAgentReconcileTrigger {
    /// One Session changed (create, attach, command change, mutation, hook file stat change).
    SessionChanged(String),
    /// Reconcile every live primary Session (startup, reconnect, periodic tick).
    ReconcileAll { reason: &'static str },
}

/// Cloneable trigger sender injected into `SessionWatcher`, `CodingAgentEndpoint`,
/// session creation, and attach hooks. Dropping or overflowing never blocks PTY I/O.
#[derive(Clone)]
pub struct CodingAgentObserverHandle {
    tx: mpsc::Sender<CodingAgentReconcileTrigger>,
    observer: Arc<CodingAgentObserver>,
}

impl CodingAgentObserverHandle {
    /// Enqueue a coalesced single-Session reconciliation without blocking the caller.
    pub fn notify_session_changed(&self, session_name: &str) {
        if session_name.is_empty() {
            return;
        }
        if self
            .tx
            .try_send(CodingAgentReconcileTrigger::SessionChanged(
                session_name.to_string(),
            ))
            .is_err()
        {
            self.observer.record_coalesced_trigger();
        }
    }

    /// Enqueue a full reconciliation sweep without blocking the caller.
    pub fn notify_reconcile_all(&self, reason: &'static str) {
        if self
            .tx
            .try_send(CodingAgentReconcileTrigger::ReconcileAll { reason })
            .is_err()
        {
            self.observer.record_coalesced_trigger();
        }
    }

    /// Direct access to the shared observer state (enrichment + metrics + direct reconcile).
    pub fn observer(&self) -> &Arc<CodingAgentObserver> {
        &self.observer
    }
}

/// Last verified conversation retained separately from current live `binding`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastVerifiedBinding {
    pub conversation_ref: ConversationRef,
    pub runtime_instance_id: String,
    pub observed_at: DateTime<Utc>,
    pub invalidated_reason: Option<String>,
}

/// Comparable projection state used to guarantee zero duplicate event emissions.
#[derive(Debug, Clone, PartialEq, Eq)]
struct EmittedProjectionKey {
    session_instance_id: String,
    runtime_instance_id: Option<String>,
    binding_state: String,
    conversation_id: Option<String>,
    storage_scope_id: Option<String>,
    process: String,
    activity: String,
    waiting_reason: Option<String>,
    binding_reason: Option<String>,
    control_mode: Option<String>,
    freshness: String,
}

struct SessionProviderState {
    session_instance_id: String,
    last_verified: Option<LastVerifiedBinding>,
    last_emitted: Option<EmittedProjectionKey>,
    active_attention_key: Option<String>,
    active_permission_refs: BTreeSet<String>,
    reconciled_empty_permissions: bool,
    consecutive_failures: u32,
    backoff_until: Option<Instant>,
    observation_seq: u64,
}

impl SessionProviderState {
    fn new(session_instance_id: String) -> Self {
        Self {
            session_instance_id,
            last_verified: None,
            last_emitted: None,
            active_attention_key: None,
            active_permission_refs: BTreeSet::new(),
            reconciled_empty_permissions: false,
            consecutive_failures: 0,
            backoff_until: None,
            observation_seq: 0,
        }
    }
}

/// Bounded, redacted operational counters for the automatic observer (#5707).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodingAgentObserverMetrics {
    pub reconcile_runs: u64,
    pub reconcile_errors: u64,
    pub last_reconcile_duration_ms: u64,
    pub max_reconcile_duration_ms: u64,
    pub coalesced_triggers: u64,
    pub binding_verified_transitions: u64,
    pub binding_invalidated_transitions: u64,
    pub emitted_events: u64,
    pub stale_instance_drops: u64,
    pub hook_install_failures: u64,
    pub observation_lag_ms_last: u64,
    pub unbound_reasons: BTreeMap<String, u64>,
}

#[derive(Default)]
struct ObserverInner {
    entries: HashMap<(String, String), SessionProviderState>,
    metrics: CodingAgentObserverMetrics,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
}

/// Single Agent-owned continuous observer and transition engine (#5707).
pub struct CodingAgentObserver {
    agent_id: String,
    tmux: Arc<SessionManager>,
    service: Arc<CodingAgentService>,
    event_producer: Arc<SessionEventProducer>,
    osc7501_store: Mutex<Option<Arc<Osc7501Store>>>,
    inner: Mutex<ObserverInner>,
    concurrency: Arc<Semaphore>,
}

impl CodingAgentObserver {
    pub fn new(
        agent_id: impl Into<String>,
        tmux: Arc<SessionManager>,
        service: Arc<CodingAgentService>,
        event_producer: Arc<SessionEventProducer>,
    ) -> Arc<Self> {
        Arc::new(Self {
            agent_id: agent_id.into(),
            tmux,
            service,
            event_producer,
            osc7501_store: Mutex::new(None),
            inner: Mutex::new(ObserverInner::default()),
            concurrency: Arc::new(Semaphore::new(MAX_CONCURRENT_RECONCILES)),
        })
    }

    /// Attach the shared [`Osc7501Store`] so empty-permission verified `Busy`/`Idle`
    /// observations retire stale `Osc7501State::Blocked` entries (#5830 SC-02).
    pub fn attach_osc7501(&self, store: Arc<Osc7501Store>) {
        if let Ok(mut guard) = self.osc7501_store.lock() {
            *guard = Some(store);
        }
    }

    /// Spawn the background coalescing reconcile loop plus lightweight hook
    /// metadata stat-watcher and return a non-blocking handle.
    pub fn start(
        self: &Arc<Self>,
        periodic_interval: Duration,
        hook_stat_interval: Duration,
    ) -> CodingAgentObserverHandle {
        let (tx, rx) = mpsc::channel(TRIGGER_CHANNEL_CAPACITY);
        let handle = CodingAgentObserverHandle {
            tx: tx.clone(),
            observer: Arc::clone(self),
        };
        let observer = Arc::clone(self);
        tokio::spawn(async move {
            observer
                .run_loop(rx, tx, periodic_interval, hook_stat_interval)
                .await;
        });
        handle
    }

    /// Create an unspawned handle (useful for deterministic unit tests).
    pub fn handle_without_loop(
        self: &Arc<Self>,
    ) -> (
        CodingAgentObserverHandle,
        mpsc::Receiver<CodingAgentReconcileTrigger>,
    ) {
        let (tx, rx) = mpsc::channel(TRIGGER_CHANNEL_CAPACITY);
        (
            CodingAgentObserverHandle {
                tx,
                observer: Arc::clone(self),
            },
            rx,
        )
    }

    pub fn record_hook_install_failure(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.metrics.hook_install_failures += 1;
        }
    }

    pub fn record_coalesced_trigger(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.metrics.coalesced_triggers += 1;
        }
    }

    pub fn metrics(&self) -> CodingAgentObserverMetrics {
        self.inner
            .lock()
            .map(|g| g.metrics.clone())
            .unwrap_or_default()
    }

    /// Enrich a read-only `RuntimeObservation` with the cached
    /// `last_verified_conversation_ref` for the exact same Session incarnation
    /// when the provider did not already populate one.
    pub fn enrich_observation(&self, provider_id: &str, observation: &mut RuntimeObservation) {
        if observation.last_verified_conversation_ref.is_some() {
            return;
        }
        let Ok(guard) = self.inner.lock() else {
            return;
        };
        let key = (
            observation.runtime_ref.target.session.clone(),
            provider_id.to_string(),
        );
        if let Some(entry) = guard.entries.get(&key) {
            if entry.session_instance_id == observation.runtime_ref.session_instance_id {
                observation.last_verified_conversation_ref = entry
                    .last_verified
                    .as_ref()
                    .map(|lv| lv.conversation_ref.clone());
            }
        }
    }

    /// Return currently verified live `#5707` bindings keyed by
    /// `provider_conversation_id` for enriching v3 read-model summaries.
    pub fn verified_bindings_for_provider(
        &self,
        provider_id: &str,
    ) -> HashMap<String, nession_protocol::contracts::coding_agent::ObservedBinding> {
        let mut out = HashMap::new();
        let Ok(guard) = self.inner.lock() else {
            return out;
        };
        for ((session_name, pid), entry) in &guard.entries {
            if pid != provider_id {
                continue;
            }
            let Some(emitted) = &entry.last_emitted else {
                continue;
            };
            if emitted.binding_state != "verified" {
                continue;
            }
            let Some(lv) = &entry.last_verified else {
                continue;
            };
            if entry.session_instance_id != emitted.session_instance_id {
                continue;
            }
            let session_ref = SessionRef {
                agent_id: self.agent_id.clone(),
                session: session_name.clone(),
            };
            let rt_ref = nession_coding_agent::RuntimeRef {
                target: session_ref.clone(),
                session_instance_id: entry.session_instance_id.clone(),
                runtime_instance_id: lv.runtime_instance_id.clone(),
                provider_id: provider_id.to_string(),
            };
            let rt_gen = self
                .service
                .runtime_generation(&self.agent_id, session_name, provider_id)
                .unwrap_or(1);
            out.insert(
                lv.conversation_ref.provider_conversation_id.clone(),
                nession_coding_agent::observed_binding_from_runtime(
                    &session_ref,
                    &entry.session_instance_id,
                    Some(&rt_ref),
                    rt_gen,
                    lv.observed_at.timestamp_millis(),
                ),
            );
        }
        out
    }

    /// Apply one observed `(session_name, live_instance_id, provider_id, discovery)`
    /// into the single projection cache and emit idempotent `#5581` events ONLY
    /// on genuine state transitions.
    pub fn apply_discovery(
        &self,
        session_name: &str,
        live_instance_id: &str,
        provider_id: &str,
        discovery: &Discovery,
        now_ms: i64,
    ) {
        enum PendingBindingEmit {
            Binding {
                event_type: SessionEventType,
                instance_id: String,
                conversation_id: Option<String>,
                storage_scope_id: Option<String>,
                runtime_instance_id: Option<String>,
                binding_state: &'static str,
                control_mode: Option<&'static str>,
                activity: &'static str,
                waiting_reason: Option<String>,
                binding_reason: Option<String>,
                freshness: &'static str,
                provenance: SessionEventProvenance,
            },
            AttentionRequired {
                instance_id: String,
                blocker_key: String,
                reason: SessionAttentionReason,
                reason_code: String,
                execution_ref: Option<String>,
            },
            AttentionResolved {
                instance_id: String,
                blocker_key: String,
                next_activity: &'static str,
                execution_ref: Option<String>,
                is_replacement: bool,
            },
        }

        let mut emits: Vec<PendingBindingEmit> = Vec::new();
        {
            let Ok(mut guard) = self.inner.lock() else {
                return;
            };
            let inner = &mut *guard;
            let key = (session_name.to_string(), provider_id.to_string());

            // Check instance fencing first when a concrete observation is present.
            if let Discovery::Present { observation } = discovery {
                if observation.runtime_ref.session_instance_id != live_instance_id {
                    inner.metrics.stale_instance_drops += 1;
                    return;
                }
            }

            let entry = inner
                .entries
                .entry(key)
                .or_insert_with(|| SessionProviderState::new(live_instance_id.to_string()));
            let metrics = &mut inner.metrics;

            // Session incarnation changed (same-name recreation): invalidate old binding & reset.
            if entry.session_instance_id != live_instance_id {
                let old_instance =
                    std::mem::replace(&mut entry.session_instance_id, live_instance_id.to_string());
                if let Some(prev) = entry.last_verified.take() {
                    emits.push(PendingBindingEmit::Binding {
                        event_type: SessionEventType::BindingInvalidated,
                        instance_id: old_instance,
                        conversation_id: Some(prev.conversation_ref.provider_conversation_id),
                        storage_scope_id: Some(prev.conversation_ref.scope.storage_scope_id),
                        runtime_instance_id: Some(prev.runtime_instance_id),
                        binding_state: "stale",
                        control_mode: None,
                        activity: "unknown",
                        waiting_reason: None,
                        binding_reason: Some("session_recreated".to_string()),
                        freshness: "stale",
                        provenance: SessionEventProvenance::Observed,
                    });
                    metrics.binding_invalidated_transitions += 1;
                }
                entry.last_emitted = None;
                entry.active_attention_key = None;
                entry.active_permission_refs.clear();
                entry.reconciled_empty_permissions = false;
                entry.consecutive_failures = 0;
                entry.backoff_until = None;
            }

            entry.consecutive_failures = 0;
            entry.backoff_until = None;
            entry.observation_seq = entry.observation_seq.saturating_add(1);

            let (
                next_key,
                obs_conv,
                obs_rt_id,
                obs_waiting_reason,
                obs_binding_reason,
                obs_control_mode,
                obs_activity_str,
                obs_freshness_str,
                obs_binding_state_str,
                obs_provenance,
                obs_exec_ref,
                obs_is_attention,
                obs_lag_ms,
            ) = match discovery {
                Discovery::Present { observation } => {
                    let (b_state, conv_ref) = match &observation.binding {
                        Binding::Verified { conversation_ref } => {
                            ("verified", Some(conversation_ref.clone()))
                        }
                        Binding::Unbound => ("unbound", None),
                        Binding::Stale => ("stale", None),
                        Binding::Ambiguous => ("ambiguous", None),
                        Binding::Unsupported => ("unsupported", None),
                    };
                    let act_str = activity_str(observation.activity);
                    let fresh_str = freshness_str(observation.freshness);
                    let proc_str = process_str(observation.process);
                    let ctrl_str = observation.control_mode.map(control_mode_str);
                    let lag = now_ms
                        .saturating_sub(observation.observed_at.timestamp_millis())
                        .max(0);
                    let is_attention = observation.activity == RuntimeActivity::Waiting
                        && observation.waiting_reason.as_deref().is_some_and(|r| {
                            r == "permission_required"
                                || r.starts_with("startup_")
                                || r == "user_input_required"
                        });
                    (
                        EmittedProjectionKey {
                            session_instance_id: live_instance_id.to_string(),
                            runtime_instance_id: Some(
                                observation.runtime_ref.runtime_instance_id.clone(),
                            ),
                            binding_state: b_state.to_string(),
                            conversation_id: conv_ref
                                .as_ref()
                                .map(|c| c.provider_conversation_id.clone()),
                            storage_scope_id: conv_ref
                                .as_ref()
                                .map(|c| c.scope.storage_scope_id.clone()),
                            process: proc_str.to_string(),
                            activity: act_str.to_string(),
                            waiting_reason: observation.waiting_reason.clone(),
                            binding_reason: observation.binding_reason.clone(),
                            control_mode: ctrl_str.map(str::to_string),
                            freshness: fresh_str.to_string(),
                        },
                        conv_ref,
                        Some(observation.runtime_ref.runtime_instance_id.clone()),
                        observation.waiting_reason.clone(),
                        observation.binding_reason.clone(),
                        ctrl_str,
                        act_str,
                        fresh_str,
                        b_state,
                        if matches!(
                            observation.source,
                            nession_coding_agent::ObservationSource::Provider
                        ) {
                            SessionEventProvenance::Native
                        } else {
                            SessionEventProvenance::Observed
                        },
                        observation.native_turn_ref.clone(),
                        is_attention,
                        Some(u64::try_from(lag).unwrap_or(0)),
                    )
                }
                Discovery::Absent => (
                    EmittedProjectionKey {
                        session_instance_id: live_instance_id.to_string(),
                        runtime_instance_id: None,
                        binding_state: "unbound".to_string(),
                        conversation_id: None,
                        storage_scope_id: None,
                        process: "not_running".to_string(),
                        activity: "unknown".to_string(),
                        waiting_reason: None,
                        binding_reason: Some("process_absent".to_string()),
                        control_mode: None,
                        freshness: "current".to_string(),
                    },
                    None,
                    None,
                    None,
                    Some("process_absent".to_string()),
                    None,
                    "unknown",
                    "current",
                    "unbound",
                    SessionEventProvenance::Observed,
                    None,
                    false,
                    None,
                ),
                Discovery::Ambiguous { .. } => (
                    EmittedProjectionKey {
                        session_instance_id: live_instance_id.to_string(),
                        runtime_instance_id: None,
                        binding_state: "ambiguous".to_string(),
                        conversation_id: None,
                        storage_scope_id: None,
                        process: "running".to_string(),
                        activity: "unknown".to_string(),
                        waiting_reason: None,
                        binding_reason: Some("multiple_candidates".to_string()),
                        control_mode: Some("observation_only".to_string()),
                        freshness: "current".to_string(),
                    },
                    None,
                    None,
                    None,
                    Some("multiple_candidates".to_string()),
                    Some("observation_only"),
                    "unknown",
                    "current",
                    "ambiguous",
                    SessionEventProvenance::Observed,
                    None,
                    false,
                    None,
                ),
                Discovery::Unknown => return,
            };

            if let Some(lag) = obs_lag_ms {
                metrics.observation_lag_ms_last = lag;
            }
            if next_key.binding_state != "verified" {
                if let Some(ref reason) = obs_binding_reason {
                    if metrics.unbound_reasons.len() < 64
                        || metrics.unbound_reasons.contains_key(reason)
                    {
                        *metrics.unbound_reasons.entry(reason.clone()).or_insert(0) += 1;
                    }
                }
            }

            // Reconcile attention state (independent from binding).
            // Skip generic `permission_required` when canonical `perm:` blockers
            // already represent this provider's pending requests (#5755).
            let suppressed_generic_perm = obs_waiting_reason.as_deref()
                == Some("permission_required")
                && !entry.active_permission_refs.is_empty();
            if obs_is_attention && !suppressed_generic_perm {
                if let Some(ref reason_code) = obs_waiting_reason {
                    let blocker_key = reason_code.clone();
                    if entry.active_attention_key.as_deref() != Some(blocker_key.as_str()) {
                        if let Some(old_key) =
                            entry.active_attention_key.replace(blocker_key.clone())
                        {
                            emits.push(PendingBindingEmit::AttentionResolved {
                                instance_id: live_instance_id.to_string(),
                                blocker_key: old_key,
                                next_activity: obs_activity_str,
                                execution_ref: obs_exec_ref.clone(),
                                is_replacement: true,
                            });
                        }
                        emits.push(PendingBindingEmit::AttentionRequired {
                            instance_id: live_instance_id.to_string(),
                            blocker_key,
                            reason: attention_reason_for(reason_code),
                            reason_code: reason_code.clone(),
                            execution_ref: obs_exec_ref,
                        });
                    }
                }
            } else if !obs_is_attention {
                if let Some(old_key) = entry.active_attention_key.take() {
                    emits.push(PendingBindingEmit::AttentionResolved {
                        instance_id: live_instance_id.to_string(),
                        blocker_key: old_key,
                        next_activity: obs_activity_str,
                        execution_ref: obs_exec_ref,
                        is_replacement: false,
                    });
                }
            }

            // Zero duplicate event emission on unchanged polls.
            if entry.last_emitted.as_ref() == Some(&next_key) {
                return;
            }

            let prev_verified_id = entry
                .last_emitted
                .as_ref()
                .and_then(|k| {
                    (k.binding_state == "verified")
                        .then_some(k.conversation_id.as_deref())
                        .flatten()
                })
                .map(str::to_string);
            let prev_verified_scope = entry
                .last_emitted
                .as_ref()
                .and_then(|k| {
                    (k.binding_state == "verified")
                        .then_some(k.storage_scope_id.as_deref())
                        .flatten()
                })
                .map(str::to_string);
            let had_any_verified = entry.last_verified.is_some();

            match obs_conv {
                Some(conv_ref) => {
                    let is_switch = prev_verified_id
                        .as_deref()
                        .is_some_and(|prev| prev != conv_ref.provider_conversation_id);
                    if is_switch {
                        emits.push(PendingBindingEmit::Binding {
                            event_type: SessionEventType::BindingInvalidated,
                            instance_id: live_instance_id.to_string(),
                            conversation_id: prev_verified_id.clone(),
                            storage_scope_id: prev_verified_scope,
                            runtime_instance_id: obs_rt_id.clone(),
                            binding_state: "stale",
                            control_mode: obs_control_mode,
                            activity: obs_activity_str,
                            waiting_reason: obs_waiting_reason.clone(),
                            binding_reason: Some("conversation_switched".to_string()),
                            freshness: obs_freshness_str,
                            provenance: obs_provenance,
                        });
                        metrics.binding_invalidated_transitions += 1;
                    }
                    let event_type =
                        if is_switch || (had_any_verified && prev_verified_id.is_none()) {
                            SessionEventType::BindingRestored
                        } else if prev_verified_id.is_some() {
                            // Metadata/activity/freshness changed while still bound to the same conversation.
                            SessionEventType::BindingRestored
                        } else {
                            SessionEventType::BindingEstablished
                        };
                    entry.last_verified = Some(LastVerifiedBinding {
                        conversation_ref: conv_ref.clone(),
                        runtime_instance_id: obs_rt_id.clone().unwrap_or_default(),
                        observed_at: Utc::now(),
                        invalidated_reason: None,
                    });
                    emits.push(PendingBindingEmit::Binding {
                        event_type,
                        instance_id: live_instance_id.to_string(),
                        conversation_id: Some(conv_ref.provider_conversation_id),
                        storage_scope_id: Some(conv_ref.scope.storage_scope_id),
                        runtime_instance_id: obs_rt_id,
                        binding_state: "verified",
                        control_mode: obs_control_mode,
                        activity: obs_activity_str,
                        waiting_reason: obs_waiting_reason,
                        binding_reason: obs_binding_reason.or_else(|| {
                            if is_switch {
                                Some("conversation_switched".to_string())
                            } else {
                                None
                            }
                        }),
                        freshness: obs_freshness_str,
                        provenance: obs_provenance,
                    });
                    metrics.binding_verified_transitions += 1;
                }
                None => {
                    if let Some(ref mut lv) = entry.last_verified {
                        if prev_verified_id.is_some() {
                            lv.invalidated_reason = obs_binding_reason.clone();
                        }
                    }
                    let event_type = SessionEventType::BindingInvalidated;
                    if prev_verified_id.is_some() {
                        metrics.binding_invalidated_transitions += 1;
                    }
                    // Suppress noise for brand-new Sessions that are simply `process_absent` with no prior state.
                    if matches!(discovery, Discovery::Absent) && entry.last_emitted.is_none() {
                        entry.last_emitted = Some(next_key);
                        return;
                    }
                    emits.push(PendingBindingEmit::Binding {
                        event_type,
                        instance_id: live_instance_id.to_string(),
                        conversation_id: prev_verified_id,
                        storage_scope_id: prev_verified_scope,
                        runtime_instance_id: obs_rt_id,
                        binding_state: obs_binding_state_str,
                        control_mode: obs_control_mode,
                        activity: obs_activity_str,
                        waiting_reason: obs_waiting_reason,
                        binding_reason: obs_binding_reason,
                        freshness: obs_freshness_str,
                        provenance: obs_provenance,
                    });
                }
            }

            entry.last_emitted = Some(next_key);
            metrics.emitted_events += u64::try_from(emits.len()).unwrap_or(0);
        }

        // Emit outside lock to avoid holding state mutex across outbox disk writes.
        for emit in emits {
            match emit {
                PendingBindingEmit::Binding {
                    event_type,
                    instance_id,
                    conversation_id,
                    storage_scope_id,
                    runtime_instance_id,
                    binding_state,
                    control_mode,
                    activity,
                    waiting_reason,
                    binding_reason,
                    freshness,
                    provenance,
                } => {
                    let emitted_id = self.event_producer.observe_binding_transition(
                        event_type,
                        session_name,
                        &instance_id,
                        provider_id,
                        conversation_id.as_deref(),
                        binding_reason.as_deref(),
                        storage_scope_id.as_deref(),
                        runtime_instance_id.as_deref(),
                        Some(binding_state),
                        control_mode,
                        Some(activity),
                        waiting_reason.as_deref(),
                        Some(freshness),
                        provenance,
                        now_ms,
                    );
                    if let Discovery::Present { observation } = discovery {
                        self.service.record_observed_transition(
                            &observation.runtime_ref.target,
                            provider_id,
                            observation,
                            emitted_id,
                        );
                    }
                }
                PendingBindingEmit::AttentionRequired {
                    instance_id,
                    blocker_key,
                    reason,
                    reason_code,
                    execution_ref,
                } => {
                    self.event_producer.observe_native_workload(
                        session_name,
                        &instance_id,
                        NativeWorkloadObservation::HumanBlocker {
                            source_kind: SessionEventSourceKind::Provider,
                            provider_id: provider_id.to_string(),
                            blocker_key,
                            reason,
                            severity: SessionAttentionSeverity::Urgent,
                            title: format!("{provider_id} requires attention ({reason_code})"),
                            summary: format!("Runtime is waiting on {reason_code}"),
                            reference: execution_ref.clone(),
                            execution_ref,
                        },
                        now_ms,
                    );
                }
                PendingBindingEmit::AttentionResolved {
                    instance_id,
                    blocker_key,
                    next_activity,
                    execution_ref,
                    is_replacement,
                } => {
                    let resolve_reason = match next_activity {
                        "busy" => "workload_resumed",
                        "idle" => "turn_completed",
                        _ => "waiting_cleared",
                    };
                    // Always close the observer's previously opened blocker even when
                    // `next_activity` transitions to `unknown` (#5830 SC-03).
                    self.event_producer.resolve_attention_blocker(
                        session_name,
                        &instance_id,
                        provider_id,
                        &blocker_key,
                        SessionAttentionStatus::Resolved,
                        resolve_reason,
                        now_ms,
                    );
                    if !is_replacement {
                        let obs = match next_activity {
                            "busy" => NativeWorkloadObservation::Running {
                                source_kind: SessionEventSourceKind::Provider,
                                provider_id: Some(provider_id.to_string()),
                                execution_ref,
                                summary: None,
                                recoverable: false,
                            },
                            "idle" => NativeWorkloadObservation::Idle {
                                source_kind: SessionEventSourceKind::Provider,
                                provider_id: Some(provider_id.to_string()),
                                execution_ref,
                                completed_turn: false,
                            },
                            _ => NativeWorkloadObservation::Unknown {
                                provider_id: Some(provider_id.to_string()),
                            },
                        };
                        self.event_producer.observe_native_workload(
                            session_name,
                            &instance_id,
                            obs,
                            now_ms,
                        );
                    }
                }
            }
        }
    }

    /// Re-emit the latest cached projection snapshot for all tracked Sessions
    /// (used on Server reconnect so projections converge without waiting for a change).
    pub fn invalidate_emitted_snapshots(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            for entry in guard.entries.values_mut() {
                entry.last_emitted = None;
                entry.reconciled_empty_permissions = false;
            }
        }
    }

    /// Retire Sessions that are no longer present in a complete tmux listing.
    pub fn retire_missing_sessions(&self, live_sessions: &HashMap<String, String>, now_ms: i64) {
        let mut invalidated = Vec::new();
        {
            let Ok(mut guard) = self.inner.lock() else {
                return;
            };
            let removed_keys: Vec<(String, String)> = guard
                .entries
                .keys()
                .filter(|(session_name, _)| !live_sessions.contains_key(session_name))
                .cloned()
                .collect();
            for key in removed_keys {
                if let Some(entry) = guard.entries.remove(&key) {
                    if let Some(lv) = entry.last_verified {
                        invalidated.push((
                            key.0,
                            entry.session_instance_id,
                            key.1,
                            lv.conversation_ref,
                            lv.runtime_instance_id,
                        ));
                        guard.metrics.binding_invalidated_transitions += 1;
                    }
                }
            }
        }
        for (session_name, instance_id, provider_id, conv_ref, rt_id) in invalidated {
            let _ = self.event_producer.observe_binding_transition(
                SessionEventType::BindingInvalidated,
                &session_name,
                &instance_id,
                &provider_id,
                Some(&conv_ref.provider_conversation_id),
                Some("session_terminated"),
                Some(&conv_ref.scope.storage_scope_id),
                Some(&rt_id),
                Some("stale"),
                None,
                Some("unknown"),
                None,
                Some("stale"),
                SessionEventProvenance::Observed,
                now_ms,
            );
        }
    }

    /// Synchronize canonical provider permissions into `CodingAgentService` and
    /// reconcile per-request `#5581` `perm:<permission_ref>` attention blockers
    /// with zero duplicate rows and no secrets/raw commands in event payloads (#5755).
    pub async fn sync_and_emit_permissions(
        &self,
        session_name: &str,
        instance_id: &str,
        provider_id: &str,
        discovery: &Discovery,
        now_ms: i64,
    ) {
        let target = SessionRef {
            agent_id: self.agent_id.clone(),
            session: session_name.to_string(),
        };
        let rt_gen = self
            .service
            .runtime_generation(&self.agent_id, session_name, provider_id)
            .unwrap_or(1);
        let active_perms = self
            .service
            .sync_provider_permissions(&target, instance_id, provider_id, rt_gen, discovery, now_ms)
            .await;
        let next_refs: BTreeSet<String> = active_perms
            .iter()
            .map(|p| p.permission_ref.clone())
            .collect();
        let verified_empty_obs = match discovery {
            Discovery::Present { observation }
                if next_refs.is_empty()
                    && matches!(
                        observation.activity,
                        RuntimeActivity::Busy | RuntimeActivity::Idle
                    )
                    && observation.waiting_reason.is_none()
                    && observation.freshness == Freshness::Current =>
            {
                Some((
                    observation.activity == RuntimeActivity::Busy,
                    SystemTime::from(observation.observed_at),
                ))
            }
            _ => None,
        };
        let (to_resolve, cleared_generic_key, emit_empty_reconcile) = {
            let Ok(mut guard) = self.inner.lock() else {
                return;
            };
            let entry = guard
                .entries
                .entry((session_name.to_string(), provider_id.to_string()))
                .or_insert_with(|| SessionProviderState::new(instance_id.to_string()));
            if entry.session_instance_id != instance_id {
                return;
            }
            let prev_refs = std::mem::replace(&mut entry.active_permission_refs, next_refs.clone());
            let resolved: Vec<String> = prev_refs.difference(&next_refs).cloned().collect();
            let cleared_generic = if !next_refs.is_empty()
                && entry.active_attention_key.as_deref() == Some("permission_required")
            {
                entry.active_attention_key.take()
            } else {
                None
            };
            let emit_empty = if !next_refs.is_empty() {
                entry.reconciled_empty_permissions = false;
                None
            } else if let Some((is_busy, obs_time)) = verified_empty_obs {
                if !entry.reconciled_empty_permissions {
                    entry.reconciled_empty_permissions = true;
                    Some((is_busy, obs_time))
                } else {
                    None
                }
            } else {
                None
            };
            (resolved, cleared_generic, emit_empty)
        };
        if let Some(old_key) = cleared_generic_key {
            self.event_producer.resolve_attention_blocker(
                session_name,
                instance_id,
                provider_id,
                &old_key,
                SessionAttentionStatus::Resolved,
                "superseded_by_canonical_permission",
                now_ms,
            );
        }
        for pref in to_resolve {
            self.event_producer.resolve_attention_blocker(
                session_name,
                instance_id,
                provider_id,
                &format!("perm:{pref}"),
                SessionAttentionStatus::Resolved,
                "permission_cleared",
                now_ms,
            );
        }
        if let Some((is_busy, _)) = emit_empty_reconcile {
            self.event_producer.emit_permissions_reconciled_empty(
                session_name,
                instance_id,
                provider_id,
                is_busy,
                now_ms,
            );
        }
        if let Some((_, obs_time)) = verified_empty_obs {
            let osc_store = self
                .osc7501_store
                .lock()
                .ok()
                .and_then(|guard| guard.clone());
            if let Some(store) = osc_store {
                let _ = store.retire_stale_blocked_for_session(
                    session_name,
                    instance_id,
                    provider_id,
                    obs_time,
                );
            }
        }
        for perm in active_perms {
            let summary: String = perm
                .action_description
                .chars()
                .filter(|c| !c.is_control())
                .take(160)
                .collect();
            let safe_summary = if summary.trim().is_empty() {
                "Approval required".to_string()
            } else {
                summary
            };
            self.event_producer.observe_native_workload(
                session_name,
                instance_id,
                NativeWorkloadObservation::HumanBlocker {
                    source_kind: SessionEventSourceKind::Provider,
                    provider_id: provider_id.to_string(),
                    blocker_key: format!("perm:{}", perm.permission_ref),
                    reason: SessionAttentionReason::Approval,
                    severity: SessionAttentionSeverity::Urgent,
                    title: format!("{provider_id} permission required"),
                    summary: safe_summary,
                    reference: Some(perm.permission_ref),
                    execution_ref: perm.turn_ref.map(|t| t.turn_id),
                },
                now_ms,
            );
        }
    }

    /// Reconcile a single live Session across all registered providers.
    pub async fn reconcile_session(&self, session_name: &str, instance_id: &str, force: bool) {
        if !force {
            let backed_off = self.inner.lock().ok().is_some_and(|guard| {
                guard.entries.iter().any(|((s, _), e)| {
                    s == session_name && e.backoff_until.is_some_and(|t| Instant::now() < t)
                })
            });
            if backed_off {
                return;
            }
        }

        let started = Instant::now();
        let target = SessionRef {
            agent_id: self.agent_id.clone(),
            session: session_name.to_string(),
        };
        let result = self.service.status(&target, None).await;
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(0);
        let now_ms = Utc::now().timestamp_millis();

        match result {
            Ok(statuses) => {
                if let Ok(mut guard) = self.inner.lock() {
                    guard.metrics.reconcile_runs += 1;
                    guard.metrics.last_reconcile_duration_ms = elapsed_ms;
                    guard.metrics.max_reconcile_duration_ms =
                        guard.metrics.max_reconcile_duration_ms.max(elapsed_ms);
                }
                for (provider_id, discovery) in statuses {
                    self.apply_discovery(
                        session_name,
                        instance_id,
                        &provider_id,
                        &discovery,
                        now_ms,
                    );
                    self.sync_and_emit_permissions(
                        session_name,
                        instance_id,
                        &provider_id,
                        &discovery,
                        now_ms,
                    )
                    .await;
                }
            }
            Err(err) => {
                debug!(
                    session = %session_name,
                    error = %err,
                    "coding-agent observer reconcile failed; applying backoff"
                );
                if let Ok(mut guard) = self.inner.lock() {
                    guard.metrics.reconcile_runs += 1;
                    guard.metrics.reconcile_errors += 1;
                    guard.metrics.last_reconcile_duration_ms = elapsed_ms;
                    let key = (session_name.to_string(), "*".to_string());
                    let entry = guard
                        .entries
                        .entry(key)
                        .or_insert_with(|| SessionProviderState::new(instance_id.to_string()));
                    entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
                    let shift = entry.consecutive_failures.min(4);
                    let delay = (MIN_BACKOFF * (1u32 << shift)).min(MAX_BACKOFF);
                    entry.backoff_until = Some(Instant::now() + delay);
                }
            }
        }
    }

    /// Reconcile every live primary Session under the global concurrency bound.
    pub async fn reconcile_all(self: &Arc<Self>, reason: &'static str, force: bool) {
        let Ok(sessions) = self.tmux.tmux_dep().ops().list_sessions_observing().await else {
            // Failed tmux listing is never treated as "all Sessions are gone".
            return;
        };
        let mut live: HashMap<String, String> = HashMap::new();
        for s in sessions {
            if let Some(inst) = s.instance_id.filter(|v| !v.trim().is_empty()) {
                live.insert(s.name, inst);
            }
        }
        let now_ms = Utc::now().timestamp_millis();
        self.retire_missing_sessions(&live, now_ms);
        if force {
            self.invalidate_emitted_snapshots();
        }
        if live.is_empty() {
            return;
        }

        let mut handles = Vec::with_capacity(live.len());
        for (session_name, instance_id) in live {
            let permit = Arc::clone(&self.concurrency).acquire_owned().await;
            let Ok(permit) = permit else { break };
            let observer = Arc::clone(self);
            handles.push(tokio::spawn(async move {
                let _permit = permit;
                observer
                    .reconcile_session(&session_name, &instance_id, force)
                    .await;
            }));
        }
        for h in handles {
            let _ = h.await;
        }
        let metrics = self.metrics();
        debug!(
            reason,
            reconcile_runs = metrics.reconcile_runs,
            emitted_events = metrics.emitted_events,
            last_ms = metrics.last_reconcile_duration_ms,
            "coding-agent observer sweep completed"
        );
    }

    async fn run_loop(
        self: Arc<Self>,
        mut rx: mpsc::Receiver<CodingAgentReconcileTrigger>,
        tx: mpsc::Sender<CodingAgentReconcileTrigger>,
        periodic_interval: Duration,
        hook_stat_interval: Duration,
    ) {
        // Initial startup sweep: discover surviving manual CLIs, reattach surviving Codex App Servers,
        // and surface orphaned AGY/Claude restart metadata without waiting for any external client.
        self.reconcile_all("startup", false).await;

        let mut periodic = tokio::time::interval(periodic_interval);
        periodic.tick().await;
        let mut hook_tick = tokio::time::interval(hook_stat_interval);
        hook_tick.tick().await;
        let mut last_stamps: HashMap<PathBuf, FileStamp> = HashMap::new();

        loop {
            tokio::select! {
                Some(trigger) = rx.recv() => {
                    let mut sessions = HashSet::new();
                    let mut reconcile_all_reason: Option<&'static str> = None;
                    match trigger {
                        CodingAgentReconcileTrigger::SessionChanged(name) => {
                            sessions.insert(name);
                        }
                        CodingAgentReconcileTrigger::ReconcileAll { reason } => {
                            reconcile_all_reason = Some(reason);
                        }
                    }
                    // Coalesce any additional pending triggers already queued.
                    while let Ok(extra) = rx.try_recv() {
                        self.record_coalesced_trigger();
                        match extra {
                            CodingAgentReconcileTrigger::SessionChanged(name) => {
                                sessions.insert(name);
                            }
                            CodingAgentReconcileTrigger::ReconcileAll { reason } => {
                                reconcile_all_reason = Some(reason);
                            }
                        }
                    }
                    if let Some(reason) = reconcile_all_reason {
                        let force = reason == "reconnect";
                        self.reconcile_all(reason, force).await;
                    } else if !sessions.is_empty() {
                        let Ok(listed) = self.tmux.tmux_dep().ops().list_sessions_observing().await else {
                            continue;
                        };
                        let live: HashMap<String, String> = listed
                            .into_iter()
                            .filter_map(|s| s.instance_id.filter(|v| !v.is_empty()).map(|i| (s.name, i)))
                            .collect();
                        let mut handles = Vec::new();
                        for name in sessions {
                            let Some(inst) = live.get(&name).cloned() else {
                                continue;
                            };
                            let Ok(permit) = Arc::clone(&self.concurrency).acquire_owned().await else {
                                break;
                            };
                            let observer = Arc::clone(&self);
                            handles.push(tokio::spawn(async move {
                                let _permit = permit;
                                observer.reconcile_session(&name, &inst, true).await;
                            }));
                        }
                        for h in handles {
                            let _ = h.await;
                        }
                    }
                }
                _ = hook_tick.tick() => {
                    // Lightweight metadata-only stat watcher on active Sessions' hook binding files.
                    let Ok(listed) = self.tmux.tmux_dep().ops().list_sessions_observing().await else {
                        continue;
                    };
                    let mut current_paths = HashSet::new();
                    let mut changed_sessions = Vec::new();
                    for s in listed {
                        let Some(inst) = s.instance_id.as_deref().filter(|v| !v.is_empty()) else {
                            continue;
                        };
                        let mut paths = Vec::new();
                        if let Some(p) = crate::agy_binding::history_file_for(&s.name, inst) {
                            paths.push(p);
                        }
                        if let Some(p) = crate::claude_binding::file_for(&s.name, inst) {
                            paths.push(p);
                        }
                        if let Some(p) = crate::claude_binding::history_file_for(&s.name, inst) {
                            paths.push(p);
                        }
                        let mut session_dirty = false;
                        for path in paths {
                            let Ok(meta) = std::fs::metadata(&path) else {
                                continue;
                            };
                            let stamp = FileStamp {
                                len: meta.len(),
                                modified: meta.modified().ok(),
                            };
                            current_paths.insert(path.clone());
                            if last_stamps.get(&path) != Some(&stamp) {
                                last_stamps.insert(path, stamp);
                                session_dirty = true;
                            }
                        }
                        if session_dirty {
                            changed_sessions.push(s.name);
                        }
                    }
                    last_stamps.retain(|path, _| current_paths.contains(path));
                    for name in changed_sessions {
                        let _ = tx.try_send(CodingAgentReconcileTrigger::SessionChanged(name));
                    }
                }
                _ = periodic.tick() => {
                    self.reconcile_all("periodic", false).await;
                }
            }
        }
    }
}

fn activity_str(activity: RuntimeActivity) -> &'static str {
    match activity {
        RuntimeActivity::Busy => "busy",
        RuntimeActivity::Idle => "idle",
        RuntimeActivity::Waiting => "waiting",
        RuntimeActivity::Unknown => "unknown",
    }
}

fn freshness_str(freshness: Freshness) -> &'static str {
    match freshness {
        Freshness::Current => "current",
        Freshness::Stale => "stale",
        Freshness::Unknown => "unknown",
    }
}

fn process_str(process: ProcessPresence) -> &'static str {
    match process {
        ProcessPresence::Running => "running",
        ProcessPresence::NotRunning => "not_running",
        ProcessPresence::Unknown => "unknown",
    }
}

fn control_mode_str(mode: RuntimeControlMode) -> &'static str {
    match mode {
        RuntimeControlMode::NativeManaged => "native_managed",
        RuntimeControlMode::ObservationOnly => "observation_only",
    }
}

fn attention_reason_for(reason_code: &str) -> SessionAttentionReason {
    match reason_code {
        "permission_required" | "startup_trust" => SessionAttentionReason::Approval,
        "startup_authentication" => SessionAttentionReason::Auth,
        "startup_update" => SessionAttentionReason::Update,
        _ => SessionAttentionReason::Input,
    }
}

/// Helper used by `runtime.rs` to log plugin installation status and increment metrics.
pub fn note_plugin_install_outcome(
    observer: &CodingAgentObserver,
    provider: &str,
    ok: bool,
    detail: &str,
) {
    if ok {
        info!(provider, detail, "coding-agent observation plugin ready");
    } else {
        observer.record_hook_install_failure();
        info!(
            provider,
            detail, "coding-agent observation plugin unavailable"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::events::SessionEventOutbox;
    use nession_coding_agent::{
        HistoryScope, HistoryScopeResolver, HistorySelector, ObservationSource, Refusal, RuntimeRef,
    };
    use nession_protocol::contracts::session::v1::SessionEventDetail;

    struct EmptyScopeResolver;

    #[async_trait::async_trait]
    impl HistoryScopeResolver for EmptyScopeResolver {
        async fn resolve(
            &self,
            _agent_id: &str,
            _provider_id: &str,
            _selector: HistorySelector<'_>,
        ) -> Result<HistoryScope, Refusal> {
            Err(Refusal::NotFound)
        }
    }

    fn make_observer() -> (Arc<CodingAgentObserver>, Arc<SessionEventOutbox>) {
        let outbox = SessionEventOutbox::in_memory("agent-1");
        let producer = Arc::new(SessionEventProducer::new(Arc::clone(&outbox)));
        let tmux = Arc::new(SessionManager::new());
        let service = Arc::new(
            CodingAgentService::new("agent-1", vec![], Arc::new(EmptyScopeResolver))
                .expect("build service"),
        );
        let observer = CodingAgentObserver::new("agent-1", tmux, service, producer);
        (observer, outbox)
    }

    fn make_obs(
        session: &str,
        instance_id: &str,
        provider_id: &str,
        conv_id: Option<&str>,
        activity: RuntimeActivity,
        waiting_reason: Option<&str>,
        binding_reason: Option<&str>,
    ) -> RuntimeObservation {
        let binding = match conv_id {
            Some(id) => Binding::Verified {
                conversation_ref: ConversationRef {
                    scope: HistoryScope {
                        agent_id: "agent-1".into(),
                        provider_id: provider_id.into(),
                        storage_scope_id: "scope-1".into(),
                    },
                    provider_conversation_id: id.into(),
                },
            },
            None => Binding::Unbound,
        };
        RuntimeObservation {
            runtime_ref: RuntimeRef {
                target: SessionRef {
                    agent_id: "agent-1".into(),
                    session: session.into(),
                },
                session_instance_id: instance_id.into(),
                runtime_instance_id: format!("rt-{instance_id}"),
                provider_id: provider_id.into(),
            },
            process: ProcessPresence::Running,
            activity,
            waiting_reason: waiting_reason.map(str::to_string),
            native_turn_ref: None,
            binding,
            observed_at: Utc::now(),
            source: ObservationSource::Provider,
            freshness: Freshness::Current,
            control_mode: Some(RuntimeControlMode::ObservationOnly),
            recovery_hint: None,
            control_transport: None,
            delivery_guarantee: None,
            binding_reason: binding_reason.map(str::to_string),
            last_verified_conversation_ref: None,
        }
    }

    #[test]
    fn observer_deduplicates_fences_switches_preserves_last_verified_and_resolves_attention() {
        let (observer, outbox) = make_observer();

        // 1. Verified binding emits once; identical poll emits zero duplicates.
        let d1 = Discovery::Present {
            observation: Box::new(make_obs(
                "s1",
                "inst-1",
                "agy",
                Some("conv-a"),
                RuntimeActivity::Idle,
                None,
                None,
            )),
        };
        observer.apply_discovery("s1", "inst-1", "agy", &d1, 1_000);
        let first_count = outbox.health().pending_events;
        assert_eq!(first_count, 1);
        observer.apply_discovery("s1", "inst-1", "agy", &d1, 1_100);
        assert_eq!(outbox.health().pending_events, first_count);

        // 2. Second Session in same cwd is completely isolated.
        let d2 = Discovery::Present {
            observation: Box::new(make_obs(
                "s2",
                "inst-2",
                "agy",
                Some("conv-b"),
                RuntimeActivity::Idle,
                None,
                None,
            )),
        };
        observer.apply_discovery("s2", "inst-2", "agy", &d2, 1_200);
        assert_eq!(outbox.health().pending_events, 2);

        // 3. Stale instance observation is dropped and counted.
        let stale = Discovery::Present {
            observation: Box::new(make_obs(
                "s1",
                "inst-old",
                "agy",
                Some("conv-stale"),
                RuntimeActivity::Busy,
                None,
                None,
            )),
        };
        observer.apply_discovery("s1", "inst-1", "agy", &stale, 1_300);
        assert_eq!(observer.metrics().stale_instance_drops, 1);
        assert_eq!(outbox.health().pending_events, 2);

        // 4. Attention required emits single `agy:permission_required` ref;
        //    transitioning to Busy resolves it cleanly.
        let d_wait = Discovery::Present {
            observation: Box::new(make_obs(
                "s1",
                "inst-1",
                "agy",
                Some("conv-a"),
                RuntimeActivity::Waiting,
                Some("permission_required"),
                None,
            )),
        };
        observer.apply_discovery("s1", "inst-1", "agy", &d_wait, 1_400);
        let batch = outbox.next_ready_batch(16);
        let attn_evt = batch
            .iter()
            .find(|e| e.event_type == SessionEventType::AttentionRequired)
            .expect("attention required emitted");
        match &attn_evt.detail {
            SessionEventDetail::AttentionRequired { attention_ref, .. } => {
                assert_eq!(attention_ref, "agy:permission_required");
            }
            other => panic!("unexpected detail: {other:?}"),
        }

        let d_busy = Discovery::Present {
            observation: Box::new(make_obs(
                "s1",
                "inst-1",
                "agy",
                Some("conv-a"),
                RuntimeActivity::Busy,
                None,
                None,
            )),
        };
        observer.apply_discovery("s1", "inst-1", "agy", &d_busy, 1_500);
        outbox.reset_in_flight_for_reconnect();
        let batch = outbox.next_ready_batch(32);
        assert!(
            batch
                .iter()
                .any(|e| e.event_type == SessionEventType::AttentionResolved),
            "transitioning from waiting -> busy must resolve open attention"
        );

        // 5. In-process conversation switch emits Invalidated + Restored.
        let d_switch = Discovery::Present {
            observation: Box::new(make_obs(
                "s1",
                "inst-1",
                "agy",
                Some("conv-c"),
                RuntimeActivity::Idle,
                None,
                None,
            )),
        };
        observer.apply_discovery("s1", "inst-1", "agy", &d_switch, 1_600);
        let m = observer.metrics();
        assert!(m.binding_invalidated_transitions >= 1);

        // 6. Process absent preserves last_verified_conversation_ref for same incarnation.
        observer.apply_discovery("s1", "inst-1", "agy", &Discovery::Absent, 1_700);
        let mut enriched = make_obs(
            "s1",
            "inst-1",
            "agy",
            None,
            RuntimeActivity::Unknown,
            None,
            Some("process_absent"),
        );
        observer.enrich_observation("agy", &mut enriched);
        assert_eq!(
            enriched
                .last_verified_conversation_ref
                .as_ref()
                .map(|c| c.provider_conversation_id.as_str()),
            Some("conv-c")
        );

        // 7. Reconnect invalidation forces re-emit on next unchanged poll.
        let before_reconnect = outbox.health().pending_events;
        observer.invalidate_emitted_snapshots();
        observer.apply_discovery("s2", "inst-2", "agy", &d2, 1_800);
        assert!(outbox.health().pending_events > before_reconnect);

        // 8. Same-name recreation invalidates old incarnation and clears last_verified.
        let recreated = Discovery::Present {
            observation: Box::new(make_obs(
                "s1",
                "inst-recreated",
                "agy",
                None,
                RuntimeActivity::Unknown,
                None,
                Some("pre_first_turn"),
            )),
        };
        observer.apply_discovery("s1", "inst-recreated", "agy", &recreated, 1_900);
        let mut check_recreated = make_obs(
            "s1",
            "inst-recreated",
            "agy",
            None,
            RuntimeActivity::Unknown,
            None,
            Some("pre_first_turn"),
        );
        observer.enrich_observation("agy", &mut check_recreated);
        assert_eq!(check_recreated.last_verified_conversation_ref, None);
    }

    #[test]
    fn handle_triggers_coalescing_and_plugin_install_metrics() {
        let (observer, _outbox) = make_observer();
        let (handle, mut rx) = observer.handle_without_loop();
        assert!(Arc::ptr_eq(handle.observer(), &observer));

        // Empty session name is a no-op.
        handle.notify_session_changed("");
        assert!(rx.try_recv().is_err());

        handle.notify_session_changed("work");
        assert_eq!(
            rx.try_recv().expect("session changed"),
            CodingAgentReconcileTrigger::SessionChanged("work".into())
        );

        handle.notify_reconcile_all("reconnect");
        assert_eq!(
            rx.try_recv().expect("reconcile all"),
            CodingAgentReconcileTrigger::ReconcileAll {
                reason: "reconnect"
            }
        );

        // Fill bounded channel to exercise coalesced counter.
        for i in 0..TRIGGER_CHANNEL_CAPACITY + 4 {
            handle.notify_session_changed(&format!("s-{i}"));
        }
        handle.notify_reconcile_all("overflow");
        assert!(observer.metrics().coalesced_triggers >= 5);

        note_plugin_install_outcome(&observer, "agy", true, "ready");
        assert_eq!(observer.metrics().hook_install_failures, 0);
        note_plugin_install_outcome(&observer, "claude-code", false, "missing binary");
        assert_eq!(observer.metrics().hook_install_failures, 1);
    }

    #[test]
    fn apply_discovery_covers_all_binding_freshness_process_control_and_attention_states() {
        let (observer, outbox) = make_observer();

        // First-seen Absent is suppressed (no noisy event).
        observer.apply_discovery("fresh", "inst-f", "agy", &Discovery::Absent, 1_000);
        assert_eq!(outbox.health().pending_events, 0);

        // Unknown discovery is ignored without emitting.
        observer.apply_discovery("fresh", "inst-f", "agy", &Discovery::Unknown, 1_050);
        assert_eq!(outbox.health().pending_events, 0);

        // Ambiguous discovery emits ambiguous binding with multiple_candidates.
        observer.apply_discovery(
            "amb",
            "inst-a",
            "agy",
            &Discovery::Ambiguous {
                observations: vec![],
            },
            1_100,
        );
        assert_eq!(outbox.health().pending_events, 1);
        assert_eq!(
            observer
                .metrics()
                .unbound_reasons
                .get("multiple_candidates"),
            Some(&1)
        );

        // Exercise Binding::Stale/Ambiguous/Unsupported, Freshness::Stale/Unknown,
        // ProcessPresence::NotRunning/Unknown, NativeManaged, ProcessProbe.
        for (idx, (binding, freshness, process, control_mode, source, reason)) in [
            (
                Binding::Stale,
                Freshness::Stale,
                ProcessPresence::NotRunning,
                RuntimeControlMode::NativeManaged,
                ObservationSource::ProcessProbe,
                "orphaned_on_restart",
            ),
            (
                Binding::Ambiguous,
                Freshness::Unknown,
                ProcessPresence::Unknown,
                RuntimeControlMode::ObservationOnly,
                ObservationSource::Provider,
                "multiple_candidates",
            ),
            (
                Binding::Unsupported,
                Freshness::Current,
                ProcessPresence::Running,
                RuntimeControlMode::ObservationOnly,
                ObservationSource::Provider,
                "unsupported_manual_correlation",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let obs = RuntimeObservation {
                runtime_ref: RuntimeRef {
                    target: SessionRef {
                        agent_id: "agent-1".into(),
                        session: "matrix".into(),
                    },
                    session_instance_id: "inst-m".into(),
                    runtime_instance_id: format!("rt-m-{idx}"),
                    provider_id: "agy".into(),
                },
                process,
                activity: RuntimeActivity::Unknown,
                waiting_reason: None,
                native_turn_ref: None,
                binding,
                observed_at: Utc::now(),
                source,
                freshness,
                control_mode: Some(control_mode),
                recovery_hint: None,
                control_transport: None,
                delivery_guarantee: None,
                binding_reason: Some(reason.into()),
                last_verified_conversation_ref: None,
            };
            observer.apply_discovery(
                "matrix",
                "inst-m",
                "agy",
                &Discovery::Present {
                    observation: Box::new(obs),
                },
                2_000 + i64::try_from(idx).unwrap_or(0),
            );
        }
        assert!(outbox.health().pending_events >= 4);

        // Verify AttentionResolved cleanly in a fresh outbox (independent of 16-event batch cap).
        let (attn_obs, attn_outbox) = make_observer();
        for (idx, reason_code) in [
            "startup_trust",
            "startup_authentication",
            "startup_update",
            "user_input_required",
        ]
        .into_iter()
        .enumerate()
        {
            let d = Discovery::Present {
                observation: Box::new(make_obs(
                    "attn",
                    "inst-attn",
                    "agy",
                    Some("conv-attn"),
                    RuntimeActivity::Waiting,
                    Some(reason_code),
                    None,
                )),
            };
            attn_obs.apply_discovery(
                "attn",
                "inst-attn",
                "agy",
                &d,
                3_000 + i64::try_from(idx).unwrap_or(0),
            );
        }
        // Resolve to Idle.
        let d_idle = Discovery::Present {
            observation: Box::new(make_obs(
                "attn",
                "inst-attn",
                "agy",
                Some("conv-attn"),
                RuntimeActivity::Idle,
                None,
                None,
            )),
        };
        attn_obs.apply_discovery("attn", "inst-attn", "agy", &d_idle, 3_100);
        // Re-open and resolve to Unknown.
        let d_wait = Discovery::Present {
            observation: Box::new(make_obs(
                "attn",
                "inst-attn",
                "agy",
                Some("conv-attn"),
                RuntimeActivity::Waiting,
                Some("permission_required"),
                None,
            )),
        };
        attn_obs.apply_discovery("attn", "inst-attn", "agy", &d_wait, 3_200);
        let d_unk = Discovery::Present {
            observation: Box::new(make_obs(
                "attn",
                "inst-attn",
                "agy",
                Some("conv-attn"),
                RuntimeActivity::Unknown,
                None,
                None,
            )),
        };
        attn_obs.apply_discovery("attn", "inst-attn", "agy", &d_unk, 3_300);

        let batch = attn_outbox.next_ready_batch(64);
        assert!(batch
            .iter()
            .any(|e| e.event_type == SessionEventType::AttentionResolved));
    }

    #[test]
    fn retire_missing_sessions_invalidates_only_absent_verified_sessions() {
        let (observer, outbox) = make_observer();
        let d_keep = Discovery::Present {
            observation: Box::new(make_obs(
                "keep",
                "inst-keep",
                "agy",
                Some("conv-keep"),
                RuntimeActivity::Idle,
                None,
                None,
            )),
        };
        let d_gone = Discovery::Present {
            observation: Box::new(make_obs(
                "gone",
                "inst-gone",
                "agy",
                Some("conv-gone"),
                RuntimeActivity::Idle,
                None,
                None,
            )),
        };
        observer.apply_discovery("keep", "inst-keep", "agy", &d_keep, 1_000);
        observer.apply_discovery("gone", "inst-gone", "agy", &d_gone, 1_000);
        let before = observer.metrics().binding_invalidated_transitions;

        let mut live = HashMap::new();
        live.insert("keep".to_string(), "inst-keep".to_string());
        observer.retire_missing_sessions(&live, 2_000);

        assert_eq!(
            observer.metrics().binding_invalidated_transitions,
            before + 1
        );
        let batch = outbox.next_ready_batch(16);
        assert!(batch.iter().any(|e| {
            e.session_name == "gone" && e.event_type == SessionEventType::BindingInvalidated
        }));
    }

    struct StubProvider {
        fail: std::sync::atomic::AtomicBool,
    }

    #[async_trait::async_trait]
    impl nession_coding_agent::Provider for StubProvider {
        fn descriptor(&self) -> nession_coding_agent::ProviderDescriptor {
            nession_coding_agent::ProviderDescriptor {
                provider_id: "agy".into(),
                display_name: "AGY Stub".into(),
            }
        }

        async fn status(&self, session: &SessionRef) -> Result<Discovery, Refusal> {
            if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(Refusal::Unavailable);
            }
            Ok(Discovery::Present {
                observation: Box::new(make_obs(
                    &session.session,
                    "inst-live",
                    "agy",
                    Some("conv-stub-1"),
                    RuntimeActivity::Busy,
                    None,
                    None,
                )),
            })
        }

        async fn enter(
            &self,
            _target: &nession_coding_agent::EnterTarget,
        ) -> Result<nession_coding_agent::EnterOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }

        async fn submit(
            &self,
            _target: &nession_coding_agent::GuardedRuntime,
            _prompt: &str,
        ) -> nession_coding_agent::SubmitOutcome {
            nession_coding_agent::SubmitOutcome::RefusedBeforeSend {
                reason: Refusal::Unsupported,
            }
        }

        async fn cancel(
            &self,
            _target: &nession_coding_agent::CancelTarget,
        ) -> Result<nession_coding_agent::CancelOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }

        async fn exit(
            &self,
            _target: &nession_coding_agent::GuardedRuntime,
        ) -> Result<nession_coding_agent::ExitOutcome, Refusal> {
            Err(Refusal::Unsupported)
        }

        async fn conversations(
            &self,
            _scope: &HistoryScope,
        ) -> Result<nession_coding_agent::HistorySnapshot, Refusal> {
            Err(Refusal::Unsupported)
        }

        async fn messages(
            &self,
            _conversation: &ConversationRef,
        ) -> Result<nession_coding_agent::MessageSnapshot, Refusal> {
            Err(Refusal::Unsupported)
        }
    }

    #[tokio::test]
    async fn reconcile_session_emits_on_success_and_backs_off_on_error() {
        let outbox = SessionEventOutbox::in_memory("agent-1");
        let producer = Arc::new(SessionEventProducer::new(Arc::clone(&outbox)));
        let tmux = Arc::new(SessionManager::new());
        let stub = Arc::new(StubProvider {
            fail: std::sync::atomic::AtomicBool::new(false),
        });
        let service = Arc::new(
            CodingAgentService::new(
                "agent-1",
                vec![stub.clone() as Arc<dyn nession_coding_agent::Provider>],
                Arc::new(EmptyScopeResolver),
            )
            .expect("service"),
        );
        let observer = CodingAgentObserver::new("agent-1", tmux, service, producer);

        // Success path emits verified binding.
        observer.reconcile_session("s1", "inst-live", false).await;
        assert_eq!(observer.metrics().reconcile_runs, 1);
        assert_eq!(observer.metrics().reconcile_errors, 0);
        assert_eq!(observer.metrics().binding_verified_transitions, 1);

        // Provider failure inside wildcard status() degrades honestly to Unknown
        // without crashing or emitting a false verified transition.
        stub.fail.store(true, std::sync::atomic::Ordering::SeqCst);
        observer.reconcile_session("s1", "inst-live", false).await;
        assert_eq!(observer.metrics().reconcile_runs, 2);
        assert_eq!(observer.metrics().binding_verified_transitions, 1);

        // Service-level error (empty session name) increments errors and engages backoff.
        observer.reconcile_session("", "inst-live", false).await;
        assert_eq!(observer.metrics().reconcile_runs, 3);
        assert_eq!(observer.metrics().reconcile_errors, 1);

        // Non-forced reconcile is skipped while backed off.
        observer.reconcile_session("", "inst-live", false).await;
        assert_eq!(observer.metrics().reconcile_runs, 3);

        // Forced reconcile overrides backoff.
        observer.reconcile_session("", "inst-live", true).await;
        assert_eq!(observer.metrics().reconcile_runs, 4);
    }

    #[tokio::test]
    async fn unknown_transition_always_resolves_opened_blocker_and_empty_permissions_reconcile() {
        use nession_protocol::contracts::session::v1::SessionEventDetail;

        let outbox = SessionEventOutbox::in_memory("agent-1");
        let producer = Arc::new(SessionEventProducer::new(Arc::clone(&outbox)));
        let tmux = Arc::new(SessionManager::new());
        let stub = Arc::new(StubProvider {
            fail: std::sync::atomic::AtomicBool::new(false),
        });
        let service = Arc::new(
            CodingAgentService::new(
                "agent-1",
                vec![stub as Arc<dyn nession_coding_agent::Provider>],
                Arc::new(EmptyScopeResolver),
            )
            .expect("service"),
        );
        let observer = CodingAgentObserver::new("agent-1", tmux, service, producer);

        let make_obs =
            |activity: RuntimeActivity, waiting_reason: Option<&str>| Discovery::Present {
                observation: Box::new(RuntimeObservation {
                    runtime_ref: nession_coding_agent::RuntimeRef {
                        target: SessionRef {
                            agent_id: "agent-1".to_string(),
                            session: "s1".to_string(),
                        },
                        session_instance_id: "inst-u1".to_string(),
                        runtime_instance_id: "rt-u1".to_string(),
                        provider_id: "stub".to_string(),
                    },
                    process: ProcessPresence::Running,
                    binding: Binding::Unbound,
                    activity,
                    waiting_reason: waiting_reason.map(str::to_string),
                    freshness: Freshness::Current,
                    control_mode: Some(RuntimeControlMode::ObservationOnly),
                    source: nession_coding_agent::ObservationSource::Provider,
                    native_turn_ref: None,
                    observed_at: Utc::now(),
                    recovery_hint: None,
                    control_transport: None,
                    delivery_guarantee: None,
                    binding_reason: None,
                    last_verified_conversation_ref: None,
                }),
            };

        // 1. Open blocker via Waiting/user_input_required.
        observer.apply_discovery(
            "s1",
            "inst-u1",
            "stub",
            &make_obs(RuntimeActivity::Waiting, Some("user_input_required")),
            1_000,
        );
        let _ = outbox.next_ready_batch(100);

        // 2. Transition directly to Unknown MUST still emit AttentionResolved!
        observer.apply_discovery(
            "s1",
            "inst-u1",
            "stub",
            &make_obs(RuntimeActivity::Unknown, None),
            1_100,
        );
        let events = outbox.next_ready_batch(100);
        assert!(
            events.iter().any(|e| matches!(
                &e.detail,
                SessionEventDetail::AttentionResolved { attention_ref, .. }
                    if attention_ref == "stub:user_input_required"
            )),
            "Unknown transition must not swallow AttentionResolved"
        );

        // 3. Verified empty permissions on Busy emits `permissions_reconciled_empty` once.
        let busy = make_obs(RuntimeActivity::Busy, None);
        observer
            .sync_and_emit_permissions("s1", "inst-u1", "stub", &busy, 1_200)
            .await;
        let recon_events = outbox.next_ready_batch(100);
        assert!(recon_events.iter().any(|e| matches!(
            &e.detail,
            SessionEventDetail::Execution {
                status: nession_protocol::contracts::session::v1::SessionExecutionState::Running,
                reason: Some(r),
                ..
            } if r == "permissions_reconciled_empty"
        )));

        // Repeated identical poll does not spam duplicate reconciliation event.
        observer
            .sync_and_emit_permissions("s1", "inst-u1", "stub", &busy, 1_300)
            .await;
        assert!(outbox.next_ready_batch(100).is_empty());
    }
}
