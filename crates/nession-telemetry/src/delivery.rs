//! Bounded, non-blocking per-destination OTLP HTTP/protobuf delivery workers,
//! scoped log/span processors, retry/backoff, partial-success decoding, and
//! secret scrubbing.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use opentelemetry::InstrumentationScope;
use opentelemetry_proto::tonic::collector::logs::v1::{
    ExportLogsServiceRequest, ExportLogsServiceResponse,
};
use opentelemetry_proto::tonic::collector::metrics::v1::{
    ExportMetricsServiceRequest, ExportMetricsServiceResponse,
};
use opentelemetry_proto::tonic::collector::trace::v1::{
    ExportTraceServiceRequest, ExportTraceServiceResponse,
};
use opentelemetry_proto::tonic::common::v1::any_value::Value as ProtoAnyValue;
use opentelemetry_proto::tonic::common::v1::KeyValue as ProtoKeyValue;
use opentelemetry_proto::transform::common::tonic::ResourceAttributesWithSchema;
use opentelemetry_proto::transform::logs::tonic::group_logs_by_resource_and_scope;
use opentelemetry_proto::transform::trace::tonic::group_spans_by_resource_and_scope;
use opentelemetry_sdk::error::OTelSdkResult;
use opentelemetry_sdk::logs::{LogBatch, LogProcessor, SdkLogRecord};
use opentelemetry_sdk::trace::{Span as SdkSpan, SpanData, SpanProcessor};
use opentelemetry_sdk::Resource;
use prost::Message as _;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::config::{AuthMaterial, CanonicalEndpoint, DestinationLimits, OtlpHttpConfig};
use crate::diagnostics::{DestinationDiagnostics, FailureClass};
use crate::error::TelemetryError;
use crate::identity::{is_sensitive_key, looks_like_secret, Signal, SignalSet};
use crate::readers::SharedManualReader;

const CONTENT_TYPE_PROTOBUF: &str = "application/x-protobuf";
const REDACTED_MARKER: &str = "[REDACTED]";
const MAX_RESPONSE_BODY_BYTES: usize = 64 * 1024;

#[derive(Debug)]
struct QueuedLog {
    record: SdkLogRecord,
    scope: InstrumentationScope,
    approx_bytes: usize,
}

#[derive(Debug)]
struct QueuedSpan {
    span: SpanData,
    approx_bytes: usize,
}

enum WorkerCommand {
    Flush(oneshot::Sender<()>),
    Shutdown(oneshot::Sender<()>),
}

/// Non-blocking, scope-filtered [`LogProcessor`] feeding one destination's
/// bounded queue.
#[derive(Debug)]
pub(crate) struct ScopedLogProcessor {
    allowed_scopes: Arc<BTreeSet<String>>,
    tx: mpsc::Sender<QueuedLog>,
    diag: Arc<DestinationDiagnostics>,
    max_item_bytes: usize,
}

impl LogProcessor for ScopedLogProcessor {
    fn emit(&self, data: &mut SdkLogRecord, instrumentation: &InstrumentationScope) {
        if !self.allowed_scopes.contains(instrumentation.name()) {
            return;
        }
        let approx_bytes = estimate_log_bytes(data, instrumentation);
        if approx_bytes > self.max_item_bytes {
            self.diag.record_drop(1, FailureClass::PayloadTooLarge);
            return;
        }
        match self.tx.try_reserve() {
            Ok(permit) => {
                // Account for the item before the worker can receive it.
                self.diag.record_enqueue(approx_bytes);
                permit.send(QueuedLog {
                    record: data.clone(),
                    scope: instrumentation.clone(),
                    approx_bytes,
                });
            }
            Err(_) => self.diag.record_drop(1, FailureClass::QueueFull),
        }
    }

    fn force_flush(&self) -> OTelSdkResult {
        Ok(())
    }

    fn shutdown_with_timeout(&self, _timeout: Duration) -> OTelSdkResult {
        Ok(())
    }
}

