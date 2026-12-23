//! Generation-scoped bounded pending input queue and `#1307` ACK reconciliation
//! (`#4695` Phase 4).
//!
//! - Assigns monotonic `(input_epoch, seq_start, seq_end)` and current
//!   `control_generation` to outgoing `agent.terminal.input` frames.
//! - Retains unacknowledged chunks in a strictly bounded queue (max chunks,
//!   max bytes, max age).
//! - On `agent.terminal.input.ack`, drops applied chunks (`<= applied_through`)
//!   on the same `(input_epoch, control_generation)`, or reports explicit
//!   uncertainty if epoch/lease changed.
//! - On reconnect, reconciles against the Agent's `input_applied_through` on
//!   the **same proven session, input_epoch, and control_generation** before
//!   re-sending unapplied non-expired chunks — preventing duplicate PTY writes
//!   after a lost ACK while refusing blind replay across uncertain boundaries.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use base64::Engine as _;
use nession_client::{proto_msg, wire};
use nession_protocol::contracts::terminal::v1::{TerminalInputAckPayload, TerminalInputPayload};

/// Maximum unacknowledged input chunks retained in memory.
pub const MAX_PENDING_INPUT_CHUNKS: usize = 128;
/// Maximum total raw bytes retained in the pending input queue.
pub const MAX_PENDING_INPUT_BYTES: usize = 256 * 1024;
/// Maximum age of an unacknowledged chunk eligible for safe resend on reconnect.
pub const MAX_PENDING_INPUT_AGE: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
struct PendingChunk {
    seq: u64,
    bytes: Vec<u8>,
    sent_at: Instant,
    control_generation: Option<u64>,
    input_epoch: u64,
}

/// Outcome of processing an `agent.terminal.input.ack` notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputAckOutcome {
    /// Applied cursor advanced cleanly on the current epoch.
    Advanced { applied_through: u64 },
    /// Epoch or lease moved on while unacknowledged input was in flight.
    Uncertain {
        dropped_chunks: usize,
        reason: String,
    },
    /// Ignored (different session or legacy unsequenced state).
    Ignored,
}

/// Outcome of reconciling pending input after a transport reconnect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputReconcileOutcome {
    /// Nothing was pending or everything was already applied on the Agent.
    Clean { acked_chunks: usize },
    /// Unapplied, non-expired chunks safe to resend on the same proven identity.
    Resend {
        acked_chunks: usize,
        frames: Vec<String>,
    },
    /// Uncertain boundary (epoch/lease/session changed or chunks expired):
    /// pending input was cleared rather than blindly replayed.
    UncertainDropped {
        dropped_chunks: usize,
        reason: String,
    },
}

/// Bounded pending input queue for one CLI terminal session.
#[derive(Debug)]
pub struct PendingInputQueue {
    session_name: String,
    input_epoch: Option<u64>,
    control_generation: Option<u64>,
    applied_through: u64,
    next_seq: u64,
    entries: VecDeque<PendingChunk>,
    total_bytes: usize,
    max_chunks: usize,
    max_bytes: usize,
    max_age: Duration,
}

impl PendingInputQueue {
    pub fn new(
        session_name: String,
        input_epoch: Option<u64>,
        applied_through: Option<u64>,
        control_generation: Option<u64>,
    ) -> Self {
        let applied = applied_through.unwrap_or(0);
        Self {
            session_name,
            input_epoch,
            control_generation,
            applied_through: applied,
            next_seq: applied + 1,
            entries: VecDeque::new(),
            total_bytes: 0,
            max_chunks: MAX_PENDING_INPUT_CHUNKS,
            max_bytes: MAX_PENDING_INPUT_BYTES,
            max_age: MAX_PENDING_INPUT_AGE,
        }
    }

    #[cfg(test)]
    pub fn with_limits(mut self, max_chunks: usize, max_bytes: usize, max_age: Duration) -> Self {
        self.max_chunks = max_chunks;
        self.max_bytes = max_bytes;
        self.max_age = max_age;
        self
    }

