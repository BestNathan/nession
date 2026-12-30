//! Agent-side durable Timer desired/tombstone store (#3807).
//!
//! Enforces strict `(epoch, revision)` monotonicity and tombstone
//! non-resurrection across crashes and reconnects, and realizes active Timers
//! through the probed `SchedulerRegistry` (#3808: `systemd` user / `launchd`
//! LaunchAgent / bounded `internal` fallback) pointing at the opaque trusted
//! dispatcher (`nession-agent --timer-dispatch`). Stage 3 (#3809) adds the
//! generic `ExecutorRegistry` and durable `RunManager`.

pub mod executor;
pub mod executors_v2;
pub mod observability;
pub mod run_manager;
pub mod scheduler;
pub mod session_executor;
pub mod trigger;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use nession_protocol::contracts::timer::v1::{
    AgentTimerApplyPayload, AgentTimerApplyResponsePayload, AgentTimerReconcilePayload,
    AgentTimerReconcileResponsePayload, AgentTimerStatusResponsePayload, TimerDeploymentStatus,
    TimerDesiredItem, TimerObservedEntry, TimerTombstone,
};
use serde::{Deserialize, Serialize};
use tracing::warn;

use self::scheduler::{SchedulerError, SchedulerRegistry};

pub const DEFAULT_PROVIDER_KIND: &str = "internal";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredTimerEntry {
    epoch: u64,
    revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    desired: Option<TimerDesiredItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tombstone: Option<TimerTombstone>,
    observed: TimerObservedEntry,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedTimerState {
    entries: BTreeMap<String, StoredTimerEntry>,
}

/// Crash-safe, `0600` disk-backed store of Timer realizations for one Agent.
pub struct AgentTimerStore {
    path: Option<PathBuf>,
    registry: Arc<SchedulerRegistry>,
    inner: Mutex<PersistedTimerState>,
}

impl AgentTimerStore {
    /// Open or initialize a durable Timer state file at `path` using the
    /// default bounded in-memory `internal` scheduler provider.
    pub fn open(path: PathBuf) -> Self {
        Self::open_with_scheduler(path, Arc::new(SchedulerRegistry::in_memory()))
    }

    /// Open or initialize a durable Timer state file backed by `registry`.
    pub fn open_with_scheduler(path: PathBuf, registry: Arc<SchedulerRegistry>) -> Self {
        let state = match load_state(&path) {
            Ok(s) => s,
            Err(e) => {
                warn!(
                    "Failed to read Timer state at {}: {e:#}; starting empty",
                    path.display()
                );
                PersistedTimerState::default()
            }
        };
        Self {
            path: Some(path),
            registry,
            inner: Mutex::new(state),
        }
    }

    /// Create an in-memory store (tests only).
    pub fn in_memory() -> Self {
        Self::with_scheduler(Arc::new(SchedulerRegistry::in_memory()))
    }

    /// Create an in-memory store backed by `registry` (tests only).
    pub fn with_scheduler(registry: Arc<SchedulerRegistry>) -> Self {
        Self {
            path: None,
            registry,
            inner: Mutex::new(PersistedTimerState::default()),
        }
    }

    /// Access the composed `SchedulerRegistry`.
    pub fn scheduler(&self) -> &Arc<SchedulerRegistry> {
        &self.registry
    }

    /// Apply one desired Timer revision or tombstone idempotently under
    /// `(timer_id, epoch, revision)`.
    pub fn apply(&self, payload: AgentTimerApplyPayload) -> AgentTimerApplyResponsePayload {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(_) => {
                return AgentTimerApplyResponsePayload {
                    accepted: false,
                    observed: None,
                    stale_ignored: false,
                    error: Some("timer store mutex poisoned".into()),
                };
            }
        };

        let result = match (payload.desired, payload.tombstone) {
            (Some(item), None) => apply_desired_locked(&mut guard, item, now_ms, &self.registry),
            (None, Some(tomb)) => apply_tombstone_locked(&mut guard, tomb, now_ms, &self.registry),
            _ => {
                return AgentTimerApplyResponsePayload {
                    accepted: false,
                    observed: None,
                    stale_ignored: false,
                    error: Some(
                        "agent.timer.apply requires exactly one of desired or tombstone".into(),
                    ),
                };
            }
        };

        if let Some(path) = &self.path {
            if let Err(e) = persist_state(path, &guard) {
                return AgentTimerApplyResponsePayload {
                    accepted: false,
                    observed: Some(result.0),
                    stale_ignored: result.1,
                    error: Some(format!("failed to persist timer state: {e}")),
                };
            }
        }

        AgentTimerApplyResponsePayload {
            accepted: true,
            observed: Some(result.0),
            stale_ignored: result.1,
            error: None,
        }
    }

    /// Reconcile a full desired snapshot plus tombstones from Server.
    ///
    /// Tombstones always take precedence and stale `(epoch, revision)` items
    /// cannot overwrite or resurrect newer entries.
    pub fn reconcile(
        &self,
        payload: AgentTimerReconcilePayload,
    ) -> AgentTimerReconcileResponsePayload {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(_) => {
                return AgentTimerReconcileResponsePayload {
                    success: false,
                    observed: Vec::new(),
                    error: Some("timer store mutex poisoned".into()),
                };
            }
        };

        for tomb in payload.tombstones {
            let _ = apply_tombstone_locked(&mut guard, tomb, now_ms, &self.registry);
        }
        for item in payload.desired {
            let _ = apply_desired_locked(&mut guard, item, now_ms, &self.registry);
        }
        // Sweep orphaned Nession-owned units/plists not backed by an enabled entry.
        if let Ok(provider) = self.registry.select_active() {
            if let Ok(owned) = provider.list_owned() {
                for real in owned {
                    let keep = guard
                        .entries
                        .get(&real.timer_id)
                        .and_then(|e| e.desired.as_ref())
                        .is_some_and(|d| {
                            d.definition.enabled && d.definition.deleted_at_ms.is_none()
                        });
                    if !keep {
                        if let Err(err) = provider.remove(&real.timer_id) {
                            warn!("Failed to sweep orphaned timer `{}`: {err}", real.timer_id);
                        }
                    }
                }
            }
        }

        if let Some(path) = &self.path {
            if let Err(e) = persist_state(path, &guard) {
                return AgentTimerReconcileResponsePayload {
                    success: false,
                    observed: guard.entries.values().map(|e| e.observed.clone()).collect(),
                    error: Some(format!("failed to persist reconciled timer state: {e}")),
                };
            }
        }

        AgentTimerReconcileResponsePayload {
            success: true,
            observed: guard.entries.values().map(|e| e.observed.clone()).collect(),
            error: None,
        }
    }

    /// Query observed entries (all or filtered by `timer_id`) and probed
    /// `SchedulerProvider` diagnostics.
    pub fn status(&self, timer_id: Option<&str>) -> AgentTimerStatusResponsePayload {
        let providers = self.registry.probe_all();
        let active_provider = self
            .registry
            .select_active()
            .ok()
            .map(|p| p.kind().to_string());
        let Ok(guard) = self.inner.lock() else {
            return AgentTimerStatusResponsePayload {
                success: false,
                active_provider,
                entries: Vec::new(),
                error: Some("timer store mutex poisoned".into()),
                providers,
                executors: Vec::new(),
            };
        };
        let entries = guard
            .entries
            .values()
            .filter(|e| timer_id.is_none_or(|id| e.observed.timer_id == id))
            .map(|e| e.observed.clone())
            .collect();
        AgentTimerStatusResponsePayload {
            success: true,
            active_provider,
            entries,
            error: None,
            providers,
            executors: Vec::new(),
        }
    }

    /// Return the current desired Timer item (if present and non-tombstoned).
    pub fn get_desired(&self, timer_id: &str) -> Option<TimerDesiredItem> {
        let guard = self.inner.lock().ok()?;
        let entry = guard.entries.get(timer_id)?;
        if entry.tombstone.is_some() {
            return None;
        }
        entry.desired.clone()
    }

    /// Clean up a consumed one-shot OS scheduler unit/plist (e.g. `launchd`
    /// `StartCalendarInterval` `Once` schedule lacks a year field and would
    /// otherwise re-fire yearly, #5771). Preserves ownership marker checks.
    pub fn cleanup_consumed_once(&self, timer_id: &str, epoch: u64, revision: u64) -> bool {
        let is_matching_once = {
            let Ok(guard) = self.inner.lock() else {
                return false;
            };
            let Some(entry) = guard.entries.get(timer_id) else {
                return false;
            };
            if entry.tombstone.is_some() || entry.epoch != epoch || entry.revision != revision {
                return false;
            }
            entry.desired.as_ref().is_some_and(|d| {
                matches!(
                    d.definition.schedule,
                    nession_protocol::contracts::timer::v1::TimerSchedule::Once { .. }
                )
            })
        };
        if !is_matching_once {
            return false;
        }
        if let Ok(provider) = self.registry.select_active() {
            if let Err(err) = provider.remove(timer_id) {
                warn!("Failed to clean up consumed one-shot timer `{timer_id}`: {err}");
                return false;
            }
            return true;
        }
        false
    }

    /// Snapshot all observed entries for reconnect reporting to Server.
    pub fn observed_snapshot(&self) -> Vec<TimerObservedEntry> {
        self.inner
            .lock()
            .map(|g| g.entries.values().map(|e| e.observed.clone()).collect())
            .unwrap_or_default()
    }
}

