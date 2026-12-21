//! Ordered stream timeline, bootstrap checkpoint validation, and reconcile
//! handling (`#4695` Phase 4).
//!
//! Consumes `agent.terminal.output` and `agent.terminal.resize` in one ordered
//! `(stream_epoch, stream_seq)` timeline:
//! - Fresh bootstrap snapshots (`payload.bootstrap.is_some()`) are distinguished
//!   from live incremental output and validated for `cut_consistency`,
//!   `fidelity`, `truncated`, and strict Base64 decoding.
//! - Duplicates, gaps, stale epochs, invalid payloads, and reconcile-required
//!   notices are detected explicitly; gaps trigger `agent.terminal.stream.resume`
//!   instead of silently advancing the cursor.
//! - **Never** emits `agent.terminal.output.applied` or
//!   `client.terminal.output.progress` merely from OS stdout write/flush.

use base64::Engine as _;
use nession_client::{proto_msg, wire};
use nession_protocol::contracts::terminal::v1::{
    TerminalCheckpointCutConsistency, TerminalCheckpointFidelity, TerminalOutputPayload,
    TerminalReconcileAction, TerminalReconcileRequiredPayload, TerminalResizePayload,
    TerminalResumeRecovery, TerminalStreamEventPayload, TerminalStreamResumePayload,
    TerminalStreamResumeResponse,
};

use crate::terminal::attach::AttachReceipt;

/// Action returned by [`StreamConsumer`] for each incoming stream frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamAction {
    /// Apply a fresh bootstrap snapshot (replace local screen).
    ApplyBootstrap {
        bytes: Vec<u8>,
        pane_cols: Option<u16>,
        pane_rows: Option<u16>,
        verified: bool,
        degraded_notice: Option<String>,
    },
    /// Write ordered live output bytes to the local TTY.
    WriteLive(Vec<u8>),
    /// Apply an authoritative resize event in timeline order.
    ApplyResize {
        cols: u16,
        rows: u16,
        control_generation: Option<u64>,
    },
    /// Replay a contiguous sequence of events from a verified `stream.resume` reply.
    ReplayBatch(Vec<StreamAction>),
    /// Contiguous gap detected — issue `agent.terminal.stream.resume`.
    RequestResume { stream_epoch: u64, after_seq: u64 },
    /// Unrecoverable epoch/retention/payload drift — fresh bootstrap/reattach required.
    ReattachRequired(String),
    /// Duplicate or stale-epoch event — safely dropped without writing to TTY.
    Ignore,
}

/// Ordered stream timeline consumer for one attached Session.
#[derive(Debug, Clone)]
pub struct StreamConsumer {
    pub session_name: String,
    pub subscriber_generation: Option<u64>,
    pub stream_epoch: Option<u64>,
    pub last_applied_seq: u64,
    pub verified_checkpoint: bool,
    pub degraded_reason: Option<String>,
}

impl StreamConsumer {
    pub fn from_receipt(receipt: &AttachReceipt) -> Self {
        Self {
            session_name: receipt.session_name.clone(),
            subscriber_generation: receipt.subscriber_generation,
            stream_epoch: receipt.stream_epoch,
            // A fresh CLI process has not applied any stream events yet; pre-receipt
            // frames queued before `ok` may carry seq <= receipt.stream_cursor and
            // must not be mistaken for already-applied duplicates.
            last_applied_seq: 0,
            verified_checkpoint: false,
            degraded_reason: None,
        }
    }

    /// Build a correlated `agent.terminal.stream.resume` request frame.
    pub fn build_resume_frame(
        session_name: &str,
        stream_epoch: u64,
        after_seq: u64,
        request_id: &str,
    ) -> String {
        let mut msg = proto_msg(
            wire::AGENT_TERMINAL_STREAM_RESUME,
            TerminalStreamResumePayload {
                session_name: session_name.to_string(),
                stream_epoch,
                after_seq,
            },
        );
        msg.id = request_id.to_string();
        serde_json::to_string(&msg).unwrap_or_default()
    }

    /// Process an incoming `agent.terminal.output` payload.
    pub fn on_output(&mut self, payload: &TerminalOutputPayload) -> StreamAction {
        if payload.session_name != self.session_name {
            return StreamAction::Ignore;
        }
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&payload.data) else {
            let reason = "malformed base64 in agent.terminal.output".to_string();
            self.degraded_reason = Some(reason.clone());
            self.verified_checkpoint = false;
            return StreamAction::ReattachRequired(reason);
        };