    pub fn pending_chunks(&self) -> usize {
        self.entries.len()
    }

    pub fn applied_through(&self) -> u64 {
        self.applied_through
    }

    pub fn input_epoch(&self) -> Option<u64> {
        self.input_epoch
    }

    /// Update the active `control_generation` (e.g. after `acquire`).
    ///
    /// When the lease generation advances, any unacknowledged chunks stamped
    /// with an older generation can never be admitted by the Agent (stale
    /// `control_generation` is rejected as `not_controller`), so drop them and
    /// realign `next_seq` with `applied_through + 1` when no pending entries
    /// remain.
    pub fn set_control_generation(&mut self, generation: Option<u64>) {
        if let (Some(new_gen), Some(old_gen)) = (generation, self.control_generation) {
            if new_gen > old_gen {
                self.entries
                    .retain(|chunk| chunk.control_generation == Some(new_gen));
                self.total_bytes = self.entries.iter().map(|chunk| chunk.bytes.len()).sum();
                if self.entries.is_empty() {
                    self.next_seq = self.applied_through.saturating_add(1);
                }
            }
        }
        self.control_generation = generation;
    }

    /// Invalidate and drop all pending input on a lease handoff away from us.
    ///
    /// Realigns `next_seq` to `applied_through + 1` so inputs sent after a
    /// future takeover continue the Agent's input cursor without a gap.
    pub fn invalidate_on_handoff(&mut self) -> usize {
        let dropped = self.entries.len();
        self.entries.clear();
        self.total_bytes = 0;
        self.next_seq = self.applied_through.saturating_add(1);
        dropped
    }

    /// Enqueue raw bytes and construct the sequenced `agent.terminal.input` frame.
    ///
    /// Fails explicitly if the pending buffer is full (rather than silently
    /// dropping or unboundedly growing).
    pub fn enqueue_frame(&mut self, data: &[u8], now: Instant) -> Result<String> {
        if let Some(epoch) = self.input_epoch {
            if self.entries.len() >= self.max_chunks
                || self.total_bytes + data.len() > self.max_bytes
            {
                bail!(
                    "pending input buffer full ({} chunks, {} bytes unacknowledged); refusing to queue more input until Agent ACKs",
                    self.entries.len(),
                    self.total_bytes
                );
            }
            let seq = self.next_seq;
            self.next_seq += 1;
            self.total_bytes += data.len();
            self.entries.push_back(PendingChunk {
                seq,
                bytes: data.to_vec(),
                sent_at: now,
                control_generation: self.control_generation,
                input_epoch: epoch,
            });
            let payload = TerminalInputPayload {
                session_name: self.session_name.clone(),
                data: base64::engine::general_purpose::STANDARD.encode(data),
                control_generation: self.control_generation,
                input_epoch: Some(epoch),
                seq_start: Some(seq),
                seq_end: Some(seq),
            };
            let msg = proto_msg(wire::AGENT_TERMINAL_INPUT, payload);
            Ok(serde_json::to_string(&msg)?)
        } else {
            // Legacy Agent without input_epoch: still fence with control_generation.
            let payload = TerminalInputPayload {
                session_name: self.session_name.clone(),
                data: base64::engine::general_purpose::STANDARD.encode(data),
                control_generation: self.control_generation,
                input_epoch: None,
                seq_start: None,
                seq_end: None,
            };
            let msg = proto_msg(wire::AGENT_TERMINAL_INPUT, payload);
            Ok(serde_json::to_string(&msg)?)
        }
    }

