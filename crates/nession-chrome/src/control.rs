//! Owned Chrome tab control plane: exclusive lease, serialized per-tab queue,
//! request deduplication, document epoch & snapshot ref cache, shared bounded
//! view streams, and sequenced read-only events (#5309).

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use chrono::Utc;
use tokio::sync::{Mutex, Notify};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::adapter::ResolvedElementRef;
use crate::manager::Fault;
use crate::model::{
    ChromeActionReceipt, ChromeActionTarget, ChromeCoordinateTarget, ChromeEvent, ChromeEventKind,
    ChromeLeaseHolderKind, ChromeLeaseView, ChromeOutcomeCode as Code, ChromeSelectedOption,
    ChromeViewFrame, ChromeViewStreamMode, ChromeViewportMetrics,
};

const DEFAULT_LEASE_TTL_MS: u64 = 60_000;
const MIN_LEASE_TTL_MS: u64 = 1_000;
const MAX_LEASE_TTL_MS: u64 = 300_000;
const MAX_SNAPSHOTS_PER_TAB: usize = 4;
const MAX_DEDUPE_ENTRIES_PER_TAB: usize = 64;
const MAX_EVENTS_PER_INSTANCE: usize = 256;
const MAX_SUBSCRIBERS_PER_TAB: usize = 16;

#[derive(Debug, Clone)]
enum RequestRecord {
    InFlight,
    Completed(ChromeActionReceipt, Option<ChromeSelectedOption>),
    Failed,
    Indeterminate,
}

#[derive(Debug, Clone)]
struct SnapshotCacheEntry {
    snapshot_id: String,
    document_epoch: u64,
    refs: HashMap<String, ResolvedElementRef>,
}

/// Bounded depth-1 latest-frame slot for one view subscriber.
///
/// Slow consumers never block the producer or control commands: newer frames
/// overwrite an unread slot and increment `dropped_frames`.
#[derive(Debug)]
struct SubscriberSlot {
    latest: Option<ChromeViewFrame>,
    last_delivered_seq: u64,
    last_acked_seq: u64,
    dropped_frames: u64,
    active: bool,
    ended_reason: Option<String>,
}

/// Shared view producer state for one active tab.
pub(crate) struct TabViewStream {
    pub latest_seq: u64,
    pub latest_frame: Option<ChromeViewFrame>,
    subscribers: HashMap<String, SubscriberSlot>,
    notify: Arc<Notify>,
    producer_task: Option<JoinHandle<()>>,
}

impl TabViewStream {
    fn new(_mode: ChromeViewStreamMode) -> Self {
        Self {
            latest_seq: 0,
            latest_frame: None,
            subscribers: HashMap::new(),
            notify: Arc::new(Notify::new()),
            producer_task: None,
        }
    }

    pub(crate) fn set_producer(&mut self, task: JoinHandle<()>) {
        if let Some(old) = self.producer_task.replace(task) {
            old.abort();
        }
    }

    pub(crate) fn publish_frame(&mut self, mut frame: ChromeViewFrame) -> u64 {
        self.latest_seq += 1;
        frame.frame_seq = self.latest_seq;
        self.latest_frame = Some(frame.clone());
        for (sub_id, slot) in &mut self.subscribers {
            if !slot.active {
                continue;
            }
            if slot.latest.is_some() {
                slot.dropped_frames += 1;
            }
            let mut per_sub = frame.clone();
            per_sub.subscription_id = sub_id.clone();
            slot.latest = Some(per_sub);
        }
        self.notify.notify_waiters();
        self.latest_seq
    }

    pub(crate) fn stop(&mut self, reason: &str) {
        if let Some(task) = self.producer_task.take() {
            task.abort();
        }
        for slot in self.subscribers.values_mut() {
            slot.active = false;
            slot.ended_reason = Some(reason.to_owned());
        }
        self.notify.notify_waiters();
    }
}

impl Drop for TabViewStream {
    fn drop(&mut self) {
        if let Some(task) = self.producer_task.take() {
            task.abort();
        }
    }
}

/// Per-tab control state inside one Chrome instance generation.
pub(crate) struct TabState {
    pub native_id: String,
    pub url: String,
    pub origin: String,
    pub title: String,
    pub document_epoch: u64,
    pub lease_generation: u64,
    pub lease: Option<ChromeLeaseView>,
    pub viewport: Option<ChromeViewportMetrics>,
    pub last_screenshot: Option<std::time::Instant>,
    pub mutation_lock: Arc<Mutex<()>>,
    snapshots: VecDeque<SnapshotCacheEntry>,
    dedupe: HashMap<String, RequestRecord>,
    dedupe_order: VecDeque<String>,
    pub stream: Option<TabViewStream>,
}

