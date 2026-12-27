//! Bounded monotonic per-scope `(epoch, seq)` event stream and subscription
//! registry for the Unified Coding Agent Protocol (#5720).
//!
//! Zero I/O, strictly bounded memory per scope and total subscriptions.
//! Carries optional `correlation_session_event_id` linking transitions to
//! `#5581` Session Events without ever embedding transcript text in Session
//! Events.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Mutex;

use chrono::Utc;
use nession_protocol::contracts::coding_agent::{
    ChangesResponseV1, CodingAgentConversationRef, CodingAgentEvent, CodingAgentEventPayload,
    CodingAgentSessionRef, EventSubscriptionAction, EventSubscriptionScope,
    EventsSubscribeRequestV1, EventsSubscribeResponseV1, MessageRecordV3, ResetReason,
    MAX_BUFFERED_EVENTS,
};

use crate::Refusal;

pub const MAX_SCOPE_BUFFER: usize = 1024;
pub const MAX_SUBSCRIPTIONS: usize = 512;
pub const DEFAULT_CHANGES_LIMIT: u16 = 100;
pub const MAX_CHANGES_LIMIT: u16 = 256;
pub const DEFAULT_SUBSCRIPTION_BUFFER: u32 = 128;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum ScopeKey {
    Session {
        agent_id: String,
        session: String,
        provider_id: Option<String>,
    },
    Conversation {
        agent_id: String,
        provider_id: String,
        storage_scope_id: String,
        conversation_id: String,
    },
}

impl ScopeKey {
    fn from_scope(scope: &EventSubscriptionScope) -> Self {
        match scope {
            EventSubscriptionScope::Session {
                session_ref,
                provider_id,
            } => Self::Session {
                agent_id: session_ref.agent_id.clone(),
                session: session_ref.session.clone(),
                provider_id: provider_id.clone(),
            },
            EventSubscriptionScope::Conversation { conversation_ref } => Self::Conversation {
                agent_id: conversation_ref.scope.agent_id.clone(),
                provider_id: conversation_ref.scope.provider_id.clone(),
                storage_scope_id: conversation_ref.scope.storage_scope_id.clone(),
                conversation_id: conversation_ref.provider_conversation_id.clone(),
            },
        }
    }
}

struct ScopeBuffer {
    epoch: String,
    next_seq: u64,
    oldest_retained_seq: u64,
    events: VecDeque<CodingAgentEvent>,
    /// Last synced canonical snapshot for conversation delta detection.
    last_source_generation: Option<String>,
    last_records: BTreeMap<String, MessageRecordV3>,
}

impl ScopeBuffer {
    fn new(epoch: String) -> Self {
        Self {
            epoch,
            next_seq: 1,
            oldest_retained_seq: 1,
            events: VecDeque::new(),
            last_source_generation: None,
            last_records: BTreeMap::new(),
        }
    }

    fn watermark_seq(&self) -> u64 {
        self.next_seq.saturating_sub(1)
    }

    fn push(
        &mut self,
        correlation_session_event_id: Option<String>,
        payload: CodingAgentEventPayload,
        occurred_at_ms: i64,
    ) -> CodingAgentEvent {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        let event = CodingAgentEvent {
            epoch: self.epoch.clone(),
            seq,
            occurred_at_ms,
            correlation_session_event_id,
            payload,
        };
        if self.events.len() >= MAX_SCOPE_BUFFER {
            self.events.pop_front();
            self.oldest_retained_seq = self.events.front().map_or(self.next_seq, |ev| ev.seq);
        } else if self.events.is_empty() {
            self.oldest_retained_seq = seq;
        }
        self.events.push_back(event.clone());
        event
    }

