//! The AGY Session Activity adapter (#5807).
//!
//! Mirrors [`super::claude::ClaudeActivityProvider`] with bounded caching and
//! `WorkloadClass::Specialized`.
//!
//! ## Decoupled execution status vs conversation identity
//!
//! 1. **Native OSC 7501 (`Osc7501Store`)** travels through the exact tmux Pane
//!    PTY and is immune to shared `agy server` hook cross-talk. When present
//!    for an AGY Pane, it drives `working | idle | blocked | error` directly
//!    without fabricating a `conversation_id`.
//! 2. **Verified `AgyProvider` / `CodingAgentObserver` activity** is used when
//!    no OSC 7501 state is present for the Pane:
//!    - `Busy` → `Working`, `None`
//!    - `Idle` → `Idle`, `None`
//!    - `Waiting` → `Working`, `Some(InputRequired)`
//!    - `Unknown` (including `unbound` / `shared_server_hook_crosstalk_fenced` /
//!      `pre_first_turn`) → `Unknown`, `None` (never guessed `Working`).
//! 3. With no OSC 7501 signal and no AGY foreground/process evidence, returns
//!    `Ok(None)` so another provider (or Shell) owns the Pane.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime};

use async_trait::async_trait;
use nession_agy::process::is_agy_command;
use nession_coding_agent::{Discovery, Freshness, Provider, RuntimeActivity, SessionRef};
use nession_common::session_activity::{
    ActivityLevel, ActivityState, AttentionState, SessionActivityContext, SessionActivityProvider,
    WorkloadClass,
};

use super::osc7501::{is_agy_pane, Osc7501State, Osc7501Store};
use crate::session::process_discovery::{process_start, ProcessTable};
use crate::tmux::manager::SessionManager;

/// How long one AGY provider observation is reused across Panes of a Session.
pub const CACHE_TTL: Duration = Duration::from_secs(2);
/// Defensive bound on remembered Sessions.
const MAX_CACHE_ENTRIES: usize = 512;

/// Narrow seam over `nession_coding_agent::Provider::observe` for deterministic tests.
#[async_trait]
pub trait AgyActivitySource: Send + Sync {
    async fn observe(&self, session: &SessionRef) -> Discovery;

    /// Returns true if the provider currently reports any pending permission
    /// approval request that must prevent retiring `Osc7501State::Blocked`.
    async fn has_pending_permissions(&self, _session: &SessionRef) -> bool {
        false
    }
}

/// Production source backed by the composed `AgyProvider`.
pub struct ProviderAgyActivitySource {
    provider: Arc<dyn Provider>,
}

impl ProviderAgyActivitySource {
    pub fn new(provider: Arc<dyn Provider>) -> Self {
        Self { provider }
    }
}

#[async_trait]
impl AgyActivitySource for ProviderAgyActivitySource {
    async fn observe(&self, session: &SessionRef) -> Discovery {
        self.provider
            .status(session)
            .await
            .unwrap_or(Discovery::Unknown)
    }

    async fn has_pending_permissions(&self, session: &SessionRef) -> bool {
        self.provider
            .pending_permissions(session)
            .await
            .map(|items| !items.is_empty())
            .unwrap_or(false)
    }
}

/// Empty source used on builds without a Unix AGY host.
pub struct NoAgyActivitySource;

#[async_trait]
impl AgyActivitySource for NoAgyActivitySource {
    async fn observe(&self, _session: &SessionRef) -> Discovery {
        Discovery::Absent
    }
}

#[derive(Clone)]
struct CachedAgyObservation {
    foreground: String,
    at: Instant,
    discovery: Discovery,
    agy_panes: Vec<String>,
}

/// The AGY capability's specialized Session Activity provider.
pub struct AgyActivityProvider {
    agent_id: String,
    tmux: Arc<SessionManager>,
    source: Arc<dyn AgyActivitySource>,
    osc7501: Arc<Osc7501Store>,
    observations: StdMutex<HashMap<String, CachedAgyObservation>>,
    sequence: AtomicU64,
}