pub(crate) type ResolvedTarget = (Option<i64>, Option<(f64, f64)>);

pub(crate) type ViewFramePoll = (
    bool,
    u64,
    Option<ChromeViewFrame>,
    Option<String>,
    Arc<Notify>,
);

impl TabState {
    pub(crate) fn new(native_id: String, url: String, origin: String, title: String) -> Self {
        Self {
            native_id,
            url,
            origin,
            title,
            document_epoch: 1,
            lease_generation: 0,
            lease: None,
            viewport: None,
            last_screenshot: None,
            mutation_lock: Arc::new(Mutex::new(())),
            snapshots: VecDeque::new(),
            dedupe: HashMap::new(),
            dedupe_order: VecDeque::new(),
            stream: None,
        }
    }

    pub(crate) fn active_lease(&mut self) -> Option<ChromeLeaseView> {
        let now = Utc::now().timestamp_millis();
        if self
            .lease
            .as_ref()
            .is_some_and(|lease| lease.expires_at_ms <= now)
        {
            self.lease = None;
        }
        self.lease.clone()
    }

    pub(crate) fn acquire_lease(
        &mut self,
        holder_id: &str,
        holder_kind: ChromeLeaseHolderKind,
        ttl_ms: Option<u64>,
        takeover: bool,
    ) -> Result<ChromeLeaseView, (Fault, Option<ChromeLeaseView>)> {
        let trimmed = holder_id.trim();
        if trimmed.is_empty() || trimmed.len() > 128 || trimmed.chars().any(char::is_control) {
            return Err((
                Fault::new(Code::InvalidRequest, "chrome_invalid_holder_id"),
                None,
            ));
        }
        let ttl = ttl_ms
            .unwrap_or(DEFAULT_LEASE_TTL_MS)
            .clamp(MIN_LEASE_TTL_MS, MAX_LEASE_TTL_MS);
        let now = Utc::now().timestamp_millis();
        if let Some(current) = self.active_lease() {
            if current.holder_id != trimmed && !takeover {
                return Err((
                    Fault::new(Code::Conflict, "chrome_tab_lease_held_by_other"),
                    Some(current),
                ));
            }
            if current.holder_id == trimmed && !takeover {
                // Renew existing lease in place without bumping generation.
                let renewed = ChromeLeaseView {
                    expires_at_ms: now + ttl as i64,
                    ..current
                };
                self.lease = Some(renewed.clone());
                return Ok(renewed);
            }
        }
        self.lease_generation += 1;
        let lease = ChromeLeaseView {
            lease_id: Uuid::new_v4().to_string(),
            lease_generation: self.lease_generation,
            holder_id: trimmed.to_owned(),
            holder_kind,
            acquired_at_ms: now,
            expires_at_ms: now + ttl as i64,
        };
        self.lease = Some(lease.clone());
        Ok(lease)
    }

    pub(crate) fn release_lease(
        &mut self,
        lease_id: &str,
        lease_generation: u64,
    ) -> Result<(), Fault> {
        let Some(current) = self.active_lease() else {
            return Err(Fault::new(Code::Stale, "chrome_tab_lease_not_active"));
        };
        if current.lease_id != lease_id || current.lease_generation != lease_generation {
            return Err(Fault::new(Code::Stale, "chrome_tab_lease_mismatch"));
        }
        self.lease = None;
        self.lease_generation += 1;
        Ok(())
    }

    pub(crate) fn validate_lease(
        &mut self,
        lease_id: &str,
        lease_generation: u64,
    ) -> Result<(), Fault> {
        let Some(current) = self.active_lease() else {
            return Err(Fault::new(Code::Conflict, "chrome_tab_lease_required"));
        };
        if current.lease_id != lease_id || current.lease_generation != lease_generation {
            return Err(Fault::new(Code::Stale, "chrome_tab_lease_fenced"));
        }
        Ok(())
    }

    pub(crate) fn revoke_lease_and_stream(&mut self, reason: &str) {
        if self.lease.take().is_some() {
            self.lease_generation += 1;
        }
        if let Some(stream) = &mut self.stream {
            stream.stop(reason);
        }
        self.snapshots.clear();
    }