    fn collect_after(
        &self,
        after_epoch: &str,
        after_seq: u64,
        limit: usize,
    ) -> (Vec<CodingAgentEvent>, bool, Option<ResetReason>) {
        if after_epoch != self.epoch {
            return (Vec::new(), false, Some(ResetReason::EpochChanged));
        }
        if after_seq > self.watermark_seq() {
            return (Vec::new(), false, Some(ResetReason::CursorExpired));
        }
        // Only overflow if events have been evicted past after_seq + 1.
        if !self.events.is_empty()
            && self.oldest_retained_seq > 1
            && after_seq.saturating_add(1) < self.oldest_retained_seq
        {
            return (Vec::new(), false, Some(ResetReason::BufferOverflow));
        }
        let matching: Vec<CodingAgentEvent> = self
            .events
            .iter()
            .filter(|ev| ev.seq > after_seq)
            .take(limit.saturating_add(1))
            .cloned()
            .collect();
        let has_more = matching.len() > limit;
        let page = if has_more {
            matching.into_iter().take(limit).collect()
        } else {
            matching
        };
        (page, has_more, None)
    }
}

struct SubscriptionEntry {
    agent_id: String,
    scope_key: ScopeKey,
    max_buffer_events: u32,
    updated_at_ms: i64,
}

#[derive(Default)]
struct StreamState {
    epoch_counter: u64,
    sub_counter: u64,
    scopes: HashMap<ScopeKey, ScopeBuffer>,
    subscriptions: HashMap<String, SubscriptionEntry>,
}

impl StreamState {
    fn next_epoch(&mut self, now_ms: i64) -> String {
        self.epoch_counter = self.epoch_counter.saturating_add(1);
        format!("ep-{}-{now_ms}", self.epoch_counter)
    }

    fn scope_mut(&mut self, key: ScopeKey, now_ms: i64) -> &mut ScopeBuffer {
        if !self.scopes.contains_key(&key) {
            let epoch = self.next_epoch(now_ms);
            self.scopes
                .entry(key)
                .or_insert_with(|| ScopeBuffer::new(epoch))
        } else {
            self.scopes
                .entry(key)
                .or_insert_with(|| ScopeBuffer::new(format!("ep-fallback-{now_ms}")))
        }
    }
}

fn encode_cursor(epoch: &str, seq: u64) -> String {
    format!("{epoch}:{seq}")
}

fn decode_cursor(cursor: &str) -> Option<(&str, u64)> {
    let (epoch, seq_str) = cursor.rsplit_once(':')?;
    if epoch.is_empty() {
        return None;
    }
    let seq = seq_str.parse::<u64>().ok()?;
    Some((epoch, seq))
}

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

pub fn session_scope(
    agent_id: &str,
    session: &str,
    provider_id: Option<&str>,
) -> EventSubscriptionScope {
    EventSubscriptionScope::Session {
        session_ref: CodingAgentSessionRef {
            agent_id: agent_id.to_string(),
            session: session.to_string(),
            session_instance_id: None,
        },
        provider_id: provider_id.map(str::to_string),
    }
}

pub fn conversation_scope(conversation_ref: CodingAgentConversationRef) -> EventSubscriptionScope {
    EventSubscriptionScope::Conversation { conversation_ref }
}

/// Bounded in-memory monotonic event log and subscription registry owned by
/// [`crate::CodingAgentService`].
#[derive(Default)]
pub struct CodingAgentEventStream {
    state: Mutex<StreamState>,
}

impl CodingAgentEventStream {
    pub fn new() -> Self {
        Self::default()
    }

    /// Return current `(epoch, watermark_seq)` for `scope`, initializing an
    /// epoch on first observation.
    pub fn watermark(&self, scope: &EventSubscriptionScope) -> (String, u64) {
        let now = now_ms();
        let Ok(mut state) = self.state.lock() else {
            return ("ep-unavailable".to_string(), 0);
        };
        let buffer = state.scope_mut(ScopeKey::from_scope(scope), now);
        (buffer.epoch.clone(), buffer.watermark_seq())
    }

    /// Publish one sequenced event to `scope` and return `(epoch, seq)`.
    pub fn publish(
        &self,
        scope: &EventSubscriptionScope,
        correlation_session_event_id: Option<String>,
        payload: CodingAgentEventPayload,
    ) -> (String, u64) {
        let now = now_ms();
        let Ok(mut state) = self.state.lock() else {
            return ("ep-unavailable".to_string(), 0);
        };
        let buffer = state.scope_mut(ScopeKey::from_scope(scope), now);
        let ev = buffer.push(correlation_session_event_id, payload, now);
        (ev.epoch, ev.seq)
    }

