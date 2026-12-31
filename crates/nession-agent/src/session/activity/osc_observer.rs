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
use std::time::{Duration, Instant, SystemTime};

use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tracing::debug;

use crate::session::activity::osc7501::{Osc7501FeedSource, Osc7501Store};
use crate::tmux::client::{ControlTransport, TmuxClient, TmuxEvent};
use crate::tmux::manager::{SessionInfo, SessionManager};

/// Maximum concurrent unattached primary Sessions watched in the background.
pub const MAX_BACKGROUND_OBSERVERS: usize = 64;
/// Overlap grace window kept after a Session becomes attached so OSC 7501
/// frames emitted during attach/detach handoff are never dropped (#5830 SC-02).
pub const DEFAULT_HANDOFF_GRACE: Duration = Duration::from_secs(5);
const HANDOFF_HANDSHAKE_TIMEOUT: Duration = Duration::from_millis(250);

struct ObserverEntry {
    instance_id: String,
    attached_since: Option<Instant>,
    client: TmuxClient,
    task: JoinHandle<()>,
}

/// Manages bounded background OSC 7501 observers for unattached primary Sessions.
pub struct BackgroundOsc7501Observer {
    tmux: Arc<SessionManager>,
    store: Arc<Osc7501Store>,
    handoff_grace: Duration,
    entries: StdMutex<HashMap<String, ObserverEntry>>,
}

impl BackgroundOsc7501Observer {
    pub fn new(tmux: Arc<SessionManager>, store: Arc<Osc7501Store>) -> Self {
        Self {
            tmux,
            store,
            handoff_grace: DEFAULT_HANDOFF_GRACE,
            entries: StdMutex::new(HashMap::new()),
        }
    }

    pub fn with_handoff_grace(mut self, grace: Duration) -> Self {
        self.handoff_grace = grace;
        self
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

    /// Attach-before-detach handoff hook (#5830 SC-02): ensure a background
    /// observer is attached and handshaken before closing the last foreground
    /// PTY attachment so OSC 7501 transition frames during detach are preserved.
    pub async fn ensure_session_observed(&self, session_name: &str, instance_id: &str) {
        if session_name.is_empty() || instance_id.is_empty() {
            return;
        }
        let stale = {
            let mut map = self.lock();
            if let Some(entry) = map.get_mut(session_name) {
                if !entry.task.is_finished() && entry.instance_id == instance_id {
                    entry.attached_since = None;
                    return;
                }
            }
            if map.len() >= MAX_BACKGROUND_OBSERVERS && !map.contains_key(session_name) {
                return;
            }
            map.remove(session_name)
        };
        if let Some(mut old) = stale {
            old.client.close().await;
            old.task.abort();
        }
        if let Some((entry, handshaken_rx)) = self.spawn_entry(session_name, instance_id).await {
            self.lock().insert(session_name.to_string(), entry);
            let _ = tokio::time::timeout(HANDOFF_HANDSHAKE_TIMEOUT, handshaken_rx).await;
        }
    }

    async fn spawn_entry(
        &self,
        session_name: &str,
        instance_id: &str,
    ) -> Option<(ObserverEntry, oneshot::Receiver<()>)> {
        let cmd = self.tmux.tmux_dep().cmd();
        let mut client =
            match TmuxClient::connect_with(cmd.as_sdk(), session_name, ControlTransport::Pipe) {
                Ok(client) => client,
                Err(error) => {
                    debug!(
                        session = %session_name,
                        "background OSC 7501 observer attach failed: {error:#}"
                    );
                    return None;
                }
            };
        let Some(mut events) = client.take_events() else {
            client.close().await;
            return None;
        };
        let store = Arc::clone(&self.store);
        let name_clone = session_name.to_string();
        let inst_clone = instance_id.to_string();
        let (handshaken_tx, handshaken_rx) = oneshot::channel();
        let task = tokio::spawn(async move {
            let mut handshaken_tx = Some(handshaken_tx);
            while let Some(event) = events.recv().await {
                match event {
                    TmuxEvent::Output(chunk) => {
                        let _ = store.feed_bytes_from(
                            Osc7501FeedSource::BackgroundObserver,
                            &name_clone,
                            &inst_clone,
                            &chunk.pane_id,
                            &chunk.data,
                            SystemTime::now(),
                        );
                    }
                    TmuxEvent::Handshaken => {
                        if let Some(tx) = handshaken_tx.take() {
                            let _ = tx.send(());
                        }
                    }
                    TmuxEvent::Exited | TmuxEvent::SourceLost { .. } => break,
                    TmuxEvent::Resize { .. }
                    | TmuxEvent::CaptureStarted
                    | TmuxEvent::Capture { .. } => {}
                }
            }
        });
        Some((
            ObserverEntry {
                instance_id: instance_id.to_string(),
                attached_since: None,
                client,
                task,
            },
            handshaken_rx,
        ))
    }

    /// Reconcile active background observers against the current complete
    /// primary Session inventory and the set of Sessions currently attached
    /// through `SessionRegistry`.
    ///
    /// Existing observers stay alive for `handoff_grace` after a Session
    /// becomes attached so OSC 7501 frames emitted during the attach handoff
    /// are never dropped (#5830 SC-02).
    pub async fn reconcile_sessions(
        &self,
        sessions: &[SessionInfo],
        attached_check: impl Fn(&str) -> bool,
    ) {
        let now = Instant::now();
        let live: HashMap<&str, (&str, bool)> = sessions
            .iter()
            .filter_map(|s| {
                let inst = s.instance_id.as_deref()?;
                if inst.trim().is_empty() {
                    return None;
                }
                Some((s.name.as_str(), (inst, attached_check(&s.name))))
            })
            .collect();

        let to_close: Vec<ObserverEntry> = {
            let mut map = self.lock();
            let mut stale = Vec::new();
            let mut kept = HashMap::new();
            for (name, mut entry) in map.drain() {
                let should_remove = if entry.task.is_finished() {
                    true
                } else {
                    match live.get(name.as_str()).copied() {
                        Some((inst, is_attached)) if inst == entry.instance_id.as_str() => {
                            if is_attached {
                                let since = entry.attached_since.get_or_insert(now);
                                now.duration_since(*since) >= self.handoff_grace
                            } else {
                                entry.attached_since = None;
                                false
                            }
                        }
                        _ => true,
                    }
                };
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

        let mut candidates: Vec<(String, String)> = live
            .into_iter()
            .filter(|(_, (_, is_attached))| !is_attached)
            .map(|(name, (inst, _))| (name.to_string(), inst.to_string()))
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
            let Some((entry, _)) = self.spawn_entry(&session_name, &instance_id).await else {
                continue;
            };
            self.lock().insert(session_name, entry);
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