/// Non-blocking, scope-filtered [`SpanProcessor`] feeding one destination's
/// bounded queue.
#[derive(Debug)]
pub(crate) struct ScopedSpanProcessor {
    allowed_scopes: Arc<BTreeSet<String>>,
    tx: mpsc::Sender<QueuedSpan>,
    diag: Arc<DestinationDiagnostics>,
    max_item_bytes: usize,
}

impl SpanProcessor for ScopedSpanProcessor {
    fn on_start(&self, _span: &mut SdkSpan, _cx: &opentelemetry::Context) {}

    fn on_end(&self, span: SpanData) {
        if !self
            .allowed_scopes
            .contains(span.instrumentation_scope.name())
        {
            return;
        }
        let approx_bytes = estimate_span_bytes(&span);
        if approx_bytes > self.max_item_bytes {
            self.diag.record_drop(1, FailureClass::PayloadTooLarge);
            return;
        }
        let item = QueuedSpan { span, approx_bytes };
        match self.tx.try_reserve() {
            Ok(permit) => {
                self.diag.record_enqueue(approx_bytes);
                permit.send(item);
            }
            Err(_) => self.diag.record_drop(1, FailureClass::QueueFull),
        }
    }

    fn force_flush(&self) -> OTelSdkResult {
        Ok(())
    }

    fn shutdown_with_timeout(&self, _timeout: Duration) -> OTelSdkResult {
        Ok(())
    }
}

/// Handle to one independent OTLP HTTP destination worker task.
#[derive(Debug)]
pub(crate) struct DestinationWorkerHandle {
    pub(crate) diag: Arc<DestinationDiagnostics>,
    cmd_tx: mpsc::Sender<WorkerCommand>,
    cancel_tx: watch::Sender<bool>,
    join_handle: Mutex<Option<JoinHandle<()>>>,
}

impl DestinationWorkerHandle {
    /// Flush pending items and perform one metric collection cycle within `deadline`.
    pub(crate) async fn flush(&self, deadline: Duration) -> bool {
        let (tx, rx) = oneshot::channel();
        if self.cmd_tx.try_send(WorkerCommand::Flush(tx)).is_err() {
            return false;
        }
        tokio::time::timeout(deadline, rx)
            .await
            .is_ok_and(|res| res.is_ok())
    }

    /// Gracefully flush and stop the worker within `deadline`, aborting if the
    /// deadline expires.
    pub(crate) async fn shutdown(&self, deadline: Duration) -> bool {
        let (tx, rx) = oneshot::channel();
        let sent = self.cmd_tx.try_send(WorkerCommand::Shutdown(tx)).is_ok();
        let completed = if sent {
            tokio::time::timeout(deadline, rx)
                .await
                .is_ok_and(|res| res.is_ok())
        } else {
            false
        };
        let _ = self.cancel_tx.send(true);
        let handle = self.join_handle.lock().ok().and_then(|mut g| g.take());
        if let Some(handle) = handle {
            if !completed {
                self.diag
                    .record_failure_class(FailureClass::ShutdownTimeout);
                handle.abort();
            } else {
                let _ = tokio::time::timeout(Duration::from_millis(50), handle).await;
            }
        }
        completed
    }

    /// Non-blocking signal invoked from `Drop`. Never blocks an async worker.
    pub(crate) fn cancel_nonblocking(&self) {
        let _ = self.cancel_tx.send(true);
        if let Ok(mut guard) = self.join_handle.lock() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }
    }
}

/// Dynamic swappable fan-out log processor allowing zero-restart policy updates.
#[derive(Debug, Clone)]
pub(crate) struct DynamicLogRouter {
    processors: Arc<std::sync::RwLock<Vec<Arc<ScopedLogProcessor>>>>,
}

impl DynamicLogRouter {
    pub(crate) fn new() -> Self {
        Self {
            processors: Arc::new(std::sync::RwLock::new(Vec::new())),
        }
    }