        if let Some(boot) = &payload.bootstrap {
            let is_atomic = boot.cut_consistency == Some(TerminalCheckpointCutConsistency::Atomic);
            let is_full_vt = boot.fidelity == Some(TerminalCheckpointFidelity::FullVt);
            let has_cut = boot.stream_epoch.is_some() && boot.through_seq.is_some();

            if let Some(ep) = boot.stream_epoch {
                self.stream_epoch = Some(ep);
            }
            if let Some(through) = boot.through_seq {
                self.last_applied_seq = through;
            }

            if is_atomic && is_full_vt && !boot.truncated && has_cut {
                self.verified_checkpoint = true;
                self.degraded_reason = None;
                return StreamAction::ApplyBootstrap {
                    bytes,
                    pane_cols: boot.pane_cols,
                    pane_rows: boot.pane_rows,
                    verified: true,
                    degraded_notice: None,
                };
            }

            // Unverified, screen-only, partial, or truncated checkpoint: never
            // claim full VT synchronization.
            let mut reasons = Vec::new();
            if !is_atomic {
                reasons.push("unverified cut");
            }
            if !is_full_vt {
                reasons.push("screen-only/partial fidelity");
            }
            if boot.truncated {
                reasons.push("truncated history");
            }
            let notice = format!(
                "bootstrap checkpoint degraded ({}): external emulator modes cannot be assumed fully reconstructed",
                reasons.join(", ")
            );
            self.verified_checkpoint = false;
            self.degraded_reason = Some(notice.clone());
            return StreamAction::ApplyBootstrap {
                bytes,
                pane_cols: boot.pane_cols,
                pane_rows: boot.pane_rows,
                verified: false,
                degraded_notice: Some(notice),
            };
        }

