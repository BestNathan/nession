//! Telemetry self-diagnostics, bounded failure taxonomy, and redaction helpers.
//!
//! Diagnostics are updated via lock-free atomics and tiny non-blocking health
//! slots; they NEVER emit telemetry signals themselves (no self-observation
//! recursion) and NEVER retain credentials, URL query/userinfo, or raw payloads.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use url::Url;

use crate::config::DestinationId;
use crate::identity::{looks_like_secret, SignalSet};

/// Bounded failure classification for destination export attempts.
///
/// Never stores arbitrary error strings that could leak tokens, host credentials,
/// or response payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureClass {
    Timeout,
    ConnectionRefused,
    TlsError,
    HttpClientError,
    HttpServerError,
    RateLimited,
    QueueFull,
    PayloadTooLarge,
    DecodeError,
    ShutdownTimeout,
    Cancelled,
    SpoolExhausted,
    StorageError,
    PermanentInvalid,
    Unauthorized,
    Forbidden,
    LoopDetected,
}

/// Bounded shutdown outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShutdownDisposition {
    Completed,
    TimedOut,
    AlreadyShutdown,
    Disabled,
}

/// Data-quality state for local cumulative snapshots.
///
/// Explicitly distinguishes `NoData`, `Disabled`, `Stale`, and `Unsupported`
/// from a real measured zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotQuality {
    Available,
    NoData,
    Stale,
    Disabled,
    Unsupported,
}

/// Sanitized local snapshot diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalSnapshotStatus {
    pub enabled: bool,
    pub quality: SnapshotQuality,
    pub age: Option<Duration>,
    pub last_collected_at: Option<SystemTime>,
    pub stream_count: usize,
}

/// Sanitized per-destination health and delivery counters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DestinationStatus {
    pub id: DestinationId,
    pub kind: String,
    pub sanitized_endpoint: Option<String>,
    pub signals: SignalSet,
    pub interval: Duration,
    pub queue_depth: usize,
    pub queue_bytes: usize,
    pub queue_high_water: usize,
    #[serde(default)]
    pub queue_bytes_high_water: usize,
    pub exported_batches: u64,
    pub exported_items: u64,
    pub dropped_items: u64,
    pub retry_count: u64,
    pub timeout_count: u64,
    #[serde(default)]
    pub connection_failure_count: u64,
    pub partial_success_count: u64,
    pub partial_rejected_items: u64,
    pub last_success_at: Option<SystemTime>,
    pub last_failure_class: Option<FailureClass>,
}

/// Process-level telemetry diagnostics snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryStatus {
    pub enabled: bool,
    pub plan_generation: u64,
    pub local_snapshot: LocalSnapshotStatus,
    pub destinations: Vec<DestinationStatus>,
    pub shutdown_disposition: Option<ShutdownDisposition>,
}

/// Sanitize a URL for diagnostics/route previews: keep ONLY `scheme://host[:port][path]`.
/// Strips any userinfo, query parameters, and fragments.
pub fn sanitize_endpoint(raw: &str) -> String {
    let Ok(parsed) = Url::parse(raw) else {
        return "[INVALID_ENDPOINT]".to_owned();
    };
    let scheme = parsed.scheme();
    let Some(host) = parsed.host_str() else {
        return "[INVALID_ENDPOINT]".to_owned();
    };
    let port_suffix = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
    let path = parsed.path().trim_end_matches('/');
    if path.is_empty() || path == "/" {
        format!("{scheme}://{host}{port_suffix}")
    } else {
        format!("{scheme}://{host}{port_suffix}{path}")
    }
}

/// Returns `true` if a serialized diagnostic string accidentally contains
/// secret-like material (used in security/redaction regression tests).
pub fn contains_secret_like_material(text: &str) -> bool {
    looks_like_secret(text)
}

#[derive(Debug, Default)]
struct DestinationHealth {
    last_success_at: Option<SystemTime>,
    last_failure_class: Option<FailureClass>,
}

/// Internal lock-free counters for one destination.
#[derive(Debug)]
pub(crate) struct DestinationDiagnostics {
    id: DestinationId,
    kind: &'static str,
    sanitized_endpoint: Option<String>,
    signals: SignalSet,
    interval: Duration,
    queue_depth: AtomicUsize,
    queue_bytes: AtomicUsize,
    queue_high_water: AtomicUsize,
    queue_bytes_high_water: AtomicUsize,
    exported_batches: AtomicU64,
    exported_items: AtomicU64,
    dropped_items: AtomicU64,
    retry_count: AtomicU64,
    timeout_count: AtomicU64,
    connection_failure_count: AtomicU64,
    partial_success_count: AtomicU64,
    partial_rejected_items: AtomicU64,
    health: Mutex<DestinationHealth>,
}