    pub(crate) fn replace(&self, next: Vec<Arc<ScopedLogProcessor>>) {
        if let Ok(mut guard) = self.processors.write() {
            *guard = next;
        }
    }
}

impl LogProcessor for DynamicLogRouter {
    fn emit(&self, data: &mut SdkLogRecord, instrumentation: &InstrumentationScope) {
        if let Ok(guard) = self.processors.read() {
            for proc in guard.iter() {
                proc.emit(data, instrumentation);
            }
        }
    }

    fn force_flush(&self) -> OTelSdkResult {
        Ok(())
    }

    fn shutdown_with_timeout(&self, _timeout: Duration) -> OTelSdkResult {
        Ok(())
    }
}

/// Dynamic swappable fan-out span processor allowing zero-restart policy updates.
#[derive(Debug, Clone)]
pub(crate) struct DynamicSpanRouter {
    processors: Arc<std::sync::RwLock<Vec<Arc<ScopedSpanProcessor>>>>,
}

impl DynamicSpanRouter {
    pub(crate) fn new() -> Self {
        Self {
            processors: Arc::new(std::sync::RwLock::new(Vec::new())),
        }
    }

    pub(crate) fn replace(&self, next: Vec<Arc<ScopedSpanProcessor>>) {
        if let Ok(mut guard) = self.processors.write() {
            *guard = next;
        }
    }
}

impl SpanProcessor for DynamicSpanRouter {
    fn on_start(&self, _span: &mut SdkSpan, _cx: &opentelemetry::Context) {}

    fn on_end(&self, span: SpanData) {
        if let Ok(guard) = self.processors.read() {
            if let Some((last, rest)) = guard.split_last() {
                for proc in rest {
                    proc.on_end(span.clone());
                }
                last.on_end(span);
            }
        }
    }

    fn force_flush(&self) -> OTelSdkResult {
        Ok(())
    }

    fn shutdown_with_timeout(&self, _timeout: Duration) -> OTelSdkResult {
        Ok(())
    }
}

pub(crate) struct OtlpWorkerParts {
    pub(crate) handle: DestinationWorkerHandle,
    #[allow(dead_code)]
    pub(crate) metric_reader: Option<SharedManualReader>,
    pub(crate) log_processor: Option<ScopedLogProcessor>,
    pub(crate) span_processor: Option<ScopedSpanProcessor>,
}

/// Construct and spawn one independent OTLP HTTP/protobuf destination worker
/// optionally sharing an existing cumulative `ManualReader` for zero-restart
/// dynamic plan swaps.
#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_otlp_worker_with_reader(
    diag: Arc<DestinationDiagnostics>,
    otlp: &OtlpHttpConfig,
    endpoint: CanonicalEndpoint,
    interval: Duration,
    signals: SignalSet,
    allowed_scopes: BTreeSet<String>,
    resource: Resource,
    shared_metric_reader: Option<SharedManualReader>,
) -> Result<OtlpWorkerParts, TelemetryError> {
    let runtime_handle = tokio::runtime::Handle::try_current().map_err(|_| {
        TelemetryError::TransportBuild(
            "active Tokio runtime is required to spawn OTLP HTTP export workers".to_owned(),
        )
    })?;

    // Hardened HTTP client: rustls TLS verification always enabled, redirects
    // disabled (never forward credentials across redirects), ambient proxy off.
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .map_err(|err| {
            TelemetryError::TransportBuild(format!("reqwest client init failed: {err}"))
        })?;

    let allowed_scopes = Arc::new(allowed_scopes);
    let limits = otlp.limits.clone();

    let metric_reader = if signals.metrics {
        Some(shared_metric_reader.unwrap_or_else(SharedManualReader::cumulative))
    } else {
        None
    };

    let (log_processor, log_rx) = if signals.logs {
        let (tx, rx) = mpsc::channel::<QueuedLog>(limits.queue_capacity);
        (
            Some(ScopedLogProcessor {
                allowed_scopes: Arc::clone(&allowed_scopes),
                tx,
                diag: Arc::clone(&diag),
                max_item_bytes: limits.max_batch_bytes,
            }),
            Some(rx),
        )
    } else {
        (None, None)
    };

    let (span_processor, span_rx) = if signals.traces {
        let (tx, rx) = mpsc::channel::<QueuedSpan>(limits.queue_capacity);
        (
            Some(ScopedSpanProcessor {
                allowed_scopes: Arc::clone(&allowed_scopes),
                tx,
                diag: Arc::clone(&diag),
                max_item_bytes: limits.max_batch_bytes,
            }),
            Some(rx),
        )
    } else {
        (None, None)
    };

    let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCommand>(16);
    let (cancel_tx, cancel_rx) = watch::channel(false);

    let worker = OtlpWorker {
        client,
        endpoint,
        auth: otlp.auth.clone(),
        limits,
        interval,
        allowed_scopes,
        resource,
        diag: Arc::clone(&diag),
        metric_reader: metric_reader.clone(),
        log_rx,
        span_rx,
        cmd_rx,
        cancel_rx,
    };

    let join_handle = runtime_handle.spawn(worker.run());

    Ok(OtlpWorkerParts {
        handle: DestinationWorkerHandle {
            diag,
            cmd_tx,
            cancel_tx,
            join_handle: Mutex::new(Some(join_handle)),
        },
        metric_reader,
        log_processor,
        span_processor,
    })
}