    /// Process an `agent.terminal.input.ack` notification.
    pub fn on_ack(&mut self, ack: &TerminalInputAckPayload) -> InputAckOutcome {
        if ack.session_name != self.session_name {
            return InputAckOutcome::Ignored;
        }
        if let (Some(ack_gen), Some(our_gen)) = (ack.control_generation, self.control_generation) {
            if ack_gen > our_gen {
                if ack.applied_through > self.applied_through {
                    self.applied_through = ack.applied_through;
                }
                let dropped = self.invalidate_on_handoff();
                self.control_generation = Some(ack_gen);
                if dropped > 0 {
                    return InputAckOutcome::Uncertain {
                        dropped_chunks: dropped,
                        reason: format!(
                            "control generation moved from {our_gen} to {ack_gen}; {dropped} unacknowledged input chunk(s) invalidated"
                        ),
                    };
                }
            }
        }

        if self.input_epoch != Some(ack.input_epoch) {
            let dropped = self.invalidate_on_handoff();
            let prev = self.input_epoch;
            self.input_epoch = Some(ack.input_epoch);
            self.applied_through = ack.applied_through;
            self.next_seq = ack.applied_through + 1;
            if dropped > 0 {
                return InputAckOutcome::Uncertain {
                    dropped_chunks: dropped,
                    reason: format!(
                        "input epoch changed ({prev:?} -> {}); {dropped} unacknowledged chunk(s) not replayed",
                        ack.input_epoch
                    ),
                };
            }
            return InputAckOutcome::Advanced {
                applied_through: ack.applied_through,
            };
        }

        if ack.applied_through > self.applied_through {
            self.applied_through = ack.applied_through;
        }
        while let Some(front) = self.entries.front() {
            if front.seq <= self.applied_through {
                if let Some(removed) = self.entries.pop_front() {
                    self.total_bytes = self.total_bytes.saturating_sub(removed.bytes.len());
                }
            } else {
                break;
            }
        }
        if self.next_seq <= self.applied_through {
            self.next_seq = self.applied_through.saturating_add(1);
        }
        InputAckOutcome::Advanced {
            applied_through: self.applied_through,
        }
    }