fn realization_status_from_error(err: SchedulerError) -> (TimerDeploymentStatus, String) {
    let msg = err.message.clone();
    let status = if err.is_blocking() {
        TimerDeploymentStatus::Blocked
    } else {
        TimerDeploymentStatus::Degraded
    };
    (status, msg)
}

/// Apply one desired entry; returns `(observed, stale_ignored)`.
fn apply_desired_locked(
    state: &mut PersistedTimerState,
    item: TimerDesiredItem,
    now_ms: i64,
    registry: &SchedulerRegistry,
) -> (TimerObservedEntry, bool) {
    let timer_id = item.definition.timer_id.clone();
    let incoming_epoch = item.epoch;
    let incoming_rev = item.definition.revision;

    if let Some(existing) = state.entries.get(&timer_id) {
        if existing.tombstone.is_some() && incoming_epoch <= existing.epoch {
            return (existing.observed.clone(), true);
        }
        if incoming_epoch < existing.epoch
            || (incoming_epoch == existing.epoch && incoming_rev < existing.revision)
        {
            return (existing.observed.clone(), true);
        }
        if incoming_epoch == existing.epoch && incoming_rev == existing.revision {
            return (existing.observed.clone(), false);
        }
    }

    let (status, provider_kind, next_due_at_ms, last_error) =
        if item.definition.deleted_at_ms.is_some() {
            match registry.select_active() {
                Ok(p) => match p.remove(&timer_id) {
                    Ok(()) => (
                        TimerDeploymentStatus::Tombstoned,
                        Some(p.kind().to_string()),
                        None,
                        None,
                    ),
                    Err(err) => {
                        let (st, msg) = realization_status_from_error(err);
                        (st, Some(p.kind().to_string()), None, Some(msg))
                    }
                },
                Err(_) => (TimerDeploymentStatus::Tombstoned, None, None, None),
            }
        } else if item.definition.enabled {
            match registry.select_active() {
                Ok(p) => match p.install_or_update(&item) {
                    Ok(real) => (
                        TimerDeploymentStatus::Ready,
                        Some(real.provider_kind),
                        real.next_due_at_ms,
                        None,
                    ),
                    Err(err) => {
                        let (st, msg) = realization_status_from_error(err);
                        (st, Some(p.kind().to_string()), None, Some(msg))
                    }
                },
                Err(err) => {
                    let (st, msg) = realization_status_from_error(err);
                    (st, None, None, Some(msg))
                }
            }
        } else {
            match registry.select_active() {
                Ok(p) => match p.remove(&timer_id) {
                    Ok(()) => (
                        TimerDeploymentStatus::Disabled,
                        Some(p.kind().to_string()),
                        None,
                        None,
                    ),
                    Err(err) => {
                        let (st, msg) = realization_status_from_error(err);
                        (st, Some(p.kind().to_string()), None, Some(msg))
                    }
                },
                Err(_) => (TimerDeploymentStatus::Disabled, None, None, None),
            }
        };

    let observed = TimerObservedEntry {
        timer_id: timer_id.clone(),
        epoch: incoming_epoch,
        applied_revision: incoming_rev,
        deployment_status: status,
        provider_kind,
        next_due_at_ms,
        observed_at_ms: now_ms,
        last_error,
        tombstoned: item.definition.deleted_at_ms.is_some(),
    };
    state.entries.insert(
        timer_id,
        StoredTimerEntry {
            epoch: incoming_epoch,
            revision: incoming_rev,
            desired: Some(item),
            tombstone: None,
            observed: observed.clone(),
        },
    );
    (observed, false)
}