    /// Reset a scope's epoch, clearing stale buffered events and emitting a
    /// [`CodingAgentEventPayload::StreamReset`] event under the new epoch.
    pub fn reset_scope(
        &self,
        scope: &EventSubscriptionScope,
        reason: ResetReason,
    ) -> (String, u64) {
        let now = now_ms();
        let Ok(mut state) = self.state.lock() else {
            return ("ep-unavailable".to_string(), 0);
        };
        let key = ScopeKey::from_scope(scope);
        let new_epoch = state.next_epoch(now);
        let mut buffer = ScopeBuffer::new(new_epoch.clone());
        let ev = buffer.push(
            None,
            CodingAgentEventPayload::StreamReset {
                new_epoch,
                new_watermark_seq: 1,
                reason,
                requires_fresh_snapshot: true,
            },
            now,
        );
        state.scopes.insert(key, buffer);
        (ev.epoch, ev.seq)
    }

    /// Synchronize a canonical conversation snapshot into the scope's event
    /// stream so subsequent `changes` v1 and `events.subscribe` v1 reads stay
    /// coherent with `messages` v3.
    ///
    /// Returns `(epoch, watermark_seq, optional_reset_reason)`.
    pub fn sync_conversation_snapshot(
        &self,
        conversation_ref: &CodingAgentConversationRef,
        source_generation: &str,
        records: &[MessageRecordV3],
        snapshot_reset_reason: Option<ResetReason>,
    ) -> (String, u64, Option<ResetReason>) {
        let now = now_ms();
        let Ok(mut state) = self.state.lock() else {
            return (
                "ep-unavailable".to_string(),
                0,
                Some(ResetReason::EpochChanged),
            );
        };
        let key = ScopeKey::from_scope(&conversation_scope(conversation_ref.clone()));
        if let Some(reason) = snapshot_reset_reason {
            let new_epoch = state.next_epoch(now);
            let mut buffer = ScopeBuffer::new(new_epoch.clone());
            buffer.last_source_generation = Some(source_generation.to_string());
            buffer.last_records = records
                .iter()
                .map(|r| (r.message_id.clone(), r.clone()))
                .collect();
            let ev = buffer.push(
                None,
                CodingAgentEventPayload::StreamReset {
                    new_epoch,
                    new_watermark_seq: 1,
                    reason,
                    requires_fresh_snapshot: true,
                },
                now,
            );
            state.scopes.insert(key, buffer);
            return (ev.epoch, ev.seq, Some(reason));
        }

        let buffer = state.scope_mut(key.clone(), now);
        let generation_changed = buffer
            .last_source_generation
            .as_deref()
            .is_some_and(|prev| prev != source_generation);
        let mut next_map: BTreeMap<String, MessageRecordV3> = BTreeMap::new();
        for rec in records {
            next_map.insert(rec.message_id.clone(), rec.clone());
        }

        let mut retracted_existing = false;
        if generation_changed {
            // Detect whether previously observed messages disappeared/rewrote
            // (compaction/replacement) vs pure append.
            for (prev_id, prev_rec) in &buffer.last_records {
                if !next_map.contains_key(prev_id) {
                    retracted_existing = true;
                    break;
                }
                if let Some(next_rec) = next_map.get(prev_id) {
                    if next_rec.source_order != prev_rec.source_order {
                        retracted_existing = true;
                        break;
                    }
                }
            }
        }

        if retracted_existing {
            let new_epoch = state.next_epoch(now);
            let mut reset_buf = ScopeBuffer::new(new_epoch.clone());
            reset_buf.last_source_generation = Some(source_generation.to_string());
            reset_buf.last_records = next_map;
            let ev = reset_buf.push(
                None,
                CodingAgentEventPayload::StreamReset {
                    new_epoch,
                    new_watermark_seq: 1,
                    reason: ResetReason::CompactedOrRewritten,
                    requires_fresh_snapshot: true,
                },
                now,
            );
            state.scopes.insert(key, reset_buf);
            return (ev.epoch, ev.seq, Some(ResetReason::CompactedOrRewritten));
        }

        if buffer.last_source_generation.is_some() {
            for rec in records {
                let changed = match buffer.last_records.get(&rec.message_id) {
                    None => true,
                    Some(prev) => prev != rec,
                };
                if changed {
                    buffer.push(
                        None,
                        CodingAgentEventPayload::RecordUpsert {
                            record: rec.clone(),
                        },
                        now,
                    );
                }
            }
        }
        buffer.last_source_generation = Some(source_generation.to_string());
        for (id, rec) in next_map {
            buffer.last_records.insert(id, rec);
        }
        (buffer.epoch.clone(), buffer.watermark_seq(), None)
    }

