//! The Claude Code Session Activity adapter (#3801).
//!
//! This is the **Capability → Session Activity** seam only. Claude's native
//! business state, conversation identity and process binding belong to
//! `nession-claude-code` / #3779 (`ClaudeControl::status`); this adapter maps
//! that verified answer onto `working | idle | unknown` and decides which
//! **Pane** the capability currently owns.
//!
//! ## Ownership is proved, not named
//!
//! A foreground command called `claude` is not working evidence and not
//! ownership evidence. The adapter claims a Pane only when one of these holds:
//!
//! - the status observation bound an interactive Claude PID, and process
//!   discovery places that PID in this Pane;
//! - the status could not bind a PID, but this Pane's process tree contains a
//!   Claude process (mapped to `unknown`, never guessed working);
//! - the status itself is unreadable, but this Pane's foreground command is an
//!   agent CLI (mapped to `unknown`, so Shell cannot claim it as working).
//!
//! With no Claude process the adapter returns `None` and releases the Pane to
//! the generic Shell provider.
//!
//! ## Bounded query cadence
//!
//! `ClaudeControl::status` spawns the official CLI and process discovery reads
//! the Session's membership. Both are cached for [`CACHE_TTL`] per
//! `(Session name, incarnation)`, and a changed foreground reference forces a
//! fresh observation immediately. This is a transient query cache — not a
//! persistent hook-status mirror and not a second Claude state engine.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime};

use async_trait::async_trait;
use nession_claude_code::control::{
    ClaudeActivityState, ClaudeControl, ClaudeObservation, ClaudeProcessState, ClaudeSessionTarget,
    ClaudeStatusObservation,
};
use nession_common::session_activity::{
    ActivityLevel, ActivityState, AttentionState, SessionActivityContext, SessionActivityProvider,
    WorkloadClass,
};

use super::osc7501::{is_claude_pane as is_claude_osc_pane, Osc7501State, Osc7501Store};
use crate::claude_control::AgentClaudeControl;
use crate::session::process_discovery;
use crate::tmux::manager::SessionManager;

/// How long one query answer is reused across the Panes of a Session.
///
/// Long enough to share one CLI probe with every Pane in a reconcile, short
/// enough that `busy → idle` is visible on the next poll even when the pane's
/// foreground command has not changed.
#[doc(hidden)]
pub const CACHE_TTL: Duration = Duration::from_secs(2);
/// Defensive bound on remembered Sessions. A Session that disappears is
/// dropped on the next prune; the map cannot grow with churn between prunes.
const MAX_CACHE_ENTRIES: usize = 512;

/// The Claude Code capability's Activity provider.
pub struct ClaudeActivityProvider {
    agent_id: String,
    tmux: Arc<SessionManager>,
    control: Arc<dyn ClaudeControl>,
    osc7501: StdMutex<Option<Arc<Osc7501Store>>>,
    observations: StdMutex<HashMap<String, CachedObservation>>,
    sequence: AtomicU64,
}

#[derive(Clone)]
struct CachedObservation {
    /// The Pane foreground reference this answer was observed under. A change
    /// retires the answer immediately rather than waiting for the TTL.
    foreground: String,
    at: Instant,
    status: ClaudeStatusObservation,
    /// The Pane whose process tree contains the bound Claude PID.
    bound_pane: Option<String>,
    /// Panes whose process tree contains a Claude-named process.
    claude_panes: Vec<String>,
}

impl ClaudeActivityProvider {
    /// The production provider: #3779's Agent-side Claude control.
    pub fn new(agent_id: impl Into<String>, tmux: Arc<SessionManager>) -> Self {
        let agent_id = agent_id.into();
        // The control backend's submit read-back consumes the canonical
        // conversation reader (#4665); this provider only queries status, but
        // the backend is composed whole, over the same stateless extension the
        // runtime composes for the read Tools.
        let reader = Arc::new(nession_claude_code::agent::ClaudeCodeAgentExtension::new(
            Arc::new(crate::claude_session_context::TmuxSessionContext::new(
                Arc::clone(&tmux),
            )),
        ));
        let control = Arc::new(AgentClaudeControl::new(
            agent_id.clone(),
            Arc::clone(&tmux),
            reader,
        ));
        Self::with_control(agent_id, tmux, control)
    }

    /// A provider over an explicit control seam — the deterministic fixture
    /// used by the runtime Case.
    #[doc(hidden)]
    pub fn with_control(
        agent_id: impl Into<String>,
        tmux: Arc<SessionManager>,
        control: Arc<dyn ClaudeControl>,
    ) -> Self {
        Self {
            agent_id: agent_id.into(),
            tmux,
            control,
            osc7501: StdMutex::new(None),
            observations: StdMutex::new(HashMap::new()),
            sequence: AtomicU64::new(0),
        }
    }

