//! Native OpenTelemetry [`MetricSink`] adapter and correlated WS runtime
//! signal helpers for `#4505`.
//!
//! Acquires native `opentelemetry::metrics::Meter` handles ONCE per process
//! from the process-owned [`nession_telemetry::Telemetry`] handle — never
//! creates a second global provider, registry, or per-request instrument.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use nession_telemetry::{
    AnyValue, ClassSet, Counter, Gauge, Histogram, InstrumentDecl, InstrumentKind, InstrumentUnit,
    KeyValue, LogRecord as _, Logger as _, ScopeSpec, Severity, SignalSet, Span as _, SpanKind,
    Telemetry, TelemetryClass, TelemetryError, Tracer as _,
};

use crate::metrics::{
    self, Domain, Metric, MetricKind, MetricSink, ResultKind, RuntimeKind, UnitKind, METRIC_CATALOG,
};

/// Canonical OpenTelemetry instrumentation scope name for WebSocket runtime metrics/logs/traces.
pub const WS_RUNTIME_SCOPE_NAME: &str = "nession.ws.runtime";

/// Build the canonical [`ScopeSpec`] for `nession.ws.runtime` (`ClassSet = [runtime]`).
pub fn ws_runtime_scope_spec() -> ScopeSpec {
    let mut spec = ScopeSpec::new(
        WS_RUNTIME_SCOPE_NAME,
        env!("CARGO_PKG_VERSION"),
        ClassSet::single(TelemetryClass::runtime()),
        SignalSet::ALL,
    );
    for def in METRIC_CATALOG
        .iter()
        .filter(|def| !def.name.starts_with("nession_git_"))
    {
        spec = spec.with_instrument(InstrumentDecl::new(
            def.name,
            map_kind(def.kind),
            map_unit(def.unit),
            def.description,
        ));
    }
    spec
}

fn map_kind(kind: MetricKind) -> InstrumentKind {
    match kind {
        MetricKind::Counter => InstrumentKind::Counter,
        MetricKind::Gauge => InstrumentKind::Gauge,
        MetricKind::Histogram => InstrumentKind::Histogram,
    }
}

fn map_unit(unit: UnitKind) -> InstrumentUnit {
    match unit {
        UnitKind::Count | UnitKind::Ratio => InstrumentUnit::Count,
        UnitKind::Byte => InstrumentUnit::Byte,
        UnitKind::Millisecond | UnitKind::Nanosecond => InstrumentUnit::Millisecond,
        UnitKind::Second => InstrumentUnit::Second,
    }
}

fn ucum_unit(unit: UnitKind) -> &'static str {
    map_unit(unit).as_ucum()
}

enum CachedInstrument {
    Counter(Counter<u64>),
    Gauge(Gauge<f64>),
    Histogram(Histogram<f64>),
}

/// [`MetricSink`] backed by the shared [`Telemetry`] SDK (`nession.ws.runtime` scope).
///
/// All WS runtime instruments are registered once at construction and reused
/// across the process lifetime.
pub struct TelemetryMetricSink {
    instruments: HashMap<&'static str, CachedInstrument>,
}

impl TelemetryMetricSink {
    /// Build a sink caching native OTel instruments for every WS runtime metric.
    pub fn new(telemetry: &Telemetry) -> Result<Self, TelemetryError> {
        let meter = telemetry.meter(WS_RUNTIME_SCOPE_NAME)?;
        let mut instruments = HashMap::new();
        for def in METRIC_CATALOG
            .iter()
            .filter(|def| !def.name.starts_with("nession_git_"))
        {
            let unit = ucum_unit(def.unit);
            let cached = match def.kind {
                MetricKind::Counter => CachedInstrument::Counter(
                    meter
                        .u64_counter(def.name)
                        .with_unit(unit)
                        .with_description(def.description)
                        .build(),
                ),
                MetricKind::Gauge => {
                    // Per OpenTelemetry->Prometheus OTLP translation rules, UCUM
                    // unit `"1"` on a Gauge is translated as a `_ratio` suffix.
                    // Count gauges omit the unit so Prometheus preserves their
                    // exact canonical names (e.g. `ws_connection_active`), while
                    // dimensional gauges (`By`) keep their explicit UCUM unit.
                    let builder = meter.f64_gauge(def.name).with_description(def.description);
                    let gauge = if def.unit == UnitKind::Count {
                        builder.build()
                    } else {
                        builder.with_unit(unit).build()
                    };
                    CachedInstrument::Gauge(gauge)
                }
                MetricKind::Histogram => CachedInstrument::Histogram(
                    meter
                        .f64_histogram(def.name)
                        .with_unit(unit)
                        .with_description(def.description)
                        .build(),
                ),
            };
            instruments.insert(def.name, cached);
        }
        Ok(Self { instruments })
    }
}