/// Apply one tombstone; returns `(observed, stale_ignored)`.
fn apply_tombstone_locked(
    state: &mut PersistedTimerState,
    tomb: TimerTombstone,
    now_ms: i64,
    registry: &SchedulerRegistry,
) -> (TimerObservedEntry, bool) {
    let timer_id = tomb.timer_id.clone();
    if let Some(existing) = state.entries.get(&timer_id) {
        if tomb.epoch < existing.epoch
            || (tomb.epoch == existing.epoch && tomb.revision < existing.revision)
        {
            return (existing.observed.clone(), true);
        }
    }
    let mut last_error = None;
    let provider_kind = match registry.select_active() {
        Ok(p) => {
            if let Err(err) = p.remove(&timer_id) {
                last_error = Some(err.message);
            }
            Some(p.kind().to_string())
        }
        Err(_) => None,
    };
    let observed = TimerObservedEntry {
        timer_id: timer_id.clone(),
        epoch: tomb.epoch,
        applied_revision: tomb.revision,
        deployment_status: TimerDeploymentStatus::Tombstoned,
        provider_kind,
        next_due_at_ms: None,
        observed_at_ms: now_ms,
        last_error,
        tombstoned: true,
    };
    state.entries.insert(
        timer_id,
        StoredTimerEntry {
            epoch: tomb.epoch,
            revision: tomb.revision,
            desired: None,
            tombstone: Some(tomb),
            observed: observed.clone(),
        },
    );
    (observed, false)
}

