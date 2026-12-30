//! Lightweight, bounded background tmux Control Mode observer for unattached
//! primary Sessions (#5807).
//!
//! Reads raw `%output` chunks solely to feed [`Osc7501Store`] — no bootstrap
//! capture, no window resize, no screen buffer retention, and never mutates
//! terminal bytes. Sessions already attached in `SessionRegistry` are skipped
//! (their active attachment feeds the same store directly).
//!
//! Because `tmux -C attach` adds one client to tmux's `#{session_attached}`,
//! [`BackgroundOsc7501Observer::active_client_count`] reports `1` for every
//! Session currently held by this observer so `SessionWatcher` subtracts it
//! before publishing `attached_clients` / `status` to the Server.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::SystemTime;

use tokio::task::JoinHandle;
use tracing::debug;

use crate::session::activity::osc7501::Osc7501Store;
use crate::tmux::client::{ControlTransport, TmuxClient, TmuxEvent};
use crate::tmux::manager::{SessionInfo, SessionManager};

/// Maximum concurrent unattached primary Sessions watched in the background.
pub const MAX_BACKGROUND_OBSERVERS: usize = 64;

struct ObserverEntry {
    instance_id: String,
    client: TmuxClient,
    task: JoinHandle<()>,
}

/// Manages bounded background OSC 7501 observers for unattached primary Sessions.
pub struct BackgroundOsc7501Observer {
    tmux: Arc<SessionManager>,
    store: Arc<Osc7501Store>,
    entries: StdMutex<HashMap<String, ObserverEntry>>,
}

impl BackgroundOsc7501Observer {
    pub fn new(tmux: Arc<SessionManager>, store: Arc<Osc7501Store>) -> Self {
        Self {
            tmux,
            store,
            entries: StdMutex::new(HashMap::new()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, ObserverEntry>> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Number of background control clients this observer currently holds for
    /// `session_name` (`0` or `1`), subtracted from tmux's `session_attached`
    /// so background observation never inflates user `attached_clients`.
    pub fn active_client_count(&self, session_name: &str) -> u32 {
        u32::from(
            self.lock()
                .get(session_name)
                .is_some_and(|entry| !entry.task.is_finished()),
        )
    }

    /// Reconcile active background observers against the current complete
    /// primary Session inventory and the set of Sessions currently attached
    /// through `SessionRegistry`.
    pub async fn reconcile_sessions(
        &self,
        sessions: &[SessionInfo],
        attached_check: impl Fn(&str) -> bool,
    ) {
        let desired: HashMap<&str, &str> = sessions
            .iter()
            .filter_map(|s| {
                let inst = s.instance_id.as_deref()?;
                if inst.trim().is_empty() || attached_check(&s.name) {
                    return None;
                }
                Some((s.name.as_str(), inst))
            })
            .collect();
        let desired_names: HashSet<&str> = desired.keys().copied().collect();

        let to_close: Vec<ObserverEntry> = {
            let mut map = self.lock();
            let mut stale = Vec::new();
            let mut kept = HashMap::new();
            for (name, entry) in map.drain() {
                let should_remove = entry.task.is_finished()
                    || desired.get(name.as_str()).copied() != Some(entry.instance_id.as_str());
                if should_remove {
                    stale.push(entry);
                } else {
                    kept.insert(name, entry);
                }
            }
            *map = kept;
            stale
        };
        for mut entry in to_close {
            entry.client.close().await;
            entry.task.abort();
        }

        let current_count = self.lock().len();
        let mut budget = MAX_BACKGROUND_OBSERVERS.saturating_sub(current_count);
        if budget == 0 {
            return;
        }

        let mut candidates: Vec<(String, String)> = desired
            .into_iter()
            .filter(|(name, _)| desired_names.contains(name))
            .map(|(name, inst)| (name.to_string(), inst.to_string()))
            .collect();
        candidates.sort_by(|a, b| a.0.cmp(&b.0));

        let existing_keys: HashSet<String> = self.lock().keys().cloned().collect();
        for (session_name, instance_id) in candidates {
            if budget == 0 {
                break;
            }
            if existing_keys.contains(&session_name) {
                continue;
            }
            let cmd = self.tmux.tmux_dep().cmd();
            let mut client =
                match TmuxClient::connect_with(cmd.as_sdk(), &session_name, ControlTransport::Pipe)
                {
                    Ok(client) => client,
                    Err(error) => {
                        debug!(
                            session = %session_name,
                            "background OSC 7501 observer attach failed: {error:#}"
                        );
                        continue;
                    }
                };
            let Some(mut events) = client.take_events() else {
                client.close().await;
                continue;
            };
            let store = Arc::clone(&self.store);
            let name_clone = session_name.clone();
            let inst_clone = instance_id.clone();
            let task = tokio::spawn(async move {
                while let Some(event) = events.recv().await {
                    match event {
                        TmuxEvent::Output(chunk) => {
                            let _ = store.feed_bytes(
                                &name_clone,
                                &inst_clone,
                                &chunk.pane_id,
                                &chunk.data,
                                SystemTime::now(),
                            );
                        }
                        TmuxEvent::Exited | TmuxEvent::SourceLost { .. } => break,
                        TmuxEvent::Handshaken
                        | TmuxEvent::Resize { .. }
                        | TmuxEvent::CaptureStarted
                        | TmuxEvent::Capture { .. } => {}
                    }
                }
            });
            self.lock().insert(
                session_name,
                ObserverEntry {
                    instance_id,
                    client,
                    task,
                },
            );
            budget -= 1;
        }
    }

    /// Cleanly close every active background observer client.
    pub async fn shutdown(&self) {
        let entries: Vec<ObserverEntry> = self.lock().drain().map(|(_, entry)| entry).collect();
        for mut entry in entries {
            entry.client.close().await;
            entry.task.abort();
        }
    }
}