    pub(crate) fn bump_document_epoch(&mut self, url: String, origin: String) {
        self.document_epoch += 1;
        self.url = url;
        self.origin = origin;
        self.snapshots.clear();
    }

    pub(crate) fn store_snapshot(
        &mut self,
        snapshot_id: String,
        refs: HashMap<String, ResolvedElementRef>,
    ) {
        while self.snapshots.len() >= MAX_SNAPSHOTS_PER_TAB {
            self.snapshots.pop_front();
        }
        self.snapshots.push_back(SnapshotCacheEntry {
            snapshot_id,
            document_epoch: self.document_epoch,
            refs,
        });
    }

    pub(crate) fn resolve_target(
        &self,
        expected_document_epoch: u64,
        target: &ChromeActionTarget,
    ) -> Result<ResolvedTarget, Fault> {
        if expected_document_epoch != self.document_epoch {
            return Err(Fault::new(Code::Stale, "chrome_document_epoch_changed"));
        }
        if let (Some(snap_id), Some(el_ref)) = (&target.snapshot_id, &target.element_ref) {
            let entry = self
                .snapshots
                .iter()
                .find(|s| s.snapshot_id == *snap_id && s.document_epoch == self.document_epoch)
                .ok_or_else(|| Fault::new(Code::Stale, "chrome_snapshot_ref_stale"))?;
            let resolved = entry
                .refs
                .get(el_ref)
                .ok_or_else(|| Fault::new(Code::NotFound, "chrome_element_ref_not_found"))?;
            if let Some(expected_frame) = &target.frame_id {
                if resolved.frame_id.as_deref() != Some(expected_frame.as_str()) {
                    return Err(Fault::new(Code::Stale, "chrome_frame_ref_mismatch"));
                }
            }
            if resolved.disabled {
                return Err(Fault::new(Code::Conflict, "chrome_element_disabled"));
            }
            let fallback = resolved.bounds.and_then(|b| {
                if b.x.is_finite()
                    && b.y.is_finite()
                    && b.width.is_finite()
                    && b.height.is_finite()
                    && b.width > 0.0
                    && b.height > 0.0
                {
                    Some((b.x + b.width / 2.0, b.y + b.height / 2.0))
                } else {
                    None
                }
            });
            return Ok((resolved.backend_node_id, fallback));
        }
        if let Some(coord) = target.coordinate {
            return self.validate_coordinate(coord).map(|pt| (None, Some(pt)));
        }
        Err(Fault::new(
            Code::InvalidRequest,
            "chrome_missing_action_target",
        ))
    }

    fn validate_coordinate(&self, coord: ChromeCoordinateTarget) -> Result<(f64, f64), Fault> {
        if !coord.x.is_finite()
            || !coord.y.is_finite()
            || !coord.viewport_width.is_finite()
            || !coord.viewport_height.is_finite()
            || coord.viewport_width <= 0.0
            || coord.viewport_height <= 0.0
            || coord.x < 0.0
            || coord.y < 0.0
            || coord.x > coord.viewport_width
            || coord.y > coord.viewport_height
        {
            return Err(Fault::new(
                Code::InvalidRequest,
                "chrome_coordinate_out_of_bounds",
            ));
        }
        if let Some(stream) = &self.stream {
            if coord.frame_seq == 0 || coord.frame_seq > stream.latest_seq {
                return Err(Fault::new(Code::Stale, "chrome_coordinate_frame_stale"));
            }
            if let Some(latest) = &stream.latest_frame {
                if latest.document_epoch != self.document_epoch {
                    return Err(Fault::new(Code::Stale, "chrome_coordinate_document_stale"));
                }
            }
        }
        Ok((coord.x, coord.y))
    }

    pub(crate) fn begin_request(
        &mut self,
        request_id: Option<&str>,
    ) -> Result<Option<ChromeActionReceipt>, Fault> {
        self.begin_request_with_selection(request_id)
            .map(|opt| opt.map(|(receipt, _)| receipt))
    }