impl MetricSink for TelemetryMetricSink {
    fn record(&self, metric: Metric) {
        let Some(instrument) = self.instruments.get(metric.name) else {
            return;
        };
        let attrs: Vec<KeyValue> = metric
            .labels
            .pairs()
            .into_iter()
            .map(|(k, v)| KeyValue::new(k, v))
            .collect();
        match instrument {
            CachedInstrument::Counter(counter) => {
                if metric.value.is_finite() && metric.value >= 0.0 {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let delta = metric.value.round() as u64;
                    counter.add(delta, &attrs);
                }
            }
            CachedInstrument::Gauge(gauge) => {
                if metric.value.is_finite() {
                    gauge.record(metric.value, &attrs);
                }
            }
            CachedInstrument::Histogram(histogram) => {
                if metric.value.is_finite() && metric.value >= 0.0 {
                    histogram.record(metric.value, &attrs);
                }
            }
        }
    }
}

static CORRELATION_ENABLED: AtomicBool = AtomicBool::new(false);
static CORRELATION_HANDLE: OnceLock<RwLock<Option<Telemetry>>> = OnceLock::new();

fn correlation_slot() -> &'static RwLock<Option<Telemetry>> {
    CORRELATION_HANDLE.get_or_init(|| RwLock::new(None))
}

fn set_correlation_handle(handle: Option<Telemetry>) {
    let previous = match correlation_slot().write() {
        Ok(mut slot) => {
            CORRELATION_ENABLED.store(handle.is_some(), Ordering::Release);
            let prev = slot.take();
            *slot = handle;
            prev
        }
        Err(_) => None,
    };
    drop(previous);
}

/// RAII guard that uninstalls the process-wide WS [`TelemetryMetricSink`] and
/// correlation hook on drop.
pub struct TelemetrySinkGuard {
    _private: (),
}

impl Drop for TelemetrySinkGuard {
    fn drop(&mut self) {
        set_correlation_handle(None);
        metrics::set_sink(None);
    }
}

/// Install [`TelemetryMetricSink`] as the process WS metric sink ONLY when
/// `telemetry` is enabled.
///
/// When `telemetry` is disabled, returns `Ok(None)` and leaves the fast-path
/// `metrics::enabled() == false` untouched.
pub fn install_telemetry(
    telemetry: &Telemetry,
) -> Result<Option<TelemetrySinkGuard>, TelemetryError> {
    if !telemetry.is_enabled() {
        return Ok(None);
    }
    let sink = TelemetryMetricSink::new(telemetry)?;
    metrics::set_sink(Some(Arc::new(sink)));
    set_correlation_handle(Some(telemetry.clone()));
    Ok(Some(TelemetrySinkGuard { _private: () }))
}

/// Emit a correlated span + log record through the installed process telemetry
/// handle if enabled; single atomic load when disabled.
pub fn record_request_correlation(
    runtime: RuntimeKind,
    domain: Domain,
    result: ResultKind,
    duration_ms: f64,
) {
    if !CORRELATION_ENABLED.load(Ordering::Acquire) {
        return;
    }
    let handle = match correlation_slot().read() {
        Ok(slot) => slot.clone(),
        Err(_) => None,
    };
    if let Some(telemetry) = handle {
        let _ = emit_ws_request_correlated_signal(&telemetry, runtime, domain, result, duration_ms);
    }
}

/// Emit a correlated, redacted OpenTelemetry span + structured log record for
/// an observed WS runtime request (`#4505` SC-02 / SC-03).
///
/// Uses only closed-enum bounded attributes (`runtime`, `domain`, `result`);
/// never records payloads, tokens, session IDs, or arbitrary strings.
/// Returns `Some((trace_id_hex, span_id_hex))` when telemetry is enabled.
pub fn emit_ws_request_correlated_signal(
    telemetry: &Telemetry,
    runtime: RuntimeKind,
    domain: Domain,
    result: ResultKind,
    duration_ms: f64,
) -> Option<(String, String)> {
    if !telemetry.is_enabled() {
        return None;
    }
    let tracer = telemetry.tracer(WS_RUNTIME_SCOPE_NAME).ok()?;
    let logger = telemetry.logger(WS_RUNTIME_SCOPE_NAME).ok()?;

    let mut span = tracer
        .span_builder("ws.request.completed")
        .with_kind(SpanKind::Internal)
        .with_attributes(vec![
            KeyValue::new("runtime", runtime.as_str()),
            KeyValue::new("domain", domain.as_str()),
            KeyValue::new("result", result.as_str()),
            KeyValue::new("duration_ms", duration_ms),
        ])
        .start(&tracer);

    let span_ctx = span.span_context().clone();
    let trace_id_hex = span_ctx.trace_id().to_string();
    let span_id_hex = span_ctx.span_id().to_string();

    let mut log_record = logger.create_log_record();
    log_record.set_event_name("ws.request.completed");
    log_record.set_severity_number(Severity::Info);
    log_record.set_severity_text("INFO");
    log_record.set_body(AnyValue::from("ws request completed"));
    log_record.set_trace_context(
        span_ctx.trace_id(),
        span_ctx.span_id(),
        Some(span_ctx.trace_flags()),
    );
    log_record.add_attribute("runtime", runtime.as_str());
    log_record.add_attribute("domain", domain.as_str());
    log_record.add_attribute("result", result.as_str());
    logger.emit(log_record);

    span.end();
    Some((trace_id_hex, span_id_hex))
}