/// Construct and spawn one independent OTLP HTTP/protobuf destination worker.
#[allow(dead_code)]
pub(crate) fn spawn_otlp_worker(
    diag: Arc<DestinationDiagnostics>,
    otlp: &OtlpHttpConfig,
    endpoint: CanonicalEndpoint,
    interval: Duration,
    signals: SignalSet,
    allowed_scopes: BTreeSet<String>,
    resource: Resource,
) -> Result<OtlpWorkerParts, TelemetryError> {
    spawn_otlp_worker_with_reader(
        diag,
        otlp,
        endpoint,
        interval,
        signals,
        allowed_scopes,
        resource,
        None,
    )
}

struct OtlpWorker {
    client: reqwest::Client,
    endpoint: CanonicalEndpoint,
    auth: Option<AuthMaterial>,
    limits: DestinationLimits,
    interval: Duration,
    allowed_scopes: Arc<BTreeSet<String>>,
    resource: Resource,
    diag: Arc<DestinationDiagnostics>,
    metric_reader: Option<SharedManualReader>,
    log_rx: Option<mpsc::Receiver<QueuedLog>>,
    span_rx: Option<mpsc::Receiver<QueuedSpan>>,
    cmd_rx: mpsc::Receiver<WorkerCommand>,
    cancel_rx: watch::Receiver<bool>,
}