    /// Reconcile pending input after reconnecting and receiving a fresh [`AttachReceipt`].
    pub fn reconcile_after_reconnect(
        &mut self,
        same_session_identity: bool,
        new_input_epoch: Option<u64>,
        new_applied_through: Option<u64>,
        new_control_generation: Option<u64>,
        now: Instant,
    ) -> InputReconcileOutcome {
        let had_pending = self.entries.len();

        let same_epoch = new_input_epoch.is_some() && new_input_epoch == self.input_epoch;
        let same_lease = new_control_generation == self.control_generation;

        if !same_session_identity || !same_epoch || !same_lease {
            let dropped = self.invalidate_on_handoff();
            self.input_epoch = new_input_epoch;
            self.control_generation = new_control_generation;
            self.applied_through = new_applied_through.unwrap_or(0);
            self.next_seq = self.applied_through + 1;
            if dropped > 0 {
                return InputReconcileOutcome::UncertainDropped {
                    dropped_chunks: dropped,
                    reason: format!(
                        "cannot safely replay {dropped} unacknowledged input chunk(s) across changed identity/epoch/lease"
                    ),
                };
            }
            return InputReconcileOutcome::Clean { acked_chunks: 0 };
        }

        let applied = new_applied_through.unwrap_or(self.applied_through);
        if applied > self.applied_through {
            self.applied_through = applied;
        }

        let mut acked_chunks = 0;
        while let Some(front) = self.entries.front() {
            if front.seq <= self.applied_through {
                if let Some(removed) = self.entries.pop_front() {
                    self.total_bytes = self.total_bytes.saturating_sub(removed.bytes.len());
                    acked_chunks += 1;
                }
            } else {
                break;
            }
        }

        if self.entries.is_empty() {
            return InputReconcileOutcome::Clean { acked_chunks };
        }

        // Refuse to replay expired chunks; drop and surface uncertainty instead.
        if self
            .entries
            .iter()
            .any(|c| now.saturating_duration_since(c.sent_at) > self.max_age)
        {
            let dropped = self.invalidate_on_handoff();
            self.next_seq = self.applied_through + 1;
            return InputReconcileOutcome::UncertainDropped {
                dropped_chunks: dropped,
                reason: format!(
                    "{dropped} unacknowledged input chunk(s) expired (>{:?}); refusing blind replay",
                    self.max_age
                ),
            };
        }

        // Only resend unapplied chunks whose sequence continues `applied_through`.
        let mut frames = Vec::with_capacity(self.entries.len());
        for chunk in &self.entries {
            let payload = TerminalInputPayload {
                session_name: self.session_name.clone(),
                data: base64::engine::general_purpose::STANDARD.encode(&chunk.bytes),
                control_generation: chunk.control_generation,
                input_epoch: Some(chunk.input_epoch),
                seq_start: Some(chunk.seq),
                seq_end: Some(chunk.seq),
            };
            if let Ok(encoded) =
                serde_json::to_string(&proto_msg(wire::AGENT_TERMINAL_INPUT, payload))
            {
                frames.push(encoded);
            }
        }
        let _ = had_pending;
        InputReconcileOutcome::Resend {
            acked_chunks,
            frames,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lost_ack_reconciles_without_duplicate_replay_and_resends_only_unapplied() {
        let now = Instant::now();
        let mut q = PendingInputQueue::new("work".into(), Some(7), Some(0), Some(2));
        let f1 = q.enqueue_frame(b"cmd1\r", now).unwrap();
        let f2 = q.enqueue_frame(b"cmd2\r", now).unwrap();
        assert_eq!(q.pending_chunks(), 2);

        // Verify wire fields on first frame.
        let v1: serde_json::Value = serde_json::from_str(&f1).unwrap();
        assert_eq!(v1["payload"]["input_epoch"], 7);
        assert_eq!(v1["payload"]["seq_start"], 1);
        assert_eq!(v1["payload"]["seq_end"], 1);
        assert_eq!(v1["payload"]["control_generation"], 2);
        let _ = f2;

        // Reconnect to same session/epoch/generation where Agent already applied seq 1.
        match q.reconcile_after_reconnect(true, Some(7), Some(1), Some(2), now) {
            InputReconcileOutcome::Resend {
                acked_chunks,
                frames,
            } => {
                assert_eq!(acked_chunks, 1);
                assert_eq!(frames.len(), 1);
                let v: serde_json::Value = serde_json::from_str(&frames[0]).unwrap();
                assert_eq!(v["payload"]["seq_start"], 2);
                assert_eq!(v["payload"]["seq_end"], 2);
            }
            other => panic!("expected Resend of seq 2 only, got {other:?}"),
        }
    }

    #[test]
    fn changed_epoch_or_expired_input_is_never_blindly_replayed() {
        let t0 = Instant::now();
        let mut q = PendingInputQueue::new("work".into(), Some(7), Some(0), Some(2)).with_limits(
            4,
            1024,
            Duration::from_secs(5),
        );
        q.enqueue_frame(b"rm -rf /tmp/x\r", t0).unwrap();

        // Epoch changed on reconnect -> UncertainDropped, zero replay!
        let outcome = q.reconcile_after_reconnect(true, Some(8), Some(0), Some(2), t0);
        assert!(matches!(
            outcome,
            InputReconcileOutcome::UncertainDropped {
                dropped_chunks: 1,
                ..
            }
        ));
        assert_eq!(q.pending_chunks(), 0);

        // Expired chunk -> UncertainDropped, zero replay!
        q.enqueue_frame(b"echo late\r", t0).unwrap();
        let expired = q.reconcile_after_reconnect(
            true,
            Some(8),
            Some(0),
            Some(2),
            t0 + Duration::from_secs(10),
        );
        assert!(matches!(
            expired,
            InputReconcileOutcome::UncertainDropped {
                dropped_chunks: 1,
                ..
            }
        ));
    }

    #[test]
    fn bounded_pending_queue_fails_explicitly_when_full() {
        let now = Instant::now();
        let mut q = PendingInputQueue::new("work".into(), Some(1), Some(0), Some(1)).with_limits(
            2,
            16,
            Duration::from_secs(10),
        );
        q.enqueue_frame(b"1234", now).unwrap();
        q.enqueue_frame(b"5678", now).unwrap();
        assert!(q.enqueue_frame(b"90", now).is_err());

        // ACK frees capacity.
        let ack = TerminalInputAckPayload {
            session_name: "work".into(),
            input_epoch: 1,
            applied_through: 2,
            control_generation: Some(1),
        };
        assert_eq!(
            q.on_ack(&ack),
            InputAckOutcome::Advanced { applied_through: 2 }
        );
        assert_eq!(q.pending_chunks(), 0);
        q.enqueue_frame(b"90", now).unwrap();
    }

    #[test]
    fn handoff_and_generation_advance_realign_next_seq_to_prevent_input_gap() {
        let now = Instant::now();
        // CLI holds gen 2, sends seq 1 right as another peer took gen 3 on the Agent
        // (so Agent rejected seq 1 as `not_controller` and applied_through stays 0).
        let mut q = PendingInputQueue::new("work".into(), Some(1), Some(0), Some(2));
        let stale_frame = q.enqueue_frame(b"\r", now).unwrap();
        let v_stale: serde_json::Value = serde_json::from_str(&stale_frame).unwrap();
        assert_eq!(v_stale["payload"]["seq_start"], 1);
        assert_eq!(q.pending_chunks(), 1);

        // LostControl invalidates pending entries and MUST reset next_seq to 1.
        assert_eq!(q.invalidate_on_handoff(), 1);
        q.set_control_generation(Some(4));
        let after_takeover = q.enqueue_frame(b"echo SC04_CLI_CTRL_OK\r", now).unwrap();
        let v_after: serde_json::Value = serde_json::from_str(&after_takeover).unwrap();
        assert_eq!(v_after["payload"]["control_generation"], 4);
        assert_eq!(v_after["payload"]["seq_start"], 1);
        assert_eq!(v_after["payload"]["seq_end"], 1);

        // Even if control_generation advances directly without an explicit LostControl
        // callback, stale-generation entries are dropped and next_seq realigns.
        let mut q2 = PendingInputQueue::new("work".into(), Some(1), Some(0), Some(2));
        q2.enqueue_frame(b"\r", now).unwrap();
        q2.set_control_generation(Some(4));
        assert_eq!(q2.pending_chunks(), 0);
        let resumed = q2.enqueue_frame(b"ok\r", now).unwrap();
        let v_resumed: serde_json::Value = serde_json::from_str(&resumed).unwrap();
        assert_eq!(v_resumed["payload"]["seq_start"], 1);
        assert_eq!(v_resumed["payload"]["seq_end"], 1);
    }

    #[test]
    fn observer_input_ack_from_other_peer_advances_next_seq() {
        let now = Instant::now();
        let mut q = PendingInputQueue::new("work".into(), Some(1), Some(0), Some(2));

        // Another peer takes gen 3 and applies seq 1..=5.
        let ack = TerminalInputAckPayload {
            session_name: "work".into(),
            input_epoch: 1,
            applied_through: 5,
            control_generation: Some(3),
        };
        assert_eq!(
            q.on_ack(&ack),
            InputAckOutcome::Advanced { applied_through: 5 }
        );

        // CLI reacquires gen 4 and sends input -> must continue at seq 6, not 1.
        q.set_control_generation(Some(4));
        let next = q.enqueue_frame(b"cmd\r", now).unwrap();
        let v: serde_json::Value = serde_json::from_str(&next).unwrap();
        assert_eq!(v["payload"]["seq_start"], 6);
        assert_eq!(v["payload"]["seq_end"], 6);
    }
}