    pub(crate) fn begin_request_with_selection(
        &mut self,
        request_id: Option<&str>,
    ) -> Result<Option<(ChromeActionReceipt, Option<ChromeSelectedOption>)>, Fault> {
        let Some(id) = request_id else {
            return Ok(None);
        };
        let trimmed = id.trim();
        if trimmed.is_empty() || trimmed.len() > 128 || trimmed.chars().any(char::is_control) {
            return Err(Fault::new(
                Code::InvalidRequest,
                "chrome_invalid_request_id",
            ));
        }
        match self.dedupe.get(trimmed) {
            Some(RequestRecord::Completed(receipt, selected)) => {
                let mut dup = receipt.clone();
                dup.deduplicated = true;
                return Ok(Some((dup, selected.clone())));
            }
            Some(RequestRecord::InFlight) => {
                return Err(Fault::new(Code::Conflict, "chrome_request_in_flight"));
            }
            Some(RequestRecord::Failed) => {
                // Ambiguous or failed execution is never automatically replayed under the same request_id.
                return Err(Fault::new(
                    Code::Conflict,
                    "chrome_request_id_previously_failed_no_replay",
                ));
            }
            Some(RequestRecord::Indeterminate) => {
                return Err(Fault::new(
                    Code::Conflict,
                    "chrome_request_outcome_indeterminate_no_replay",
                ));
            }
            None => {}
        }
        while self.dedupe_order.len() >= MAX_DEDUPE_ENTRIES_PER_TAB {
            if let Some(oldest) = self.dedupe_order.pop_front() {
                self.dedupe.remove(&oldest);
            }
        }
        self.dedupe
            .insert(trimmed.to_owned(), RequestRecord::InFlight);
        self.dedupe_order.push_back(trimmed.to_owned());
        Ok(None)
    }

    pub(crate) fn finish_request_ok(
        &mut self,
        request_id: Option<&str>,
        receipt: &ChromeActionReceipt,
    ) {
        self.finish_request_ok_with_selection(request_id, receipt, None);
    }

    pub(crate) fn finish_request_ok_with_selection(
        &mut self,
        request_id: Option<&str>,
        receipt: &ChromeActionReceipt,
        selected: Option<ChromeSelectedOption>,
    ) {
        if let Some(id) = request_id.map(str::trim).filter(|s| !s.is_empty()) {
            self.dedupe.insert(
                id.to_owned(),
                RequestRecord::Completed(receipt.clone(), selected),
            );
        }
    }

    pub(crate) fn finish_request_failed(&mut self, request_id: Option<&str>) {
        if let Some(id) = request_id.map(str::trim).filter(|s| !s.is_empty()) {
            self.dedupe.insert(id.to_owned(), RequestRecord::Failed);
        }
    }

    pub(crate) fn finish_request_indeterminate(&mut self, request_id: Option<&str>) {
        if let Some(id) = request_id.map(str::trim).filter(|s| !s.is_empty()) {
            self.dedupe
                .insert(id.to_owned(), RequestRecord::Indeterminate);
        }
    }

    pub(crate) fn subscribe_view(
        &mut self,
        mode: ChromeViewStreamMode,
    ) -> Result<(String, bool, Arc<Notify>), Fault> {
        let mut started_producer = false;
        let stream = self.stream.get_or_insert_with(|| {
            started_producer = true;
            TabViewStream::new(mode)
        });
        if stream.subscribers.len() >= MAX_SUBSCRIBERS_PER_TAB {
            return Err(Fault::new(
                Code::QuotaExceeded,
                "chrome_view_subscriber_limit_reached",
            ));
        }
        let sub_id = Uuid::new_v4().to_string();
        let initial = stream.latest_frame.clone().map(|mut f| {
            f.subscription_id = sub_id.clone();
            f
        });
        stream.subscribers.insert(
            sub_id.clone(),
            SubscriberSlot {
                latest: initial,
                last_delivered_seq: 0,
                last_acked_seq: 0,
                dropped_frames: 0,
                active: true,
                ended_reason: None,
            },
        );
        Ok((sub_id, started_producer, Arc::clone(&stream.notify)))
    }

    pub(crate) fn unsubscribe_view(&mut self, subscription_id: &str) -> Result<bool, Fault> {
        let Some(stream) = &mut self.stream else {
            return Err(Fault::new(
                Code::NotFound,
                "chrome_view_subscription_not_found",
            ));
        };
        if stream.subscribers.remove(subscription_id).is_none() {
            return Err(Fault::new(
                Code::NotFound,
                "chrome_view_subscription_not_found",
            ));
        }
        let stopped_producer = stream.subscribers.is_empty();
        if stopped_producer {
            stream.stop("last_subscriber_left");
            self.stream = None;
        }
        Ok(stopped_producer)
    }