impl OtlpWorker {
    async fn run(mut self) {
        let mut ticker = tokio::time::interval(self.interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Consume the immediate first tick so periodic export fires after `interval`.
        ticker.tick().await;

        let mut log_buf: Vec<QueuedLog> = Vec::new();
        let mut log_buf_bytes: usize = 0;
        let mut span_buf: Vec<QueuedSpan> = Vec::new();
        let mut span_buf_bytes: usize = 0;

        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    self.flush_logs(&mut log_buf, &mut log_buf_bytes).await;
                    self.flush_spans(&mut span_buf, &mut span_buf_bytes).await;
                    self.export_metrics().await;
                }
                maybe_log = recv_optional(&mut self.log_rx) => {
                    if let Some(item) = maybe_log {
                        let bytes = item.approx_bytes;
                        self.diag.record_dequeue(bytes);
                        if !log_buf.is_empty()
                            && (log_buf.len() >= self.limits.max_batch_count
                                || log_buf_bytes.saturating_add(bytes) > self.limits.max_batch_bytes)
                        {
                            self.flush_logs(&mut log_buf, &mut log_buf_bytes).await;
                        }
                        log_buf_bytes = log_buf_bytes.saturating_add(bytes);
                        log_buf.push(item);
                        if log_buf.len() >= self.limits.max_batch_count
                            || log_buf_bytes >= self.limits.max_batch_bytes
                        {
                            self.flush_logs(&mut log_buf, &mut log_buf_bytes).await;
                        }
                    }
                }
                maybe_span = recv_optional(&mut self.span_rx) => {
                    if let Some(item) = maybe_span {
                        let bytes = item.approx_bytes;
                        self.diag.record_dequeue(bytes);
                        if !span_buf.is_empty()
                            && (span_buf.len() >= self.limits.max_batch_count
                                || span_buf_bytes.saturating_add(bytes) > self.limits.max_batch_bytes)
                        {
                            self.flush_spans(&mut span_buf, &mut span_buf_bytes).await;
                        }
                        span_buf_bytes = span_buf_bytes.saturating_add(bytes);
                        span_buf.push(item);
                        if span_buf.len() >= self.limits.max_batch_count
                            || span_buf_bytes >= self.limits.max_batch_bytes
                        {
                            self.flush_spans(&mut span_buf, &mut span_buf_bytes).await;
                        }
                    }
                }
                maybe_cmd = self.cmd_rx.recv() => {
                    match maybe_cmd {
                        Some(WorkerCommand::Flush(reply)) => {
                            self.drain_queued_logs(&mut log_buf, &mut log_buf_bytes);
                            self.drain_queued_spans(&mut span_buf, &mut span_buf_bytes);
                            self.flush_logs(&mut log_buf, &mut log_buf_bytes).await;
                            self.flush_spans(&mut span_buf, &mut span_buf_bytes).await;
                            self.export_metrics().await;
                            let _ = reply.send(());
                        }
                        Some(WorkerCommand::Shutdown(reply)) => {
                            self.drain_queued_logs(&mut log_buf, &mut log_buf_bytes);
                            self.drain_queued_spans(&mut span_buf, &mut span_buf_bytes);
                            self.flush_logs(&mut log_buf, &mut log_buf_bytes).await;
                            self.flush_spans(&mut span_buf, &mut span_buf_bytes).await;
                            self.export_metrics().await;
                            let _ = reply.send(());
                            break;
                        }
                        None => break,
                    }
                }
                changed = self.cancel_rx.changed() => {
                    if changed.is_err() || *self.cancel_rx.borrow() {
                        break;
                    }
                }
            }
        }
    }

    fn drain_queued_logs(&mut self, buf: &mut Vec<QueuedLog>, buf_bytes: &mut usize) {
        if let Some(rx) = self.log_rx.as_mut() {
            // A concurrent producer can refill the channel during a flush.
            // Drain at most one channel's capacity from each signal per command.
            for _ in 0..self.limits.queue_capacity {
                let Ok(item) = rx.try_recv() else { break };
                self.diag.record_dequeue(item.approx_bytes);
                *buf_bytes = buf_bytes.saturating_add(item.approx_bytes);
                buf.push(item);
            }
        }
    }

    fn drain_queued_spans(&mut self, buf: &mut Vec<QueuedSpan>, buf_bytes: &mut usize) {
        if let Some(rx) = self.span_rx.as_mut() {
            for _ in 0..self.limits.queue_capacity {
                let Ok(item) = rx.try_recv() else { break };
                self.diag.record_dequeue(item.approx_bytes);
                *buf_bytes = buf_bytes.saturating_add(item.approx_bytes);
                buf.push(item);
            }
        }
    }

    async fn export_metrics(&mut self) {
        let Some(reader) = &self.metric_reader else {
            return;
        };
        let Ok(rm) = reader.collect_metrics() else {
            return;
        };
        let mut req = ExportMetricsServiceRequest::from(&rm);
        for res_m in &mut req.resource_metrics {
            res_m.scope_metrics.retain(|sm| {
                sm.scope
                    .as_ref()
                    .is_some_and(|s| self.allowed_scopes.contains(&s.name))
            });
            for sm in &mut res_m.scope_metrics {
                for metric in &mut sm.metrics {
                    scrub_metric_attributes(metric);
                }
            }
        }
        req.resource_metrics
            .retain(|res_m| !res_m.scope_metrics.is_empty());

        let item_count: u64 = req
            .resource_metrics
            .iter()
            .flat_map(|rm| rm.scope_metrics.iter())
            .map(|sm| sm.metrics.len() as u64)
            .sum();
        if item_count == 0 {
            return;
        }

        let body = req.encode_to_vec();
        self.send_otlp_payload(Signal::Metrics, body, item_count)
            .await;
    }

    async fn flush_logs(&mut self, buf: &mut Vec<QueuedLog>, buf_bytes: &mut usize) {
        if buf.is_empty() {
            return;
        }
        let batch = std::mem::take(buf);
        *buf_bytes = 0;

        let res_attrs = ResourceAttributesWithSchema::from(&self.resource);
        for chunk in batch.chunks(self.limits.max_batch_count) {
            let refs: Vec<(&SdkLogRecord, &InstrumentationScope)> =
                chunk.iter().map(|q| (&q.record, &q.scope)).collect();
            let log_batch = LogBatch::new(&refs);
            let mut req = ExportLogsServiceRequest {
                resource_logs: group_logs_by_resource_and_scope(&log_batch, &res_attrs),
            };
            scrub_logs_request(&mut req);
            let body = req.encode_to_vec();
            self.send_otlp_payload(Signal::Logs, body, chunk.len() as u64)
                .await;
        }
    }

    async fn flush_spans(&mut self, buf: &mut Vec<QueuedSpan>, buf_bytes: &mut usize) {
        if buf.is_empty() {
            return;
        }
        let batch = std::mem::take(buf);
        *buf_bytes = 0;

        let res_attrs = ResourceAttributesWithSchema::from(&self.resource);
        let mut iter = batch.into_iter();
        loop {
            let chunk: Vec<SpanData> = iter
                .by_ref()
                .take(self.limits.max_batch_count)
                .map(|q| q.span)
                .collect();
            if chunk.is_empty() {
                break;
            }
            let count = chunk.len() as u64;
            let mut req = ExportTraceServiceRequest {
                resource_spans: group_spans_by_resource_and_scope(chunk, &res_attrs),
            };
            scrub_trace_request(&mut req);
            let body = req.encode_to_vec();
            self.send_otlp_payload(Signal::Traces, body, count).await;
        }
    }

    async fn send_otlp_payload(&mut self, signal: Signal, body: Vec<u8>, item_count: u64) {
        if body.len() > self.limits.max_batch_bytes {
            self.diag
                .record_drop(item_count, FailureClass::PayloadTooLarge);
            return;
        }

        let url = self.endpoint.signal_url(signal);
        let started = Instant::now();
        let mut attempt: u32 = 0;

        loop {
            let mut req = self
                .client
                .post(&url)
                .timeout(self.limits.export_timeout)
                .header(reqwest::header::CONTENT_TYPE, CONTENT_TYPE_PROTOBUF)
                .body(body.clone());
            if let Some(auth) = &self.auth {
                let (name, value) = auth.to_header();
                req = req.header(name, value);
            }

            match req.send().await {
                Ok(resp) => {
                    let status = resp.status();
                    if status.is_success() {
                        let resp_bytes = resp
                            .bytes()
                            .await
                            .ok()
                            .map(|b| b.slice(..b.len().min(MAX_RESPONSE_BODY_BYTES)).to_vec())
                            .unwrap_or_default();
                        let rejected = decode_partial_success(signal, &resp_bytes);
                        if rejected > 0 {
                            self.diag.record_partial_success(rejected);
                        }
                        self.diag.record_export_success(item_count);
                        return;
                    }

                    let code = status.as_u16();
                    let (failure_class, retryable) = classify_http_status(code);
                    if !retryable {
                        self.diag.record_drop(item_count, failure_class);
                        return;
                    }
                    if !self.wait_retry(attempt, started, failure_class).await {
                        self.diag.record_drop(item_count, failure_class);
                        return;
                    }
                }
                Err(err) => {
                    let failure_class = if err.is_timeout() {
                        self.diag.record_timeout();
                        FailureClass::Timeout
                    } else if err.is_connect() {
                        self.diag.record_connection_failure();
                        FailureClass::ConnectionRefused
                    } else {
                        FailureClass::TlsError
                    };
                    if !self.wait_retry(attempt, started, failure_class).await {
                        self.diag.record_drop(item_count, failure_class);
                        return;
                    }
                }
            }
            attempt = attempt.saturating_add(1);
        }
    }

    async fn wait_retry(
        &mut self,
        attempt: u32,
        started: Instant,
        failure_class: FailureClass,
    ) -> bool {
        if attempt >= self.limits.max_retries {
            self.diag.record_failure_class(failure_class);
            return false;
        }
        let elapsed = started.elapsed();
        if elapsed >= self.limits.max_retry_age {
            self.diag.record_failure_class(failure_class);
            return false;
        }
        let remaining_age = self.limits.max_retry_age.saturating_sub(elapsed);
        let backoff = compute_backoff_with_jitter(
            self.limits.retry_initial_backoff,
            self.limits.retry_max_backoff,
            attempt,
        )
        .min(remaining_age);

        self.diag.record_retry();
        self.diag.record_failure_class(failure_class);

        tokio::select! {
            () = tokio::time::sleep(backoff) => true,
            changed = self.cancel_rx.changed() => {
                if changed.is_err() || *self.cancel_rx.borrow() {
                    self.diag.record_failure_class(FailureClass::Cancelled);
                    false
                } else {
                    true
                }
            }
        }
    }
}