    /// Attach the shared OSC 7501 store so Claude Panes emitting native
    /// OSC 7501 status frames update immediately under `claude-code` (#5807).
    pub fn attach_osc7501(&self, store: Arc<Osc7501Store>) {
        *self
            .osc7501
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(store);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, CachedObservation>> {
        self.observations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn cached(&self, key: &str, foreground: &str) -> Option<CachedObservation> {
        let observations = self.lock();
        observations.get(key).and_then(|cached| {
            (cached.at.elapsed() < CACHE_TTL && cached.foreground == foreground)
                .then(|| cached.clone())
        })
    }

    fn store(&self, key: String, observation: CachedObservation) {
        let mut observations = self.lock();
        if observations.len() >= MAX_CACHE_ENTRIES {
            observations.retain(|_, cached| cached.at.elapsed() < CACHE_TTL);
        }
        observations.insert(key, observation);
    }

    /// The conversation a fresh verified observation names for this Session
    /// (#4664 D6 / SC-10).
    ///
    /// The read path's window onto the control path's live self-report: the
    /// same cached observation the Activity projection uses, surfaced so the
    /// conversation list cannot diverge from status on a verified
    /// conversation. Read-only — it never spawns a CLI probe. Freshness is the
    /// cache's own TTL bound; an observation older than that, or one that did
    /// not verify a running Claude, names nothing, and the lifecycle binding
    /// remains the reported evidence.
    pub fn verified_conversation(&self, session_name: &str, instance_id: &str) -> Option<String> {
        let key = format!("{session_name}\0{instance_id}");
        let observations = self.lock();
        let cached = observations.get(&key)?;
        if cached.at.elapsed() >= CACHE_TTL
            || cached.status.observation != ClaudeObservation::Verified
            || cached.status.process != ClaudeProcessState::Running
        {
            return None;
        }
        cached.status.conversation_id.clone()
    }

    async fn observe(
        &self,
        context: &SessionActivityContext,
        foreground: String,
    ) -> CachedObservation {
        let target = ClaudeSessionTarget {
            agent_id: self.agent_id.clone(),
            session_id: format!("{}:{}", self.agent_id, context.session_name),
        };
        let status = self.control.status(&target).await;
        // Discovery runs whenever Claude may be present. A verified process
        // binds a PID to a Pane; after an unreadable status the same Pane
        // membership is what proves the workload belongs to Claude rather than
        // to Shell.
        let (bound_pane, claude_panes) =
            if !matches!(status.process, ClaudeProcessState::NotRunning) {
                match process_discovery::discover_session_processes(
                    &self.tmux.tmux_dep(),
                    &context.session_name,
                )
                .await
                {
                    Ok(snapshot) => {
                        let bound_pane = status.process_id.and_then(|pid| {
                            snapshot
                                .panes
                                .iter()
                                .find(|pane| {
                                    pane.processes.iter().any(|process| process.pid == pid)
                                })
                                .map(|pane| pane.pane_id.clone())
                        });
                        let claude_panes = snapshot
                            .panes
                            .iter()
                            .filter(|pane| pane.processes.iter().any(is_claude_process))
                            .map(|pane| pane.pane_id.clone())
                            .collect();
                        (bound_pane, claude_panes)
                    }
                    Err(_) => (None, Vec::new()),
                }
            } else {
                (None, Vec::new())
            };
        CachedObservation {
            foreground,
            at: Instant::now(),
            status,
            bound_pane,
            claude_panes,
        }
    }
}

#[async_trait]
impl SessionActivityProvider for ClaudeActivityProvider {
    fn id(&self) -> &'static str {
        nession_protocol::contracts::coding_agent::CodingAgentProviderId::Claude.as_str()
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
            .and_then(|foreground| foreground.command.as_deref());
        let osc_store = self
            .osc7501
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let key = format!("{}\0{}", context.session_name, context.session_instance_id);
        let foreground = context
            .foreground
            .as_ref()
            .map(|foreground| foreground.reference.clone())
            .unwrap_or_default();
        if let Some(store) = osc_store {
            if let Some(status) = store.get(
                &context.session_name,
                &context.session_instance_id,
                &context.pane_id,
            ) {
                if is_claude_osc_pane(Some(&status), fg_cmd) {
                    if status.state == Osc7501State::Blocked {
                        let observation = match self.cached(&key, &foreground) {
                            Some(cached) => cached,
                            None => {
                                let observation = self.observe(context, foreground.clone()).await;
                                self.store(key.clone(), observation.clone());
                                observation
                            }
                        };
                        if observation.status.observation == ClaudeObservation::Verified
                            && observation.status.process == ClaudeProcessState::Running
                            && observation.status.waiting_for.is_none()
                            && matches!(
                                observation.status.activity,
                                ClaudeActivityState::Busy | ClaudeActivityState::Idle
                            )
                        {
                            if let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(
                                &observation.status.observed_at,
                            ) {
                                let obs_time = SystemTime::from(parsed.with_timezone(&chrono::Utc));
                                if obs_time > status.observed_at {
                                    if let Some((state, None)) = classify(context, &observation) {
                                        if matches!(
                                            state,
                                            ActivityState::Working | ActivityState::Idle
                                        ) {
                                            let _ = store.retire_stale_blocked(
                                                &context.session_name,
                                                &context.session_instance_id,
                                                &context.pane_id,
                                                nession_protocol::contracts::coding_agent::CodingAgentProviderId::Claude.as_str(),
                                                obs_time,
                                            );
                                            return Ok(Some(ActivityLevel {
                                                state,
                                                attention: None,
                                                workload_ref: observation.status.conversation_id,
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
                        }
                    }
                    let (state, attention) = status.to_activity_level();
                    return Ok(Some(ActivityLevel {
                        state,
                        attention,
                        workload_ref: status.id,
                        source_generation: status.source_generation,
                        observed_at: status.observed_at,
                    }));
                }
            }
        }
        let observation = match self.cached(&key, &foreground) {
            Some(cached) => cached,
            None => {
                let observation = self.observe(context, foreground).await;
                self.store(key, observation.clone());
                observation
            }
        };
        let Some((state, attention)) = classify(context, &observation) else {
            return Ok(None);
        };
        Ok(Some(ActivityLevel {
            state,
            attention,
            workload_ref: observation.status.conversation_id,
            source_generation: self.sequence.fetch_add(1, Ordering::Relaxed) + 1,
            observed_at: SystemTime::now(),
        }))
    }
}

/// Map one verified observation onto this Pane, or release it.
fn classify(
    context: &SessionActivityContext,
    observation: &CachedObservation,
) -> Option<(ActivityState, Option<AttentionState>)> {
    match observation.status.process {
        ClaudeProcessState::NotRunning => None,
        ClaudeProcessState::Running => {
            if let Some(bound) = observation.bound_pane.as_ref() {
                if bound != &context.pane_id {
                    // Another Pane owns the bound Claude process. This one is
                    // not Claude's workload.
                    return None;
                }
                return Some(activity_of(&observation.status));
            }
            if is_claude_pane(context, observation) {
                // Claude exists in this Pane but no PID could be bound: own it
                // as unknown rather than letting Shell report working.
                return Some((ActivityState::Unknown, None));
            }
            if is_claude_foreground(context) {
                return Some((ActivityState::Unknown, None));
            }
            None
        }
        ClaudeProcessState::Unknown => {
            // Status is unreadable. A Claude process in this Pane (or a
            // Claude-named foreground when membership also failed) is enough to
            // own it as unknown; anything else stays with Shell.
            (is_claude_pane(context, observation) || is_claude_foreground(context))
                .then_some((ActivityState::Unknown, None))
        }
    }
}

fn activity_of(status: &ClaudeStatusObservation) -> (ActivityState, Option<AttentionState>) {
    match status.activity {
        ClaudeActivityState::Busy => (ActivityState::Working, None),
        ClaudeActivityState::Waiting => {
            (ActivityState::Working, Some(AttentionState::InputRequired))
        }
        ClaudeActivityState::Idle => (ActivityState::Idle, None),
        ClaudeActivityState::Unknown => (ActivityState::Unknown, None),
    }
}

fn is_claude_pane(context: &SessionActivityContext, observation: &CachedObservation) -> bool {
    observation
        .claude_panes
        .iter()
        .any(|pane| pane == &context.pane_id)
}

fn is_claude_foreground(context: &SessionActivityContext) -> bool {
    context
        .foreground
        .as_ref()
        .and_then(|foreground| foreground.command.as_deref())
        .is_some_and(|command| {
            command.eq_ignore_ascii_case("claude") || command.eq_ignore_ascii_case("claude.exe")
        })
}

#[doc(hidden)]
pub fn is_claude_process(
    process: &nession_protocol::contracts::session::v1::DiscoveredProcess,
) -> bool {
    nession_claude_code::process::is_claude_cli_process(&process.executable, &process.command)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nession_claude_code::control::{
        ClaudeObservation, EnterOutcome, EnterRequest, EnterStatus, SubmitOutcome, SubmitRequest,
        SubmitStatus,
    };
    use nession_common::session_activity::ForegroundFacts;

    fn context(pane: &str, command: Option<&str>) -> SessionActivityContext {
        SessionActivityContext {
            session_name: "dev".to_string(),
            session_instance_id: "inc-1".to_string(),
            pane_id: pane.to_string(),
            pane_pid: Some(42),
            foreground: command.map(|command| ForegroundFacts {
                reference: format!("{pane}:{command}"),
                command: Some(command.to_string()),
            }),
            owner_generation: 1,
        }
    }

    fn status(
        process: ClaudeProcessState,
        activity: ClaudeActivityState,
        process_id: Option<u32>,
    ) -> ClaudeStatusObservation {
        ClaudeStatusObservation {
            process,
            process_id,
            activity,
            waiting_for: None,
            conversation_id: Some("conversation-1".to_string()),
            observation: if matches!(activity, ClaudeActivityState::Unknown) {
                ClaudeObservation::Unknown
            } else {
                ClaudeObservation::Verified
            },
            detail: None,
            observed_at: "2026-11-18T00:00:00Z".to_string(),
        }
    }

    fn observation(
        status: ClaudeStatusObservation,
        bound_pane: Option<&str>,
        claude_panes: &[&str],
    ) -> CachedObservation {
        CachedObservation {
            foreground: String::new(),
            at: Instant::now(),
            status,
            bound_pane: bound_pane.map(str::to_string),
            claude_panes: claude_panes
                .iter()
                .map(|pane| (*pane).to_string())
                .collect(),
        }
    }

    #[test]
    fn busy_waiting_and_idle_map_to_the_shared_vocabulary() {
        let busy = observation(
            status(
                ClaudeProcessState::Running,
                ClaudeActivityState::Busy,
                Some(7),
            ),
            Some("%1"),
            &["%1"],
        );
        assert_eq!(
            classify(&context("%1", Some("claude")), &busy),
            Some((ActivityState::Working, None))
        );

        let waiting = observation(
            status(
                ClaudeProcessState::Running,
                ClaudeActivityState::Waiting,
                Some(7),
            ),
            Some("%1"),
            &["%1"],
        );
        assert_eq!(
            classify(&context("%1", Some("claude")), &waiting),
            Some((ActivityState::Working, Some(AttentionState::InputRequired)))
        );

        let idle = observation(
            status(
                ClaudeProcessState::Running,
                ClaudeActivityState::Idle,
                Some(7),
            ),
            Some("%1"),
            &["%1"],
        );
        assert_eq!(
            classify(&context("%1", Some("claude")), &idle),
            Some((ActivityState::Idle, None))
        );
    }

    #[test]
    fn only_the_bound_pane_is_owned_and_absence_releases_it() {
        let bound = observation(
            status(
                ClaudeProcessState::Running,
                ClaudeActivityState::Busy,
                Some(7),
            ),
            Some("%1"),
            &["%1"],
        );
        assert_eq!(
            classify(&context("%2", Some("bash")), &bound),
            None,
            "a Pane that does not contain the bound PID is not Claude's"
        );

        let absent = observation(
            status(
                ClaudeProcessState::NotRunning,
                ClaudeActivityState::Unknown,
                None,
            ),
            None,
            &[],
        );
        assert_eq!(
            classify(&context("%1", Some("claude")), &absent),
            None,
            "no Claude process releases the Pane to Shell"
        );
    }

    #[test]
    fn unbound_or_unsupported_claude_is_unknown_not_working() {
        let running_unbound = observation(
            status(
                ClaudeProcessState::Running,
                ClaudeActivityState::Unknown,
                None,
            ),
            None,
            &["%1"],
        );
        assert_eq!(
            classify(&context("%1", Some("claude")), &running_unbound),
            Some((ActivityState::Unknown, None))
        );

        let unreadable = observation(
            status(
                ClaudeProcessState::Unknown,
                ClaudeActivityState::Unknown,
                None,
            ),
            None,
            &[],
        );
        assert_eq!(
            classify(&context("%1", Some("claude")), &unreadable),
            Some((ActivityState::Unknown, None)),
            "an unreadable Claude status must not be masked by Shell working"
        );
        assert_eq!(
            classify(&context("%1", Some("bash")), &unreadable),
            None,
            "without a Claude foreground or process, the Pane is not Claude's"
        );
    }

    #[test]
    fn the_foreground_name_alone_never_produces_working() {
        // A Claude-named process with a verified idle/busy answer maps to that
        // answer; with nothing verified it can only be unknown.
        let idle = observation(
            status(
                ClaudeProcessState::Running,
                ClaudeActivityState::Idle,
                Some(7),
            ),
            Some("%1"),
            &["%1"],
        );
        assert_eq!(
            classify(&context("%1", Some("claude")), &idle),
            Some((ActivityState::Idle, None))
        );
        let no_evidence = observation(
            status(
                ClaudeProcessState::Unknown,
                ClaudeActivityState::Unknown,
                None,
            ),
            None,
            &[],
        );
        assert_eq!(
            classify(&context("%1", None), &no_evidence),
            None,
            "no foreground and no process evidence is not ownership"
        );
    }

    #[test]
    fn the_capability_is_specialized() {
        let provider = ClaudeActivityProvider::with_control(
            "agent-a",
            Arc::new(SessionManager::new()),
            Arc::new(NoControl),
        );
        assert_eq!(
            provider.id(),
            nession_protocol::contracts::coding_agent::CodingAgentProviderId::Claude.as_str()
        );
        assert_eq!(provider.class(), WorkloadClass::Specialized);
    }

    // ---- the verified-identity window (#4664 D6 / SC-10) -------------------

    struct FixedControl(ClaudeStatusObservation);

    #[async_trait]
    impl ClaudeControl for FixedControl {
        async fn status(&self, _target: &ClaudeSessionTarget) -> ClaudeStatusObservation {
            self.0.clone()
        }
        async fn enter(&self, _request: EnterRequest) -> EnterOutcome {
            unimplemented!("the accessor never enters")
        }
        async fn submit(&self, _request: SubmitRequest) -> SubmitOutcome {
            unimplemented!("the accessor never submits")
        }
    }

    #[tokio::test]
    async fn a_fresh_verified_observation_names_its_conversation() {
        let provider = ClaudeActivityProvider::with_control(
            "agent-a",
            Arc::new(SessionManager::new()),
            Arc::new(FixedControl(status(
                ClaudeProcessState::Running,
                ClaudeActivityState::Idle,
                Some(42),
            ))),
        );
        // Populate the cache the way the Activity projection does.
        let _ = provider.probe(&context("p1", Some("claude.exe"))).await;
        assert_eq!(
            provider.verified_conversation("dev", "inc-1").as_deref(),
            Some("conversation-1")
        );
        // Another instance of the same name reads nothing — the cache key is
        // instance-fenced like the binding files.
        assert_eq!(provider.verified_conversation("dev", "inc-2"), None);
    }

    #[tokio::test]
    async fn an_unverified_or_absent_observation_names_nothing() {
        // Unknown activity is not Verified; NotRunning is not a live Claude.
        for fixture in [
            status(
                ClaudeProcessState::Running,
                ClaudeActivityState::Unknown,
                None,
            ),
            status(
                ClaudeProcessState::NotRunning,
                ClaudeActivityState::Unknown,
                None,
            ),
        ] {
            let provider = ClaudeActivityProvider::with_control(
                "agent-a",
                Arc::new(SessionManager::new()),
                Arc::new(FixedControl(fixture)),
            );
            let _ = provider.probe(&context("p1", Some("claude.exe"))).await;
            assert_eq!(provider.verified_conversation("dev", "inc-1"), None);
        }
        // And a provider that never observed answers None rather than guessing.
        let fresh = ClaudeActivityProvider::with_control(
            "agent-a",
            Arc::new(SessionManager::new()),
            Arc::new(NoControl),
        );
        assert_eq!(fresh.verified_conversation("dev", "inc-1"), None);
    }

    struct NoControl;

    #[async_trait]
    impl ClaudeControl for NoControl {
        async fn status(&self, _target: &ClaudeSessionTarget) -> ClaudeStatusObservation {
            status(
                ClaudeProcessState::NotRunning,
                ClaudeActivityState::Unknown,
                None,
            )
        }

        async fn enter(&self, _request: EnterRequest) -> EnterOutcome {
            EnterOutcome {
                conversation_id: None,
                status: EnterStatus::Refused,
                process: ClaudeProcessState::Unknown,
                activity: ClaudeActivityState::Unknown,
                observation: ClaudeObservation::Unknown,
                detail: Some("not used by this fixture".to_string()),
                observed_at: "2026-11-18T00:00:00Z".to_string(),
            }
        }

        async fn submit(&self, _request: SubmitRequest) -> SubmitOutcome {
            SubmitOutcome {
                conversation_id: None,
                status: SubmitStatus::Refused,
                observation: ClaudeObservation::Unknown,
                detail: Some("not used by this fixture".to_string()),
                observed_at: "2026-11-18T00:00:00Z".to_string(),
            }
        }
    }
}