    pub(crate) fn read_view_frame(
        &mut self,
        subscription_id: &str,
        after_frame_seq: Option<u64>,
        ack_frame_seq: Option<u64>,
    ) -> Result<ViewFramePoll, Fault> {
        let Some(stream) = &mut self.stream else {
            return Err(Fault::new(
                Code::NotFound,
                "chrome_view_subscription_not_found",
            ));
        };
        let notify = Arc::clone(&stream.notify);
        let slot = stream
            .subscribers
            .get_mut(subscription_id)
            .ok_or_else(|| Fault::new(Code::NotFound, "chrome_view_subscription_not_found"))?;
        if let Some(ack) = ack_frame_seq {
            slot.last_acked_seq = slot.last_acked_seq.max(ack);
        }
        let min_seq = after_frame_seq.unwrap_or(0);
        let frame = match slot.latest.as_ref() {
            Some(f) if f.frame_seq > min_seq => {
                let taken = slot.latest.take();
                if let Some(ref delivered) = taken {
                    slot.last_delivered_seq = delivered.frame_seq;
                }
                taken
            }
            _ => None,
        };
        Ok((
            slot.active,
            slot.dropped_frames,
            frame,
            slot.ended_reason.clone(),
            notify,
        ))
    }
}

/// Per-instance control hub holding tab states and sequenced read-only events.
#[derive(Default)]
pub(crate) struct InstanceControlHub {
    pub tabs: HashMap<String, TabState>,
    pub native_to_opaque: HashMap<String, String>,
    pub active_tab_id: Option<String>,
    event_seq: u64,
    events: VecDeque<ChromeEvent>,
}

impl InstanceControlHub {
    pub(crate) fn clear(&mut self, reason: &str, chrome_id: &str, instance_id: &str) {
        for tab in self.tabs.values_mut() {
            tab.revoke_lease_and_stream(reason);
        }
        self.tabs.clear();
        self.native_to_opaque.clear();
        self.active_tab_id = None;
        self.push_event(
            chrome_id,
            instance_id,
            None,
            ChromeEventKind::InstanceDisconnected,
            None,
            Some(reason.to_owned()),
        );
    }

    pub(crate) fn ensure_managed_tab(
        &mut self,
        native_id: &str,
        url: String,
        origin: String,
        title: String,
    ) -> String {
        if let Some(existing_id) = self.native_to_opaque.get(native_id).cloned() {
            if let Some(state) = self.tabs.get_mut(&existing_id) {
                if state.url != url || state.origin != origin {
                    state.bump_document_epoch(url, origin);
                }
                state.title = title;
            }
            return existing_id;
        }
        let opaque_id = Uuid::new_v4().to_string();
        self.native_to_opaque
            .insert(native_id.to_owned(), opaque_id.clone());
        self.tabs.insert(
            opaque_id.clone(),
            TabState::new(native_id.to_owned(), url, origin, title),
        );
        opaque_id
    }

    pub(crate) fn stop_other_tab_streams(
        &mut self,
        keep_tab_id: &str,
        chrome_id: &str,
        instance_id: &str,
    ) {
        let mut stopped = Vec::new();
        for (id, tab) in &mut self.tabs {
            if id != keep_tab_id && tab.stream.is_some() {
                if let Some(stream) = &mut tab.stream {
                    stream.stop("active_tab_switched");
                }
                tab.stream = None;
                stopped.push(id.clone());
            }
        }
        for id in stopped {
            self.push_event(
                chrome_id,
                instance_id,
                Some(id),
                ChromeEventKind::StreamStopped,
                None,
                Some("active_tab_switched".into()),
            );
        }
    }

    pub(crate) fn push_event(
        &mut self,
        chrome_id: &str,
        instance_id: &str,
        tab_id: Option<String>,
        kind: ChromeEventKind,
        document_epoch: Option<u64>,
        detail: Option<String>,
    ) -> u64 {
        self.event_seq += 1;
        while self.events.len() >= MAX_EVENTS_PER_INSTANCE {
            self.events.pop_front();
        }
        self.events.push_back(ChromeEvent {
            seq: self.event_seq,
            timestamp_ms: Utc::now().timestamp_millis(),
            chrome_id: chrome_id.to_owned(),
            instance_id: instance_id.to_owned(),
            tab_id,
            kind,
            document_epoch,
            detail,
        });
        self.event_seq
    }

    pub(crate) fn read_events(&self, after_seq: u64, limit: usize) -> (u64, Vec<ChromeEvent>) {
        let cap = limit.clamp(1, MAX_EVENTS_PER_INSTANCE);
        let items = self
            .events
            .iter()
            .filter(|e| e.seq > after_seq)
            .take(cap)
            .cloned()
            .collect();
        (self.event_seq, items)
    }
}