        // Live output event.
        match self.advance_timeline(payload.stream_epoch, payload.stream_seq) {
            TimelineStep::Apply => StreamAction::WriteLive(bytes),
            TimelineStep::Ignore => StreamAction::Ignore,
            TimelineStep::Gap {
                stream_epoch,
                after_seq,
            } => StreamAction::RequestResume {
                stream_epoch,
                after_seq,
            },
            TimelineStep::Reattach(reason) => StreamAction::ReattachRequired(reason),
        }
    }

    /// Process an incoming `agent.terminal.resize` payload in the same ordered timeline.
    pub fn on_resize(&mut self, payload: &TerminalResizePayload) -> StreamAction {
        if payload.session_name != self.session_name {
            return StreamAction::Ignore;
        }
        match self.advance_timeline(payload.stream_epoch, payload.stream_seq) {
            TimelineStep::Apply => StreamAction::ApplyResize {
                cols: payload.cols,
                rows: payload.rows,
                control_generation: payload.control_generation,
            },
            TimelineStep::Ignore => StreamAction::Ignore,
            TimelineStep::Gap {
                stream_epoch,
                after_seq,
            } => StreamAction::RequestResume {
                stream_epoch,
                after_seq,
            },
            TimelineStep::Reattach(reason) => StreamAction::ReattachRequired(reason),
        }
    }

    /// Process an `agent.terminal.stream.resume` reply.
    pub fn on_resume_response(&mut self, resp: &TerminalStreamResumeResponse) -> StreamAction {
        if resp.session_name != self.session_name {
            return StreamAction::Ignore;
        }
        if !resp.epoch_match {
            let reason = format!(
                "stream resume epoch mismatch (live epoch {})",
                resp.stream_epoch
            );
            self.verified_checkpoint = false;
            self.degraded_reason = Some(reason.clone());
            return StreamAction::ReattachRequired(reason);
        }
        if matches!(
            resp.recovery,
            Some(TerminalResumeRecovery::CheckpointRequired | TerminalResumeRecovery::Unavailable)
        ) || resp.complete != Some(true)
        {
            let reason = format!(
                "stream resume incomplete (complete={:?}, recovery={:?}, first_available={:?})",
                resp.complete, resp.recovery, resp.first_available_seq
            );
            self.verified_checkpoint = false;
            self.degraded_reason = Some(reason.clone());
            return StreamAction::ReattachRequired(reason);
        }

        let mut actions = Vec::with_capacity(resp.events.len());
        for ev in &resp.events {
            match ev {
                TerminalStreamEventPayload::Output {
                    session_name,
                    stream_epoch,
                    stream_seq,
                    data,
                } => {
                    if session_name != &self.session_name {
                        continue;
                    }
                    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else {
                        let reason = "malformed base64 in stream.resume output event".to_string();
                        self.verified_checkpoint = false;
                        self.degraded_reason = Some(reason.clone());
                        return StreamAction::ReattachRequired(reason);
                    };
                    match self.advance_timeline(Some(*stream_epoch), Some(*stream_seq)) {
                        TimelineStep::Apply => actions.push(StreamAction::WriteLive(bytes)),
                        TimelineStep::Ignore => {}
                        TimelineStep::Gap { .. } | TimelineStep::Reattach(_) => {
                            let reason = "non-contiguous event inside stream.resume replay".into();
                            self.verified_checkpoint = false;
                            self.degraded_reason = Some(reason);
                            return StreamAction::ReattachRequired(
                                "non-contiguous event inside stream.resume replay".into(),
                            );
                        }
                    }
                }
                TerminalStreamEventPayload::Resize {
                    session_name,
                    stream_epoch,
                    stream_seq,
                    cols,
                    rows,
                    control_generation,
                } => {
                    if session_name != &self.session_name {
                        continue;
                    }
                    match self.advance_timeline(Some(*stream_epoch), Some(*stream_seq)) {
                        TimelineStep::Apply => actions.push(StreamAction::ApplyResize {
                            cols: *cols,
                            rows: *rows,
                            control_generation: *control_generation,
                        }),
                        TimelineStep::Ignore => {}
                        TimelineStep::Gap { .. } | TimelineStep::Reattach(_) => {
                            let reason = "non-contiguous resize inside stream.resume replay".into();
                            self.verified_checkpoint = false;
                            self.degraded_reason = Some(reason);
                            return StreamAction::ReattachRequired(
                                "non-contiguous resize inside stream.resume replay".into(),
                            );
                        }
                    }
                }
            }
        }
        StreamAction::ReplayBatch(actions)
    }

    /// Process an `agent.terminal.reconcile-required` notification.
    pub fn on_reconcile_required(
        &mut self,
        notice: &TerminalReconcileRequiredPayload,
    ) -> StreamAction {
        if notice.session_name != self.session_name {
            return StreamAction::Ignore;
        }
        if let Some(sub_gen) = self.subscriber_generation {
            if notice.subscriber_generation != sub_gen {
                return StreamAction::Ignore;
            }
        }
        self.verified_checkpoint = false;
        let reason = format!(
            "agent requested reconcile (reason={:?}, action={:?}, head_seq={})",
            notice.reason, notice.action, notice.head_seq
        );
        self.degraded_reason = Some(reason.clone());
        match notice.action {
            TerminalReconcileAction::Resume => StreamAction::RequestResume {
                stream_epoch: notice.stream_epoch,
                after_seq: self.last_applied_seq,
            },
            TerminalReconcileAction::Reattach => StreamAction::ReattachRequired(reason),
        }
    }

    fn advance_timeline(&mut self, epoch: Option<u64>, seq: Option<u64>) -> TimelineStep {
        let (Some(ep), Some(seq)) = (epoch, seq) else {
            // Unsequenced level/legacy frame: apply directly.
            return TimelineStep::Apply;
        };

        match self.stream_epoch {
            None => {
                self.stream_epoch = Some(ep);
                self.last_applied_seq = seq;
                TimelineStep::Apply
            }
            Some(cur_ep) if ep < cur_ep => TimelineStep::Ignore,
            Some(cur_ep) if ep > cur_ep => {
                let reason =
                    format!("stream epoch jumped from {cur_ep} to {ep} without fresh bootstrap");
                self.verified_checkpoint = false;
                self.degraded_reason = Some(reason.clone());
                TimelineStep::Reattach(reason)
            }
            Some(_) => {
                if seq <= self.last_applied_seq {
                    TimelineStep::Ignore
                } else if self.last_applied_seq == 0 || seq == self.last_applied_seq + 1 {
                    self.last_applied_seq = seq;
                    TimelineStep::Apply
                } else {
                    self.verified_checkpoint = false;
                    TimelineStep::Gap {
                        stream_epoch: ep,
                        after_seq: self.last_applied_seq,
                    }
                }
            }
        }
    }
}

