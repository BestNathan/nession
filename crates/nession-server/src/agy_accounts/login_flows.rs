//! In-memory single-flight tracker for active managed `agy login --no-browser`
//! flows on the Server (#5835).
//!
//! Enforces a 5-minute default TTL, single-flight per `agent_id` and per
//! case-insensitive `alias`, and lazy expiry pruning. Never holds a lock across
//! `.await`.

use std::collections::HashMap;
use std::sync::Mutex;

use chrono::{DateTime, Duration, Utc};

pub const DEFAULT_LOGIN_FLOW_TTL_MS: i64 = 300_000;

/// Metadata for one active Server-orchestrated login flow (no secrets/codes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgyLoginFlowRecord {
    pub flow_id: String,
    pub agent_id: String,
    pub alias: String,
    pub reauth_account_id: Option<String>,
    pub oauth_url: String,
    pub created_at_ms: i64,
    pub expires_at_ms: i64,
}

impl AgyLoginFlowRecord {
    pub fn expires_at_iso(&self) -> String {
        DateTime::<Utc>::from_timestamp_millis(self.expires_at_ms)
            .map(|dt| dt.to_rfc3339())
            .unwrap_or_else(|| (Utc::now() + Duration::seconds(300)).to_rfc3339())
    }
}

#[derive(Debug, Default)]
pub struct AgyLoginFlowStore {
    flows: Mutex<HashMap<String, AgyLoginFlowRecord>>,
    ttl_ms: i64,
}

impl AgyLoginFlowStore {
    pub fn new() -> Self {
        Self::with_ttl_ms(DEFAULT_LOGIN_FLOW_TTL_MS)
    }

    pub fn with_ttl_ms(ttl_ms: i64) -> Self {
        Self {
            flows: Mutex::new(HashMap::new()),
            ttl_ms: ttl_ms.max(1_000),
        }
    }

    pub fn ttl_ms(&self) -> i64 {
        self.ttl_ms
    }

    fn prune_expired_locked(map: &mut HashMap<String, AgyLoginFlowRecord>, now_ms: i64) {
        map.retain(|_, flow| flow.expires_at_ms > now_ms);
    }

    /// Check whether starting a flow on `agent_id` for `alias` violates single-flight.
    pub fn check_single_flight(
        &self,
        agent_id: &str,
        alias: &str,
        now_ms: i64,
    ) -> Result<(), String> {
        let mut map = self
            .flows
            .lock()
            .map_err(|_| "login flow tracker poisoned".to_string())?;
        Self::prune_expired_locked(&mut map, now_ms);
        if map.values().any(|f| f.agent_id == agent_id) {
            return Err(format!(
                "another AGY login flow is already in progress on Agent `{agent_id}`"
            ));
        }
        if map.values().any(|f| f.alias.eq_ignore_ascii_case(alias)) {
            return Err(format!(
                "another AGY login flow is already in progress for alias `{alias}`"
            ));
        }
        Ok(())
    }

    /// Register a newly started flow after the Agent returned an OAuth URL.
    pub fn insert(&self, record: AgyLoginFlowRecord, now_ms: i64) -> Result<(), String> {
        let mut map = self
            .flows
            .lock()
            .map_err(|_| "login flow tracker poisoned".to_string())?;
        Self::prune_expired_locked(&mut map, now_ms);
        if map.values().any(|f| f.agent_id == record.agent_id) {
            return Err(format!(
                "another AGY login flow is already in progress on Agent `{}`",
                record.agent_id
            ));
        }
        if map
            .values()
            .any(|f| f.alias.eq_ignore_ascii_case(&record.alias))
        {
            return Err(format!(
                "another AGY login flow is already in progress for alias `{}`",
                record.alias
            ));
        }
        map.insert(record.flow_id.clone(), record);
        Ok(())
    }

    /// Look up an active non-expired flow without consuming it.
    pub fn get_active(&self, flow_id: &str, now_ms: i64) -> Option<AgyLoginFlowRecord> {
        let mut map = self.flows.lock().ok()?;
        Self::prune_expired_locked(&mut map, now_ms);
        map.get(flow_id).cloned()
    }

    /// Consume and remove a flow by ID (returning `None` if missing or expired).
    pub fn take(&self, flow_id: &str, now_ms: i64) -> Option<AgyLoginFlowRecord> {
        let mut map = self.flows.lock().ok()?;
        Self::prune_expired_locked(&mut map, now_ms);
        map.remove(flow_id)
    }

    /// Remove a flow regardless of expiry and return it if present.
    pub fn remove_any(&self, flow_id: &str) -> Option<AgyLoginFlowRecord> {
        let mut map = self.flows.lock().ok()?;
        map.remove(flow_id)
    }
}
