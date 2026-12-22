//! ControlLease state machine and fixed-column geometry enforcement (`#4695` Phase 3).
//!
//! Enforces the canonical Nession multi-client and sizing contracts:
//! - Explicit foreground `agent.terminal.control.acquire` on initial interactive attach
//!   (never on passive reconnect).
//! - Deliberate local takeover via `~c`.
//! - Generation-fenced `terminal.input` and `terminal.resize`; Observer cannot send
//!   input or resize.
//! - Agent's fixed column count (`terminal_cols`) is authoritative and never mutated
//!   by the CLI. When local TTY geometry cannot faithfully represent the shared grid,
//!   forwarding pauses with an actionable message until `SIGWINCH` confirms a match.

use nession_client::{proto_msg, wire};
use nession_protocol::contracts::terminal::v1::{
    TerminalControlAcquirePayload, TerminalControlAcquireResponse, TerminalControlChangedPayload,
    TerminalResizePayload,
};

use crate::terminal::attach::{AttachReceipt, ControlRole};

/// Outcome of applying an `agent.terminal.control.changed` notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlChangeOutcome {
    /// Stale generation (< current) — ignored.
    IgnoredStale,
    /// Transitioned from Controller to Observer — caller must invalidate pending input.
    LostControl,
    /// Transitioned from Observer to Controller.
    GainedControl,
    /// Generation/metadata updated without changing our role.
    Unchanged,
}

/// Session-scoped ControlLease consumer state.
#[derive(Debug, Clone)]
pub struct ControlState {
    pub own_subscription_id: String,
    pub role: ControlRole,
    pub control_generation: Option<u64>,
    pub controller_client_id: Option<String>,
    pub controller_subscription_id: Option<String>,
}

impl ControlState {
    /// Initialize lease state from a verified [`AttachReceipt`].
    pub fn from_receipt(own_subscription_id: String, receipt: &AttachReceipt) -> Self {
        let role = receipt.control_role.unwrap_or_else(|| {
            if receipt.controller_subscription_id.as_deref() == Some(own_subscription_id.as_str()) {
                ControlRole::Controller
            } else if receipt.control_generation.is_none() {
                // Legacy Agent without ControlLease metadata: allow interactive use.
                ControlRole::Controller
            } else {
                ControlRole::Observer
            }
        });
        Self {
            own_subscription_id,
            role,
            control_generation: receipt.control_generation,
            controller_client_id: receipt.controller_client_id.clone(),
            controller_subscription_id: receipt.controller_subscription_id.clone(),
        }
    }

    /// Whether the CLI should explicitly send `agent.terminal.control.acquire`
    /// right after attach.
    ///
    /// Foreground initial attach acquires if not already Controller; passive
    /// reconnect MUST NEVER steal control from another active peer.
    pub fn should_acquire_on_attach(&self, is_reconnect: bool) -> bool {
        if is_reconnect {
            return false;
        }
        self.role != ControlRole::Controller
    }

    pub fn is_controller(&self) -> bool {
        self.role == ControlRole::Controller
    }

    /// Build a correlated `agent.terminal.control.acquire` frame.
    pub fn build_acquire_frame(session_name: &str, request_id: &str) -> String {
        let mut msg = proto_msg(
            wire::AGENT_TERMINAL_CONTROL_ACQUIRE,
            TerminalControlAcquirePayload {
                session_name: session_name.to_string(),
            },
        );
        msg.id = request_id.to_string();
        serde_json::to_string(&msg).unwrap_or_default()
    }

    /// Apply a correlated `agent.terminal.control.acquire` reply.
    pub fn apply_acquire_response(&mut self, resp: &TerminalControlAcquireResponse) -> ControlRole {
        if let Some(cur) = self.control_generation {
            if resp.generation < cur {
                return self.role;
            }
        }
        self.control_generation = Some(resp.generation);
        self.controller_client_id = resp.controller_client_id.clone();
        self.controller_subscription_id = resp.controller_subscription_id.clone();
        self.role = match resp.role.as_str() {
            "controller" => ControlRole::Controller,
            _ => ControlRole::Observer,
        };
        self.role
    }

