//! Agent-side durable Timer desired/tombstone store (#3807).
//!
//! Enforces strict `(epoch, revision)` monotonicity and tombstone
//! non-resurrection across crashes and reconnects. Stage 2 (#3808) plugs
//! OS-native `SchedulerProvider` realization beneath this owner; Stage 3
//! (#3809) adds the generic `ExecutorRegistry` and durable `RunManager`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result};
use nession_protocol::contracts::timer::v1::{
    AgentTimerApplyPayload, AgentTimerApplyResponsePayload, AgentTimerReconcilePayload,
    AgentTimerReconcileResponsePayload, AgentTimerStatusResponsePayload, TimerDeploymentStatus,
    TimerDesiredItem, TimerObservedEntry, TimerTombstone,
};
use serde::{Deserialize, Serialize};
use tracing::warn;

pub const DEFAULT_PROVIDER_KIND: &str = "agent_store";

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
    inner: Mutex<PersistedTimerState>,
}

impl AgentTimerStore {
    /// Open or initialize a durable Timer state file at `path`.
    pub fn open(path: PathBuf) -> Self {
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
            inner: Mutex::new(state),
        }
    }

    /// Create an in-memory store (tests only).
    pub fn in_memory() -> Self {
        Self {
            path: None,
            inner: Mutex::new(PersistedTimerState::default()),
        }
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
            (Some(item), None) => apply_desired_locked(&mut guard, item, now_ms),
            (None, Some(tomb)) => apply_tombstone_locked(&mut guard, tomb, now_ms),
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
            let _ = apply_tombstone_locked(&mut guard, tomb, now_ms);
        }
        for item in payload.desired {
            let _ = apply_desired_locked(&mut guard, item, now_ms);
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

    /// Query observed entries (all or filtered by `timer_id`).
    pub fn status(&self, timer_id: Option<&str>) -> AgentTimerStatusResponsePayload {
        let Ok(guard) = self.inner.lock() else {
            return AgentTimerStatusResponsePayload {
                success: false,
                active_provider: Some(DEFAULT_PROVIDER_KIND.into()),
                entries: Vec::new(),
                error: Some("timer store mutex poisoned".into()),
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
            active_provider: Some(DEFAULT_PROVIDER_KIND.into()),
            entries,
            error: None,
        }
    }

    /// Snapshot all observed entries for reconnect reporting to Server.
    pub fn observed_snapshot(&self) -> Vec<TimerObservedEntry> {
        self.inner
            .lock()
            .map(|g| g.entries.values().map(|e| e.observed.clone()).collect())
            .unwrap_or_default()
    }
}

/// Apply one desired entry; returns `(observed, stale_ignored)`.
fn apply_desired_locked(
    state: &mut PersistedTimerState,
    item: TimerDesiredItem,
    now_ms: i64,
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

    let status = if item.definition.deleted_at_ms.is_some() {
        TimerDeploymentStatus::Tombstoned
    } else if item.definition.enabled {
        TimerDeploymentStatus::Ready
    } else {
        TimerDeploymentStatus::Disabled
    };
    let observed = TimerObservedEntry {
        timer_id: timer_id.clone(),
        epoch: incoming_epoch,
        applied_revision: incoming_rev,
        deployment_status: status,
        provider_kind: Some(DEFAULT_PROVIDER_KIND.into()),
        next_due_at_ms: None,
        observed_at_ms: now_ms,
        last_error: None,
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
) -> (TimerObservedEntry, bool) {
    let timer_id = tomb.timer_id.clone();
    if let Some(existing) = state.entries.get(&timer_id) {
        if tomb.epoch < existing.epoch
            || (tomb.epoch == existing.epoch && tomb.revision < existing.revision)
        {
            return (existing.observed.clone(), true);
        }
    }
    let observed = TimerObservedEntry {
        timer_id: timer_id.clone(),
        epoch: tomb.epoch,
        applied_revision: tomb.revision,
        deployment_status: TimerDeploymentStatus::Tombstoned,
        provider_kind: Some(DEFAULT_PROVIDER_KIND.into()),
        next_due_at_ms: None,
        observed_at_ms: now_ms,
        last_error: None,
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
}