fn load_state(path: &Path) -> Result<PersistedTimerState> {
    if !path.exists() {
        return Ok(PersistedTimerState::default());
    }
    let bytes = std::fs::read(path)
        .with_context(|| format!("failed to read timer state {}", path.display()))?;
    let state: PersistedTimerState = serde_json::from_slice(&bytes)
        .with_context(|| format!("failed to parse timer state {}", path.display()))?;
    Ok(state)
}

fn persist_state(path: &Path, state: &PersistedTimerState) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create timer state dir {}", parent.display()))?;
    }
    let bytes = serde_json::to_vec_pretty(state).context("failed to serialize timer state")?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, &bytes)
        .with_context(|| format!("failed to write temp timer state {}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path)
        .with_context(|| format!("failed to rename temp timer state to {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nession_protocol::contracts::timer::v1::{
        TimerDefinition, TimerExecutionPolicy, TimerExecutorBinding, TimerOwner,
        TimerPlacementPolicy, TimerSchedule,
    };
    use serde_json::json;

    fn sample_item(timer_id: &str, epoch: u64, revision: u64, enabled: bool) -> TimerDesiredItem {
        TimerDesiredItem {
            definition: TimerDefinition {
                timer_id: timer_id.into(),
                owner: TimerOwner::User {
                    owner_id: "u1".into(),
                },
                name: "Test".into(),
                description: None,
                schedule: TimerSchedule::Interval {
                    every_seconds: 60,
                    start_at_ms: None,
                },
                executor: TimerExecutorBinding {
                    executor_type: "session".into(),
                    executor_version: 1,
                    config_revision: 1,
                    config: json!({ "mode": "existing_session" }),
                },
                placement_policy: TimerPlacementPolicy::Agent {
                    agent_id: "agent-a".into(),
                },
                execution_policy: TimerExecutionPolicy::default(),
                enabled,
                revision,
                deleted_at_ms: None,
                created_at_ms: 1,
                updated_at_ms: revision as i64,
            },
            agent_id: "agent-a".into(),
            epoch,
            lease: None,
            materialized: None,
        }
    }

    #[test]
    fn apply_enforces_epoch_revision_and_tombstone_non_resurrection() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("timers-state.json");
        let store = AgentTimerStore::open(path.clone());

        let r1 = store.apply(AgentTimerApplyPayload {
            desired: Some(sample_item("t1", 1, 2, true)),
            tombstone: None,
        });
        assert!(r1.accepted && !r1.stale_ignored);
        assert_eq!(
            r1.observed.unwrap().deployment_status,
            TimerDeploymentStatus::Ready
        );

        // Stale revision ignored.
        let stale = store.apply(AgentTimerApplyPayload {
            desired: Some(sample_item("t1", 1, 1, false)),
            tombstone: None,
        });
        assert!(stale.accepted && stale.stale_ignored);
        assert_eq!(stale.observed.unwrap().applied_revision, 2);

        // Tombstone at epoch 2, rev 3.
        let tomb = store.apply(AgentTimerApplyPayload {
            desired: None,
            tombstone: Some(TimerTombstone {
                timer_id: "t1".into(),
                epoch: 2,
                revision: 3,
                deleted_at_ms: 50,
            }),
        });
        assert!(tomb.accepted && tomb.observed.unwrap().tombstoned);

        // Reconnect reconcile carrying stale desired entry cannot resurrect.
        let rec = store.reconcile(AgentTimerReconcilePayload {
            agent_id: "agent-a".into(),
            desired: vec![sample_item("t1", 1, 9, true)],
            tombstones: vec![],
        });
        assert!(rec.success);
        let st = store.status(Some("t1"));
        assert_eq!(st.entries.len(), 1);
        assert_eq!(
            st.entries[0].deployment_status,
            TimerDeploymentStatus::Tombstoned
        );

        // Reload from disk preserves tombstone.
        let reloaded = AgentTimerStore::open(path);
        assert_eq!(
            reloaded.status(Some("t1")).entries[0].deployment_status,
            TimerDeploymentStatus::Tombstoned
        );
    }

    #[test]
    fn apply_malformed_and_status_all_and_observed_snapshot() {
        let store = AgentTimerStore::in_memory();

        let empty = store.apply(AgentTimerApplyPayload {
            desired: None,
            tombstone: None,
        });
        assert!(!empty.accepted);
        assert!(empty.error.is_some());

        let both = store.apply(AgentTimerApplyPayload {
            desired: Some(sample_item("t2", 1, 1, true)),
            tombstone: Some(TimerTombstone {
                timer_id: "t2".into(),
                epoch: 1,
                revision: 2,
                deleted_at_ms: 10,
            }),
        });
        assert!(!both.accepted);
        assert!(both.error.is_some());

        let first = store.apply(AgentTimerApplyPayload {
            desired: Some(sample_item("t2", 1, 1, false)),
            tombstone: None,
        });
        assert!(first.accepted && !first.stale_ignored);
        assert_eq!(
            first.observed.unwrap().deployment_status,
            TimerDeploymentStatus::Disabled
        );

        let dup = store.apply(AgentTimerApplyPayload {
            desired: Some(sample_item("t2", 1, 1, false)),
            tombstone: None,
        });
        assert!(dup.accepted && !dup.stale_ignored);

        assert_eq!(store.status(None).entries.len(), 1);
        assert_eq!(store.observed_snapshot().len(), 1);
    }

    #[test]
    fn store_converges_with_scheduler_sweeps_orphans_and_surfaces_blocked() {
        use self::scheduler::{
            CommandOutput, CommandRunner, SchedulerProvider, SystemdUserProvider,
        };

        struct OkRunner;
        impl CommandRunner for OkRunner {
            fn run(
                &self,
                _program: &str,
                _args: &[&str],
                _env: &[(&str, &str)],
            ) -> std::io::Result<CommandOutput> {
                Ok(CommandOutput {
                    status: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let unit_dir = dir.path().join("units");
        let triggers_dir = dir.path().join("triggers");
        let state_path = dir.path().join("timers-state.json");
        let provider = Arc::new(SystemdUserProvider::new(
            "agent-a".into(),
            unit_dir.clone(),
            triggers_dir,
            PathBuf::from("/usr/local/bin/nession-agent"),
            vec![],
            Arc::new(OkRunner),
        ));
        let registry = Arc::new(SchedulerRegistry::new(vec![provider.clone()], None));
        let store = AgentTimerStore::open_with_scheduler(state_path, Arc::clone(&registry));

        // Seed an orphan Nession-owned unit and a foreign unit.
        provider
            .install_or_update(&sample_item("orphan", 1, 1, true))
            .unwrap();
        let foreign = unit_dir.join("nession-timer-foreign.timer");
        std::fs::write(&foreign, "[Timer]\nOnBootSec=10s\n").unwrap();

        // Create -> update -> pause -> reconcile sweeps orphan and leaves foreign untouched.
        let r1 = store.apply(AgentTimerApplyPayload {
            desired: Some(sample_item("job", 1, 1, true)),
            tombstone: None,
        });
        assert_eq!(
            r1.observed.unwrap().deployment_status,
            TimerDeploymentStatus::Ready
        );
        assert!(unit_dir.join("nession-timer-job.timer").exists());

        let r2 = store.apply(AgentTimerApplyPayload {
            desired: Some(sample_item("job", 1, 2, false)),
            tombstone: None,
        });
        assert_eq!(
            r2.observed.unwrap().deployment_status,
            TimerDeploymentStatus::Disabled
        );
        assert!(!unit_dir.join("nession-timer-job.timer").exists());

        let rec = store.reconcile(AgentTimerReconcilePayload {
            agent_id: "agent-a".into(),
            desired: vec![sample_item("job", 1, 3, true)],
            tombstones: vec![],
        });
        assert!(rec.success);
        assert!(unit_dir.join("nession-timer-job.timer").exists());
        assert!(!unit_dir.join("nession-timer-orphan.timer").exists());
        assert!(foreign.exists());

        let st = store.status(None);
        assert_eq!(st.active_provider.as_deref(), Some("systemd"));
        assert_eq!(st.providers.len(), 1);

        // Unavailable requested provider marks Blocked, never Ready.
        let blocked_reg = Arc::new(SchedulerRegistry::new(
            vec![provider],
            Some("missing-provider".into()),
        ));
        let blocked_store = AgentTimerStore::with_scheduler(blocked_reg);
        let rb = blocked_store.apply(AgentTimerApplyPayload {
            desired: Some(sample_item("job-b", 1, 1, true)),
            tombstone: None,
        });
        assert_eq!(
            rb.observed.unwrap().deployment_status,
            TimerDeploymentStatus::Blocked
        );
        assert!(blocked_store.status(None).active_provider.is_none());
    }
}