    /// Apply an `agent.terminal.control.changed` notification.
    pub fn apply_control_changed(
        &mut self,
        changed: &TerminalControlChangedPayload,
    ) -> ControlChangeOutcome {
        if let Some(cur) = self.control_generation {
            if changed.generation < cur {
                return ControlChangeOutcome::IgnoredStale;
            }
        }

        let prev_role = self.role;
        self.control_generation = Some(changed.generation);
        self.controller_client_id = changed.controller_client_id.clone();
        self.controller_subscription_id = changed.controller_subscription_id.clone();

        let new_role = if changed.controller_subscription_id.as_deref()
            == Some(self.own_subscription_id.as_str())
        {
            ControlRole::Controller
        } else {
            ControlRole::Observer
        };
        self.role = new_role;

        match (prev_role, new_role) {
            (ControlRole::Controller, ControlRole::Observer) => ControlChangeOutcome::LostControl,
            (ControlRole::Observer, ControlRole::Controller) => ControlChangeOutcome::GainedControl,
            _ => ControlChangeOutcome::Unchanged,
        }
    }
}

/// Result of checking local TTY geometry against the Session's authoritative grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GeometryVerdict {
    Compatible,
    Incompatible {
        required_cols: u16,
        required_rows: Option<u16>,
        local_cols: u16,
        local_rows: u16,
    },
}

impl GeometryVerdict {
    pub fn is_compatible(&self) -> bool {
        matches!(self, Self::Compatible)
    }

    /// Actionable human-readable pause notice for the local terminal.
    pub fn pause_notice(&self) -> Option<String> {
        match *self {
            Self::Compatible => None,
            Self::Incompatible {
                required_cols,
                required_rows: Some(req_rows),
                local_cols,
                local_rows,
            } => Some(format!(
                "[nession] Geometry mismatch (observer): session grid is {required_cols}x{req_rows}, local TTY is {local_cols}x{local_rows}. Resize your terminal to {required_cols}x{req_rows} (or take control with Enter then ~c) to resume."
            )),
            Self::Incompatible {
                required_cols,
                required_rows: None,
                local_cols,
                local_rows,
            } => Some(format!(
                "[nession] Geometry mismatch: session fixed width is {required_cols} cols, local TTY is {local_cols}x{local_rows}. Resize your terminal width to {required_cols} cols to resume."
            )),
        }
    }
}

/// Fixed-column geometry policy (`#2487` / `#4695` Phase 3).
#[derive(Debug, Clone)]
pub struct GeometryPolicy {
    pub canonical_cols: Option<u16>,
    pub authoritative_rows: Option<u16>,
    pub local_cols: u16,
    pub local_rows: u16,
}

impl GeometryPolicy {
    pub fn new(canonical_cols: Option<u16>, local_cols: u16, local_rows: u16) -> Self {
        Self {
            canonical_cols: canonical_cols.filter(|&c| c > 0),
            authoritative_rows: None,
            local_cols,
            local_rows,
        }
    }

    /// Update measured local TTY size (e.g., on `SIGWINCH`).
    pub fn update_local_size(&mut self, cols: u16, rows: u16) {
        if cols > 0 && rows > 0 {
            self.local_cols = cols;
            self.local_rows = rows;
        }
    }

    /// Adopt authoritative Session geometry from a bootstrap or recorded resize.
    ///
    /// Ignores a recorded resize whose `control_generation` is older than the
    /// current lease generation (`#2286`).
    pub fn apply_authoritative_geometry(
        &mut self,
        cols: u16,
        rows: u16,
        resize_generation: Option<u64>,
        current_generation: Option<u64>,
    ) -> bool {
        if let (Some(rgen), Some(cgen)) = (resize_generation, current_generation) {
            if rgen < cgen {
                return false;
            }
        }
        if cols > 0 {
            self.canonical_cols = Some(cols);
        }
        if rows > 0 {
            self.authoritative_rows = Some(rows);
        }
        true
    }

    /// Check whether the local TTY can faithfully represent the Session grid.
    pub fn evaluate(&self, role: ControlRole) -> GeometryVerdict {
        let Some(req_cols) = self.canonical_cols else {
            return GeometryVerdict::Compatible;
        };

        if self.local_cols != req_cols {
            return GeometryVerdict::Incompatible {
                required_cols: req_cols,
                required_rows: if role == ControlRole::Observer {
                    self.authoritative_rows
                } else {
                    None
                },
                local_cols: self.local_cols,
                local_rows: self.local_rows,
            };
        }

        if role == ControlRole::Observer {
            if let Some(req_rows) = self.authoritative_rows {
                if self.local_rows != req_rows {
                    return GeometryVerdict::Incompatible {
                        required_cols: req_cols,
                        required_rows: Some(req_rows),
                        local_cols: self.local_cols,
                        local_rows: self.local_rows,
                    };
                }
            }
        }

        GeometryVerdict::Compatible
    }