impl AgyActivityProvider {
    pub fn new(
        agent_id: impl Into<String>,
        tmux: Arc<SessionManager>,
        source: Arc<dyn AgyActivitySource>,
        osc7501: Arc<Osc7501Store>,
    ) -> Self {
        Self {
            agent_id: agent_id.into(),
            tmux,
            source,
            osc7501,
            observations: StdMutex::new(HashMap::new()),
            sequence: AtomicU64::new(0),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, CachedAgyObservation>> {
        self.observations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn cached(&self, key: &str, foreground: &str) -> Option<CachedAgyObservation> {
        self.lock().get(key).and_then(|cached| {
            (cached.at.elapsed() < CACHE_TTL && cached.foreground == foreground)
                .then(|| cached.clone())
        })
    }

    fn store(&self, key: String, obs: CachedAgyObservation) {
        let mut map = self.lock();
        if map.len() >= MAX_CACHE_ENTRIES {
            map.retain(|_, cached| cached.at.elapsed() < CACHE_TTL);
        }
        map.insert(key, obs);
    }

    async fn observe_session(
        &self,
        context: &SessionActivityContext,
        foreground: String,
    ) -> CachedAgyObservation {
        let session = SessionRef {
            agent_id: self.agent_id.clone(),
            session: context.session_name.clone(),
        };
        let discovery = self.source.observe(&session).await;
        let agy_panes = self.detect_agy_panes(&context.session_name).await;
        CachedAgyObservation {
            foreground,
            at: Instant::now(),
            discovery,
            agy_panes,
        }
    }

    async fn detect_agy_panes(&self, session_name: &str) -> Vec<String> {
        #[cfg(unix)]
        {
            let Ok(panes) = self.tmux.list_panes().await else {
                return Vec::new();
            };
            let session_panes: Vec<_> = panes
                .into_iter()
                .filter(|p| p.session_name == session_name && !p.window_linked)
                .collect();
            if session_panes.is_empty() {
                return Vec::new();
            }
            tokio::task::spawn_blocking(move || {
                let Some(table) = ProcessTable::observe() else {
                    return Vec::new();
                };
                let mut found = Vec::new();
                for pane in session_panes {
                    let Some(pane_pid) = pane.pane_pid else {
                        continue;
                    };
                    let Some(pane_start) = process_start(pane_pid) else {
                        continue;
                    };
                    let Some(executables) = table.pane_executables(pane_pid) else {
                        continue;
                    };
                    if process_start(pane_pid) != Some(pane_start) {
                        continue;
                    }
                    if executables
                        .iter()
                        .any(|proc_exec| proc_exec.matches_command(is_agy_command))
                    {
                        found.push(pane.pane_id);
                    }
                }
                found
            })
            .await
            .unwrap_or_default()
        }
        #[cfg(not(unix))]
        {
            let _ = session_name;
            Vec::new()
        }
    }
}

#[async_trait]
impl SessionActivityProvider for AgyActivityProvider {
    fn id(&self) -> &'static str {
        nession_protocol::contracts::coding_agent::CodingAgentProviderId::Agy.as_str()
    }

    fn class(&self) -> WorkloadClass {
        WorkloadClass::Specialized
    }

    async fn probe(
        &self,
        context: &SessionActivityContext,
    ) -> anyhow::Result<Option<ActivityLevel>> {
        let fg_cmd = context
            .foreground
            .as_ref()
            .and_then(|fg| fg.command.as_deref());
        let osc = self.osc7501.get(
            &context.session_name,
            &context.session_instance_id,
            &context.pane_id,
        );

        let key = format!("{}\0{}", context.session_name, context.session_instance_id);
        let foreground = context
            .foreground
            .as_ref()
            .map(|fg| fg.reference.clone())
            .unwrap_or_default();

        // Authoritative PTY-native OSC 7501 path: immune to shared-server hook
        // crosstalk fencing and never fabricates a conversation_id.
        // Cross-check stale `Blocked` against newer verified `Busy`/`Idle`
        // provider observations with zero pending permissions (#5830 SC-02).
        if let Some(status) = osc.as_ref() {
            if is_agy_pane(Some(status), fg_cmd) {
                if status.state == Osc7501State::Blocked {
                    let observation = match self.cached(&key, &foreground) {
                        Some(c) => c,
                        None => {
                            let obs = self.observe_session(context, foreground.clone()).await;
                            self.store(key.clone(), obs.clone());
                            obs
                        }
                    };
                    if let Discovery::Present {
                        observation: rt_obs,
                    } = &observation.discovery
                    {
                        let obs_time = SystemTime::from(rt_obs.observed_at);
                        if matches!(
                            rt_obs.activity,
                            RuntimeActivity::Busy | RuntimeActivity::Idle
                        ) && rt_obs.waiting_reason.is_none()
                            && rt_obs.freshness == Freshness::Current
                            && obs_time > status.observed_at
                        {
                            let session = SessionRef {
                                agent_id: self.agent_id.clone(),
                                session: context.session_name.clone(),
                            };
                            if !self.source.has_pending_permissions(&session).await {
                                let _ = self.osc7501.retire_stale_blocked(
                                    &context.session_name,
                                    &context.session_instance_id,
                                    &context.pane_id,
                                    "agy",
                                    obs_time,
                                );
                                let (state, attention, workload_ref) =
                                    classify_discovery(&observation.discovery);
                                return Ok(Some(ActivityLevel {
                                    state,
                                    attention,
                                    workload_ref,
                                    source_generation: self
                                        .sequence
                                        .fetch_add(1, Ordering::Relaxed)
                                        + 1,
                                    observed_at: obs_time,
                                }));
                            }
                        }
                    }
                }
                let (state, attention) = status.to_activity_level();
                return Ok(Some(ActivityLevel {
                    state,
                    attention,
                    workload_ref: status.id.clone(),
                    source_generation: status.source_generation,
                    observed_at: status.observed_at,
                }));
            }
        }

        let fg_is_agy = fg_cmd.is_some_and(is_agy_command);

        // Only query the AGY provider when foreground hints `agy` or a cached
        // observation already knows about this Session.
        let cached = self.cached(&key, &foreground);
        if !fg_is_agy && cached.is_none() {
            return Ok(None);
        }

        let observation = match cached {
            Some(c) => c,
            None => {
                let obs = self.observe_session(context, foreground).await;
                self.store(key, obs.clone());
                obs
            }
        };

        let in_agy_pane = fg_is_agy
            || observation
                .agy_panes
                .iter()
                .any(|pane_id| pane_id == &context.pane_id);
        if !in_agy_pane {
            return Ok(None);
        }

        let (state, attention, workload_ref) = classify_discovery(&observation.discovery);
        Ok(Some(ActivityLevel {
            state,
            attention,
            workload_ref,
            source_generation: self.sequence.fetch_add(1, Ordering::Relaxed) + 1,
            observed_at: SystemTime::now(),
        }))
    }
}

fn classify_discovery(
    discovery: &Discovery,
) -> (ActivityState, Option<AttentionState>, Option<String>) {
    match discovery {
        Discovery::Present { observation } => {
            let conv_ref = match &observation.binding {
                nession_coding_agent::Binding::Verified { conversation_ref } => {
                    Some(conversation_ref.provider_conversation_id.clone())
                }
                _ => None,
            };
            match observation.activity {
                RuntimeActivity::Busy => (ActivityState::Working, None, conv_ref),
                RuntimeActivity::Idle => (ActivityState::Idle, None, conv_ref),
                RuntimeActivity::Waiting => (
                    ActivityState::Working,
                    Some(AttentionState::InputRequired),
                    conv_ref,
                ),
                RuntimeActivity::Unknown => (ActivityState::Unknown, None, conv_ref),
            }
        }
        Discovery::Ambiguous { .. } | Discovery::Unknown | Discovery::Absent => {
            (ActivityState::Unknown, None, None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use nession_coding_agent::{
        Binding, Freshness, ObservationSource, ProcessPresence, RuntimeControlMode,
        RuntimeObservation, RuntimeRef,
    };
    use nession_common::session_activity::ForegroundFacts;

    struct FixedSource(Discovery);

    #[async_trait]
    impl AgyActivitySource for FixedSource {
        async fn observe(&self, _session: &SessionRef) -> Discovery {
            self.0.clone()
        }
    }

    fn context(pane: &str, cmd: Option<&str>) -> SessionActivityContext {
        SessionActivityContext {
            session_name: "dev".to_string(),
            session_instance_id: "inst-1".to_string(),
            pane_id: pane.to_string(),
            pane_pid: Some(42),
            foreground: cmd.map(|c| ForegroundFacts {
                reference: format!("{pane}:{c}"),
                command: Some(c.to_string()),
            }),
            owner_generation: 1,
        }
    }

    fn found(
        binding: Binding,
        binding_reason: Option<&str>,
        activity: RuntimeActivity,
    ) -> Discovery {
        Discovery::Present {
            observation: Box::new(RuntimeObservation {
                runtime_ref: RuntimeRef {
                    target: SessionRef {
                        agent_id: "agent-a".to_string(),
                        session: "dev".to_string(),
                    },
                    session_instance_id: "inst-1".to_string(),
                    runtime_instance_id: "rt-1".to_string(),
                    provider_id: "agy".to_string(),
                },
                process: ProcessPresence::Running,
                binding,
                activity,
                waiting_reason: matches!(activity, RuntimeActivity::Waiting)
                    .then(|| "permission_required".to_string()),
                freshness: Freshness::Current,
                control_mode: Some(RuntimeControlMode::ObservationOnly),
                source: ObservationSource::ProcessProbe,
                native_turn_ref: None,
                observed_at: Utc::now(),
                recovery_hint: None,
                control_transport: None,
                delivery_guarantee: None,
                binding_reason: binding_reason.map(str::to_string),
                last_verified_conversation_ref: None,
            }),
        }
    }

    #[tokio::test]
    async fn maps_verified_agy_activity_and_keeps_fenced_unknown_honest() {
        let cases = [
            (RuntimeActivity::Busy, ActivityState::Working, None),
            (RuntimeActivity::Idle, ActivityState::Idle, None),
            (
                RuntimeActivity::Waiting,
                ActivityState::Working,
                Some(AttentionState::InputRequired),
            ),
            (RuntimeActivity::Unknown, ActivityState::Unknown, None),
        ];
        for (activity, expected_state, expected_attention) in cases {
            let provider = AgyActivityProvider::new(
                "agent-a",
                Arc::new(SessionManager::new()),
                Arc::new(FixedSource(found(
                    Binding::Unbound,
                    Some("shared_server_hook_crosstalk_fenced"),
                    activity,
                ))),
                Arc::new(Osc7501Store::new()),
            );
            let level = provider
                .probe(&context("%1", Some("agy")))
                .await
                .unwrap()
                .expect("agy pane claimed");
            assert_eq!(level.state, expected_state);
            assert_eq!(level.attention, expected_attention);
            assert_eq!(level.workload_ref, None);
        }
    }

    #[tokio::test]
    async fn osc7501_overrides_fenced_unknown_without_fabricating_conversation_id() {
        let store = Arc::new(Osc7501Store::new());
        store.feed_bytes(
            "dev",
            "inst-1",
            "%1",
            b"\x1b]7501;state=blocked:kind=permission:app=agy\x07",
            SystemTime::now(),
        );
        let provider = AgyActivityProvider::new(
            "agent-a",
            Arc::new(SessionManager::new()),
            Arc::new(FixedSource(found(
                Binding::Unbound,
                Some("shared_server_hook_crosstalk_fenced"),
                RuntimeActivity::Unknown,
            ))),
            Arc::clone(&store),
        );
        let level = provider
            .probe(&context("%1", Some("agy")))
            .await
            .unwrap()
            .expect("osc7501 claimed");
        assert_eq!(level.state, ActivityState::Working);
        assert_eq!(level.attention, Some(AttentionState::InputRequired));
        assert_eq!(
            level.workload_ref, None,
            "OSC 7501 must never fabricate a conversation_id"
        );

        // Transition to idle clears attention immediately.
        store.feed_bytes(
            "dev",
            "inst-1",
            "%1",
            b"\x1b]7501;state=idle:app=agy\x07",
            SystemTime::now(),
        );
        let idle = provider
            .probe(&context("%1", Some("agy")))
            .await
            .unwrap()
            .expect("idle level");
        assert_eq!(idle.state, ActivityState::Idle);
        assert_eq!(idle.attention, None);

        // Transition to error does NOT spin working.
        store.feed_bytes(
            "dev",
            "inst-1",
            "%1",
            b"\x1b]7501;state=error:app=agy\x07",
            SystemTime::now(),
        );
        let err = provider
            .probe(&context("%1", Some("agy")))
            .await
            .unwrap()
            .expect("error level");
        assert_eq!(err.state, ActivityState::Idle);
        assert_eq!(err.attention, None);
    }

    #[tokio::test]
    async fn yields_non_agy_pane_with_no_osc7501() {
        let provider = AgyActivityProvider::new(
            "agent-a",
            Arc::new(SessionManager::new()),
            Arc::new(FixedSource(Discovery::Absent)),
            Arc::new(Osc7501Store::new()),
        );
        assert!(provider
            .probe(&context("%1", Some("zsh")))
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn retires_stale_osc7501_blocked_only_when_newer_verified_activity_has_no_pending_permissions(
    ) {
        use crate::session::events::{SessionEventOutbox, SessionEventProducer};
        use nession_protocol::contracts::session::v1::SessionEventDetail;

        struct SourceWithPerms {
            discovery: Discovery,
            has_perms: bool,
        }

        #[async_trait]
        impl AgyActivitySource for SourceWithPerms {
            async fn observe(&self, _session: &SessionRef) -> Discovery {
                self.discovery.clone()
            }
            async fn has_pending_permissions(&self, _session: &SessionRef) -> bool {
                self.has_perms
            }
        }

        let blocked_at = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        let older_obs =
            chrono::DateTime::<chrono::Utc>::from(SystemTime::UNIX_EPOCH + Duration::from_secs(90));
        let newer_obs = chrono::DateTime::<chrono::Utc>::from(
            SystemTime::UNIX_EPOCH + Duration::from_secs(110),
        );

        let present_at =
            |activity: RuntimeActivity, at: chrono::DateTime<chrono::Utc>| Discovery::Present {
                observation: Box::new(RuntimeObservation {
                    runtime_ref: RuntimeRef {
                        target: SessionRef {
                            agent_id: "agent-a".to_string(),
                            session: "dev".to_string(),
                        },
                        session_instance_id: "inst-1".to_string(),
                        runtime_instance_id: "rt-1".to_string(),
                        provider_id: "agy".to_string(),
                    },
                    process: ProcessPresence::Running,
                    binding: Binding::Unbound,
                    activity,
                    waiting_reason: None,
                    freshness: Freshness::Current,
                    control_mode: Some(RuntimeControlMode::ObservationOnly),
                    source: ObservationSource::Provider,
                    native_turn_ref: None,
                    observed_at: at,
                    recovery_hint: None,
                    control_transport: None,
                    delivery_guarantee: None,
                    binding_reason: None,
                    last_verified_conversation_ref: None,
                }),
            };

        // 1. Older verified Busy does NOT retire Blocked.
        let store1 = Arc::new(Osc7501Store::new());
        store1.feed_bytes(
            "dev",
            "inst-1",
            "%1",
            b"\x1b]7501;state=blocked:kind=permission:app=agy\x07",
            blocked_at,
        );
        let p_old = AgyActivityProvider::new(
            "agent-a",
            Arc::new(SessionManager::new()),
            Arc::new(SourceWithPerms {
                discovery: present_at(RuntimeActivity::Busy, older_obs),
                has_perms: false,
            }),
            Arc::clone(&store1),
        );
        let lvl_old = p_old
            .probe(&context("%1", Some("agy")))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(lvl_old.attention, Some(AttentionState::InputRequired));
        assert!(store1.get("dev", "inst-1", "%1").is_some());

        // 2. Newer verified Busy WITH active pending permissions does NOT retire Blocked.
        let p_perm = AgyActivityProvider::new(
            "agent-a",
            Arc::new(SessionManager::new()),
            Arc::new(SourceWithPerms {
                discovery: present_at(RuntimeActivity::Busy, newer_obs),
                has_perms: true,
            }),
            Arc::clone(&store1),
        );
        let lvl_perm = p_perm
            .probe(&context("%1", Some("agy")))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(lvl_perm.attention, Some(AttentionState::InputRequired));
        assert!(store1.get("dev", "inst-1", "%1").is_some());

        // 3. Newer verified Busy with ZERO pending permissions retires Blocked and emits AttentionResolved.
        let outbox = SessionEventOutbox::in_memory("agent-a");
        let producer = Arc::new(SessionEventProducer::new(Arc::clone(&outbox)));
        let store2 = Arc::new(Osc7501Store::new().with_event_producer(producer));
        store2.feed_bytes(
            "dev",
            "inst-1",
            "%1",
            b"\x1b]7501;state=blocked:kind=permission:app=agy\x07",
            blocked_at,
        );
        let _ = outbox.next_ready_batch(100);
        let p_clear = AgyActivityProvider::new(
            "agent-a",
            Arc::new(SessionManager::new()),
            Arc::new(SourceWithPerms {
                discovery: present_at(RuntimeActivity::Busy, newer_obs),
                has_perms: false,
            }),
            Arc::clone(&store2),
        );
        let lvl_clear = p_clear
            .probe(&context("%1", Some("agy")))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(lvl_clear.state, ActivityState::Working);
        assert_eq!(lvl_clear.attention, None);
        assert!(store2.get("dev", "inst-1", "%1").is_none());
        let resolved = outbox.next_ready_batch(100);
        assert!(resolved.iter().any(|e| matches!(
            &e.detail,
            SessionEventDetail::AttentionResolved { attention_ref, .. }
                if attention_ref == "agy:osc7501:permission"
        )));
    }
}