    /// Bounded readback (`agent.coding-agent.changes` v1).
    pub fn changes(
        &self,
        scope: &EventSubscriptionScope,
        after_epoch: &str,
        after_seq: u64,
        cursor: Option<&str>,
        limit: Option<u16>,
    ) -> Result<ChangesResponseV1, Refusal> {
        let clamped_limit = match limit {
            None => DEFAULT_CHANGES_LIMIT as usize,
            Some(0) => return Err(Refusal::InvalidArgument),
            Some(n) if n > MAX_CHANGES_LIMIT => MAX_CHANGES_LIMIT as usize,
            Some(n) => n as usize,
        };
        let now = now_ms();
        let mut state = self.state.lock().map_err(|_| Refusal::BackendError)?;
        let buffer = state.scope_mut(ScopeKey::from_scope(scope), now);

        let (eff_epoch, eff_seq) = match cursor {
            Some(raw) => match decode_cursor(raw) {
                Some((ep, seq)) => (ep, seq),
                None => {
                    return Ok(ChangesResponseV1 {
                        contract_version: 1,
                        epoch: buffer.epoch.clone(),
                        watermark_seq: buffer.watermark_seq(),
                        events: Vec::new(),
                        next_cursor: None,
                        has_more: false,
                        reset_reason: Some(ResetReason::CursorExpired),
                        requires_fresh_snapshot: true,
                    });
                }
            },
            None => (after_epoch, after_seq),
        };

        let (events, has_more, reset_reason) =
            buffer.collect_after(eff_epoch, eff_seq, clamped_limit);
        if let Some(reason) = reset_reason {
            return Ok(ChangesResponseV1 {
                contract_version: 1,
                epoch: buffer.epoch.clone(),
                watermark_seq: buffer.watermark_seq(),
                events: Vec::new(),
                next_cursor: None,
                has_more: false,
                reset_reason: Some(reason),
                requires_fresh_snapshot: true,
            });
        }
        let next_cursor = if has_more {
            events.last().map(|ev| encode_cursor(&ev.epoch, ev.seq))
        } else {
            None
        };
        Ok(ChangesResponseV1 {
            contract_version: 1,
            epoch: buffer.epoch.clone(),
            watermark_seq: buffer.watermark_seq(),
            events,
            next_cursor,
            has_more,
            reset_reason: None,
            requires_fresh_snapshot: false,
        })
    }