async fn recv_optional<T>(rx: &mut Option<mpsc::Receiver<T>>) -> Option<T> {
    match rx {
        Some(channel) => channel.recv().await,
        None => std::future::pending().await,
    }
}

fn classify_http_status(code: u16) -> (FailureClass, bool) {
    match code {
        429 => (FailureClass::RateLimited, true),
        500 | 502 | 503 | 504 => (FailureClass::HttpServerError, true),
        408 => (FailureClass::Timeout, true),
        400..=499 => (FailureClass::HttpClientError, false),
        _ => (FailureClass::HttpServerError, false),
    }
}

fn compute_backoff_with_jitter(initial: Duration, max: Duration, attempt: u32) -> Duration {
    let shift = attempt.min(10);
    let factor = 1u32.checked_shl(shift).unwrap_or(u32::MAX);
    let base = initial.saturating_mul(factor).min(max);
    let base_ms = u64::try_from(base.as_millis()).unwrap_or(u64::MAX);
    if base_ms <= 1 {
        return base;
    }
    // Bounded jitter in [50%, 100%] of `base`.
    let half = base_ms / 2;
    let jitter = rand::random::<u64>() % (half.max(1));
    Duration::from_millis(half.saturating_add(jitter))
}

fn decode_partial_success(signal: Signal, body: &[u8]) -> u64 {
    if body.is_empty() {
        return 0;
    }
    match signal {
        Signal::Metrics => {
            if let Ok(resp) = ExportMetricsServiceResponse::decode(body) {
                if let Some(ps) = resp.partial_success {
                    let rejected = u64::try_from(ps.rejected_data_points).unwrap_or(0);
                    if rejected > 0 || !ps.error_message.is_empty() {
                        return rejected.max(1);
                    }
                }
            }
        }
        Signal::Logs => {
            if let Ok(resp) = ExportLogsServiceResponse::decode(body) {
                if let Some(ps) = resp.partial_success {
                    let rejected = u64::try_from(ps.rejected_log_records).unwrap_or(0);
                    if rejected > 0 || !ps.error_message.is_empty() {
                        return rejected.max(1);
                    }
                }
            }
        }
        Signal::Traces => {
            if let Ok(resp) = ExportTraceServiceResponse::decode(body) {
                if let Some(ps) = resp.partial_success {
                    let rejected = u64::try_from(ps.rejected_spans).unwrap_or(0);
                    if rejected > 0 || !ps.error_message.is_empty() {
                        return rejected.max(1);
                    }
                }
            }
        }
    }
    0
}