impl DestinationDiagnostics {
    pub(crate) fn new(
        id: DestinationId,
        kind: &'static str,
        sanitized_endpoint: Option<String>,
        signals: SignalSet,
        interval: Duration,
    ) -> Self {
        Self {
            id,
            kind,
            sanitized_endpoint,
            signals,
            interval,
            queue_depth: AtomicUsize::new(0),
            queue_bytes: AtomicUsize::new(0),
            queue_high_water: AtomicUsize::new(0),
            queue_bytes_high_water: AtomicUsize::new(0),
            exported_batches: AtomicU64::new(0),
            exported_items: AtomicU64::new(0),
            dropped_items: AtomicU64::new(0),
            retry_count: AtomicU64::new(0),
            timeout_count: AtomicU64::new(0),
            connection_failure_count: AtomicU64::new(0),
            partial_success_count: AtomicU64::new(0),
            partial_rejected_items: AtomicU64::new(0),
            health: Mutex::new(DestinationHealth::default()),
        }
    }

    pub(crate) fn record_enqueue(&self, bytes: usize) {
        let depth = self.queue_depth.fetch_add(1, Ordering::Relaxed) + 1;
        let queued_bytes = self.queue_bytes.fetch_add(bytes, Ordering::Relaxed) + bytes;
        self.queue_high_water.fetch_max(depth, Ordering::Relaxed);
        self.queue_bytes_high_water
            .fetch_max(queued_bytes, Ordering::Relaxed);
    }

    pub(crate) fn record_dequeue(&self, bytes: usize) {
        let _ = self
            .queue_depth
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                Some(v.saturating_sub(1))
            });
        let _ = self
            .queue_bytes
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                Some(v.saturating_sub(bytes))
            });
    }

    pub(crate) fn record_drop(&self, count: u64, class: FailureClass) {
        self.dropped_items.fetch_add(count, Ordering::Relaxed);
        self.record_failure_class(class);
    }

    pub(crate) fn record_export_success(&self, items: u64) {
        self.exported_batches.fetch_add(1, Ordering::Relaxed);
        self.exported_items.fetch_add(items, Ordering::Relaxed);
        if let Ok(mut health) = self.health.lock() {
            health.last_success_at = Some(SystemTime::now());
        }
    }

    pub(crate) fn record_partial_success(&self, rejected: u64) {
        self.partial_success_count.fetch_add(1, Ordering::Relaxed);
        self.partial_rejected_items
            .fetch_add(rejected, Ordering::Relaxed);
    }

    pub(crate) fn record_retry(&self) {
        self.retry_count.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_timeout(&self) {
        self.timeout_count.fetch_add(1, Ordering::Relaxed);
        self.record_failure_class(FailureClass::Timeout);
    }

    pub(crate) fn record_connection_failure(&self) {
        self.connection_failure_count
            .fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_failure_class(&self, class: FailureClass) {
        if let Ok(mut health) = self.health.lock() {
            health.last_failure_class = Some(class);
        }
    }

    pub(crate) fn snapshot(&self) -> DestinationStatus {
        let (last_success_at, last_failure_class) = self
            .health
            .lock()
            .map(|h| (h.last_success_at, h.last_failure_class))
            .unwrap_or((None, None));
        DestinationStatus {
            id: self.id.clone(),
            kind: self.kind.to_owned(),
            sanitized_endpoint: self.sanitized_endpoint.clone(),
            signals: self.signals,
            interval: self.interval,
            queue_depth: self.queue_depth.load(Ordering::Relaxed),
            queue_bytes: self.queue_bytes.load(Ordering::Relaxed),
            queue_high_water: self.queue_high_water.load(Ordering::Relaxed),
            queue_bytes_high_water: self.queue_bytes_high_water.load(Ordering::Relaxed),
            exported_batches: self.exported_batches.load(Ordering::Relaxed),
            exported_items: self.exported_items.load(Ordering::Relaxed),
            dropped_items: self.dropped_items.load(Ordering::Relaxed),
            retry_count: self.retry_count.load(Ordering::Relaxed),
            timeout_count: self.timeout_count.load(Ordering::Relaxed),
            connection_failure_count: self.connection_failure_count.load(Ordering::Relaxed),
            partial_success_count: self.partial_success_count.load(Ordering::Relaxed),
            partial_rejected_items: self.partial_rejected_items.load(Ordering::Relaxed),
            last_success_at,
            last_failure_class,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivery_peaks_and_failures_remain_observable_after_drain(
    ) -> Result<(), crate::TelemetryError> {
        let diag = DestinationDiagnostics::new(
            DestinationId::parse("fixture")?,
            "otlp",
            None,
            SignalSet::ALL,
            Duration::from_secs(1),
        );
        diag.record_enqueue(24);
        diag.record_enqueue(40);
        diag.record_timeout();
        diag.record_connection_failure();
        diag.record_dequeue(24);
        diag.record_dequeue(40);
        diag.record_export_success(1);

        let drained = diag.snapshot();
        assert_eq!((drained.queue_depth, drained.queue_bytes), (0, 0));
        assert_eq!(
            (drained.queue_high_water, drained.queue_bytes_high_water),
            (2, 64)
        );
        assert_eq!(
            (drained.timeout_count, drained.connection_failure_count),
            (1, 1)
        );
        assert_eq!(drained.exported_batches, 1);
        Ok(())
    }
}