    /// Manage bounded event subscriptions (`agent.coding-agent.events.subscribe` v1).
    pub fn subscribe(
        &self,
        req: &EventsSubscribeRequestV1,
    ) -> Result<EventsSubscribeResponseV1, Refusal> {
        let now = now_ms();
        let requested_buf = req
            .max_buffer_events
            .unwrap_or(DEFAULT_SUBSCRIPTION_BUFFER)
            .clamp(1, MAX_BUFFERED_EVENTS);
        let scope_key = ScopeKey::from_scope(&req.scope);
        let mut state = self.state.lock().map_err(|_| Refusal::BackendError)?;

        match req.action {
            EventSubscriptionAction::Unsubscribe => {
                if let Some(ref sub_id) = req.subscription_id {
                    if let Some(existing) = state.subscriptions.get(sub_id) {
                        if existing.agent_id != req.agent_id || existing.scope_key != scope_key {
                            return Err(Refusal::Forbidden);
                        }
                    }
                    state.subscriptions.remove(sub_id);
                }
                let buffer = state.scope_mut(scope_key, now);
                Ok(EventsSubscribeResponseV1 {
                    contract_version: 1,
                    subscription_id: req.subscription_id.clone().unwrap_or_default(),
                    epoch: buffer.epoch.clone(),
                    watermark_seq: buffer.watermark_seq(),
                    replay_cursor: None,
                    reset_required: false,
                    reset_reason: None,
                    buffered_events: Vec::new(),
                    max_buffer_events: requested_buf,
                })
            }
            EventSubscriptionAction::Renew => {
                let sub_id = req
                    .subscription_id
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or(Refusal::InvalidArgument)?
                    .to_string();
                let entry = state
                    .subscriptions
                    .get_mut(&sub_id)
                    .ok_or(Refusal::NotFound)?;
                if entry.agent_id != req.agent_id || entry.scope_key != scope_key {
                    return Err(Refusal::Forbidden);
                }
                entry.max_buffer_events = requested_buf;
                entry.updated_at_ms = now;
                let buffer = state.scope_mut(scope_key, now);
                let (buffered_events, reset_reason) = match (&req.after_epoch, req.after_seq) {
                    (Some(ep), Some(seq)) => {
                        let (evs, _more, reset) =
                            buffer.collect_after(ep, seq, requested_buf as usize);
                        (evs, reset)
                    }
                    _ => (Vec::new(), None),
                };
                let replay_cursor = buffered_events
                    .last()
                    .map(|ev| encode_cursor(&ev.epoch, ev.seq))
                    .or_else(|| Some(encode_cursor(&buffer.epoch, buffer.watermark_seq())));
                Ok(EventsSubscribeResponseV1 {
                    contract_version: 1,
                    subscription_id: sub_id,
                    epoch: buffer.epoch.clone(),
                    watermark_seq: buffer.watermark_seq(),
                    replay_cursor,
                    reset_required: reset_reason.is_some(),
                    reset_reason,
                    buffered_events,
                    max_buffer_events: requested_buf,
                })
            }
            EventSubscriptionAction::Subscribe => {
                if state.subscriptions.len() >= MAX_SUBSCRIPTIONS {
                    if let Some(oldest_id) = state
                        .subscriptions
                        .iter()
                        .min_by_key(|(_, entry)| entry.updated_at_ms)
                        .map(|(id, _)| id.clone())
                    {
                        state.subscriptions.remove(&oldest_id);
                    }
                }
                state.sub_counter = state.sub_counter.saturating_add(1);
                let sub_id = format!("sub-{}-{now}", state.sub_counter);
                state.subscriptions.insert(
                    sub_id.clone(),
                    SubscriptionEntry {
                        agent_id: req.agent_id.clone(),
                        scope_key: scope_key.clone(),
                        max_buffer_events: requested_buf,
                        updated_at_ms: now,
                    },
                );
                let buffer = state.scope_mut(scope_key, now);
                let (buffered_events, reset_reason) = match (&req.after_epoch, req.after_seq) {
                    (Some(ep), Some(seq)) => {
                        let (evs, _more, reset) =
                            buffer.collect_after(ep, seq, requested_buf as usize);
                        (evs, reset)
                    }
                    _ => (Vec::new(), None),
                };
                let replay_cursor = buffered_events
                    .last()
                    .map(|ev| encode_cursor(&ev.epoch, ev.seq))
                    .or_else(|| Some(encode_cursor(&buffer.epoch, buffer.watermark_seq())));
                Ok(EventsSubscribeResponseV1 {
                    contract_version: 1,
                    subscription_id: sub_id,
                    epoch: buffer.epoch.clone(),
                    watermark_seq: buffer.watermark_seq(),
                    replay_cursor,
                    reset_required: reset_reason.is_some(),
                    reset_reason,
                    buffered_events,
                    max_buffer_events: requested_buf,
                })
            }
        }
    }
}