    /// Build an authorized `agent.terminal.resize` payload when allowed.
    ///
    /// Returns `None` if this client is an Observer or if local geometry does
    /// not match the Session's fixed column count. Never mutates `canonical_cols`.
    pub fn authorized_resize_frame(
        &self,
        session_name: &str,
        role: ControlRole,
        control_generation: Option<u64>,
    ) -> Option<String> {
        if role != ControlRole::Controller || !self.evaluate(role).is_compatible() {
            return None;
        }
        let cols = self.canonical_cols.unwrap_or(self.local_cols);
        let payload = TerminalResizePayload {
            session_name: session_name.to_string(),
            cols,
            rows: self.local_rows,
            control_generation,
            stream_epoch: None,
            stream_seq: None,
        };
        let msg = proto_msg(wire::AGENT_TERMINAL_RESIZE, payload);
        serde_json::to_string(&msg).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_receipt(role: ControlRole, gen: u64, cols: Option<u16>) -> AttachReceipt {
        AttachReceipt {
            session_name: "work".into(),
            subscriber_generation: Some(1),
            stream_epoch: Some(1),
            stream_cursor: Some(0),
            control_role: Some(role),
            control_generation: Some(gen),
            controller_client_id: Some("peer-a".into()),
            controller_subscription_id: Some(if role == ControlRole::Controller {
                "sub-cli".into()
            } else {
                "sub-other".into()
            }),
            input_epoch: Some(1),
            input_applied_through: Some(0),
            terminal_cols: cols,
            terminal_capabilities: vec![],
        }
    }

    #[test]
    fn passive_reconnect_never_acquires_control() {
        let receipt = sample_receipt(ControlRole::Observer, 3, Some(120));
        let ctrl = ControlState::from_receipt("sub-cli".into(), &receipt);
        assert!(ctrl.should_acquire_on_attach(false));
        assert!(!ctrl.should_acquire_on_attach(true));
    }

    #[test]
    fn control_changed_fences_stale_generations_and_detects_handoff() {
        let receipt = sample_receipt(ControlRole::Controller, 5, Some(100));
        let mut ctrl = ControlState::from_receipt("sub-cli".into(), &receipt);

        // Stale notice ignored.
        let stale = TerminalControlChangedPayload {
            session_name: "work".into(),
            generation: 4,
            controller_client_id: Some("other".into()),
            controller_subscription_id: Some("sub-other".into()),
        };
        assert_eq!(
            ctrl.apply_control_changed(&stale),
            ControlChangeOutcome::IgnoredStale
        );
        assert!(ctrl.is_controller());

        // Newer generation hands off to another peer.
        let handoff = TerminalControlChangedPayload {
            session_name: "work".into(),
            generation: 6,
            controller_client_id: Some("other".into()),
            controller_subscription_id: Some("sub-other".into()),
        };
        assert_eq!(
            ctrl.apply_control_changed(&handoff),
            ControlChangeOutcome::LostControl
        );
        assert!(!ctrl.is_controller());
        assert_eq!(ctrl.control_generation, Some(6));
    }

    #[test]
    fn fixed_column_geometry_enforces_exact_cols_and_observer_rows() {
        let mut geo = GeometryPolicy::new(Some(120), 80, 24);
        assert!(!geo.evaluate(ControlRole::Controller).is_compatible());
        assert!(geo
            .authorized_resize_frame("work", ControlRole::Controller, Some(2))
            .is_none());

        // Matching cols unlocks Controller resize (rows only, canonical cols preserved).
        geo.update_local_size(120, 40);
        assert!(geo.evaluate(ControlRole::Controller).is_compatible());
        let frame = geo
            .authorized_resize_frame("work", ControlRole::Controller, Some(2))
            .expect("controller resize allowed");
        let parsed: serde_json::Value = serde_json::from_str(&frame).unwrap();
        assert_eq!(parsed["payload"]["cols"], 120);
        assert_eq!(parsed["payload"]["rows"], 40);
        assert_eq!(parsed["payload"]["control_generation"], 2);

        // Observer cannot resize even when geometry matches.
        assert!(geo
            .authorized_resize_frame("work", ControlRole::Observer, Some(2))
            .is_none());

        // Observer with mismatched rows is incompatible until local rows match.
        assert!(geo.apply_authoritative_geometry(120, 30, Some(2), Some(2)));
        assert!(!geo.evaluate(ControlRole::Observer).is_compatible());
        geo.update_local_size(120, 30);
        assert!(geo.evaluate(ControlRole::Observer).is_compatible());
    }
}