enum TimelineStep {
    Apply,
    Ignore,
    Gap { stream_epoch: u64, after_seq: u64 },
    Reattach(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use nession_protocol::contracts::terminal::v1::TerminalBootstrapPayload;

    fn make_consumer(epoch: u64, cursor: u64) -> StreamConsumer {
        StreamConsumer {
            session_name: "work".into(),
            subscriber_generation: Some(5),
            stream_epoch: Some(epoch),
            last_applied_seq: cursor,
            verified_checkpoint: false,
            degraded_reason: None,
        }
    }

    #[test]
    fn ordered_output_and_resize_detect_duplicates_gaps_and_stale_epochs() {
        let mut c = make_consumer(2, 10);

        // Contiguous output seq 11
        let out11 = TerminalOutputPayload {
            session_name: "work".into(),
            data: base64::engine::general_purpose::STANDARD.encode(b"ok"),
            stream_epoch: Some(2),
            stream_seq: Some(11),
            bootstrap: None,
        };
        assert_eq!(c.on_output(&out11), StreamAction::WriteLive(b"ok".to_vec()));
        assert_eq!(c.last_applied_seq, 11);

        // Duplicate seq 11 ignored
        assert_eq!(c.on_output(&out11), StreamAction::Ignore);

        // Contiguous resize seq 12
        let rsz12 = TerminalResizePayload {
            session_name: "work".into(),
            cols: 120,
            rows: 35,
            control_generation: Some(1),
            stream_epoch: Some(2),
            stream_seq: Some(12),
        };
        assert_eq!(
            c.on_resize(&rsz12),
            StreamAction::ApplyResize {
                cols: 120,
                rows: 35,
                control_generation: Some(1),
            }
        );
        assert_eq!(c.last_applied_seq, 12);

        // Stale epoch 1 ignored
        let stale = TerminalOutputPayload {
            session_name: "work".into(),
            data: base64::engine::general_purpose::STANDARD.encode(b"old"),
            stream_epoch: Some(1),
            stream_seq: Some(99),
            bootstrap: None,
        };
        assert_eq!(c.on_output(&stale), StreamAction::Ignore);

        // Gap seq 15 triggers RequestResume(epoch=2, after_seq=12)
        let gap = TerminalOutputPayload {
            session_name: "work".into(),
            data: base64::engine::general_purpose::STANDARD.encode(b"future"),
            stream_epoch: Some(2),
            stream_seq: Some(15),
            bootstrap: None,
        };
        assert_eq!(
            c.on_output(&gap),
            StreamAction::RequestResume {
                stream_epoch: 2,
                after_seq: 12
            }
        );
        assert_eq!(c.last_applied_seq, 12);
    }

    #[test]
    fn unverified_or_partial_bootstrap_is_marked_degraded_and_invalid_b64_fails() {
        let mut c = make_consumer(1, 0);

        let partial_boot = TerminalOutputPayload {
            session_name: "work".into(),
            data: base64::engine::general_purpose::STANDARD.encode(b"screen"),
            stream_epoch: None,
            stream_seq: None,
            bootstrap: Some(TerminalBootstrapPayload {
                requested_lines: 200,
                truncated: false,
                cut_consistency: Some(TerminalCheckpointCutConsistency::Unverified),
                fidelity: Some(TerminalCheckpointFidelity::ScreenOnly),
                stream_epoch: Some(1),
                through_seq: Some(5),
                pane_cols: Some(120),
                pane_rows: Some(40),
            }),
        };
        match c.on_output(&partial_boot) {
            StreamAction::ApplyBootstrap {
                verified,
                degraded_notice,
                pane_cols,
                pane_rows,
                ..
            } => {
                assert!(!verified);
                assert!(degraded_notice.is_some());
                assert_eq!(pane_cols, Some(120));
                assert_eq!(pane_rows, Some(40));
            }
            other => panic!("expected ApplyBootstrap, got {other:?}"),
        }

        // Invalid Base64 triggers ReattachRequired
        let bad = TerminalOutputPayload {
            session_name: "work".into(),
            data: "!!!not-base64!!!".into(),
            stream_epoch: Some(1),
            stream_seq: Some(6),
            bootstrap: None,
        };
        assert!(matches!(
            c.on_output(&bad),
            StreamAction::ReattachRequired(_)
        ));
    }
}