fn scrub_kv_list(kvs: &mut [ProtoKeyValue]) {
    for kv in kvs {
        if is_sensitive_key(&kv.key) {
            if let Some(val) = &mut kv.value {
                val.value = Some(ProtoAnyValue::StringValue(REDACTED_MARKER.to_owned()));
            }
            continue;
        }
        if let Some(val) = &mut kv.value {
            if let Some(ProtoAnyValue::StringValue(s)) = &mut val.value {
                if looks_like_secret(s) {
                    *s = REDACTED_MARKER.to_owned();
                }
            }
        }
    }
}

fn scrub_metric_attributes(metric: &mut opentelemetry_proto::tonic::metrics::v1::Metric) {
    use opentelemetry_proto::tonic::metrics::v1::metric::Data;
    let Some(data) = &mut metric.data else {
        return;
    };
    match data {
        Data::Sum(sum) => {
            for dp in &mut sum.data_points {
                scrub_kv_list(&mut dp.attributes);
            }
        }
        Data::Gauge(gauge) => {
            for dp in &mut gauge.data_points {
                scrub_kv_list(&mut dp.attributes);
            }
        }
        Data::Histogram(hist) => {
            for dp in &mut hist.data_points {
                scrub_kv_list(&mut dp.attributes);
            }
        }
        Data::ExponentialHistogram(hist) => {
            for dp in &mut hist.data_points {
                scrub_kv_list(&mut dp.attributes);
            }
        }
        Data::Summary(summary) => {
            for dp in &mut summary.data_points {
                scrub_kv_list(&mut dp.attributes);
            }
        }
    }
}

fn scrub_logs_request(req: &mut ExportLogsServiceRequest) {
    for rl in &mut req.resource_logs {
        for sl in &mut rl.scope_logs {
            for lr in &mut sl.log_records {
                scrub_kv_list(&mut lr.attributes);
                if let Some(body) = &mut lr.body {
                    if let Some(ProtoAnyValue::StringValue(s)) = &mut body.value {
                        if looks_like_secret(s) {
                            *s = REDACTED_MARKER.to_owned();
                        }
                    }
                }
            }
        }
    }
}

fn scrub_trace_request(req: &mut ExportTraceServiceRequest) {
    for rs in &mut req.resource_spans {
        for ss in &mut rs.scope_spans {
            for span in &mut ss.spans {
                scrub_kv_list(&mut span.attributes);
                for ev in &mut span.events {
                    scrub_kv_list(&mut ev.attributes);
                }
            }
        }
    }
}

fn estimate_log_bytes(record: &SdkLogRecord, scope: &InstrumentationScope) -> usize {
    let mut size = 128usize.saturating_add(scope.name().len());
    if let Some(body) = record.body() {
        size = size.saturating_add(format!("{body:?}").len());
    }
    for (k, v) in record.attributes_iter() {
        size = size
            .saturating_add(k.as_str().len())
            .saturating_add(format!("{v:?}").len());
    }
    size
}

fn estimate_span_bytes(span: &SpanData) -> usize {
    let mut size = 192usize
        .saturating_add(span.name.len())
        .saturating_add(span.instrumentation_scope.name().len());
    for kv in &span.attributes {
        size = size
            .saturating_add(kv.key.as_str().len())
            .saturating_add(kv.value.as_str().len());
    }
    size
}
