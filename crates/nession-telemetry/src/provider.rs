//! Canonical process-owned `TelemetryBuilder` and `Telemetry` lifecycle handle.
//!
//! No library-level `opentelemetry::global::set_*_provider` mutation, no
//! duplicate global tracing subscriber, and no hidden runtime creation.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use opentelemetry::logs::LoggerProvider as _;
use opentelemetry::metrics::{Meter, MeterProvider as _};
use opentelemetry::trace::TracerProvider as _;
use opentelemetry::InstrumentationScope;
use opentelemetry_sdk::logs::{SdkLogger, SdkLoggerProvider};
use opentelemetry_sdk::metrics::{Instrument, SdkMeterProvider, Stream};
use opentelemetry_sdk::trace::{SdkTracer, SdkTracerProvider};

use crate::config::{DestinationId, TelemetryConfig};
use crate::delivery::{spawn_otlp_worker, DestinationWorkerHandle};
use crate::diagnostics::{
    DestinationDiagnostics, LocalSnapshotStatus, ShutdownDisposition, SnapshotQuality,
    TelemetryStatus,
};
use crate::error::TelemetryError;
use crate::identity::{ResourceConfig, ScopeSpec};
use crate::readers::{LocalSnapshotReader, SharedManualReader, TelemetrySnapshot};
use crate::routes::{CompiledDestinationKind, CompiledPlan, RoutePlanPreview};

/// Builder for a process-owned [`Telemetry`] handle.
///
/// Validates resource identity, scope metadata, config limits, and static
/// routes BEFORE creating any OpenTelemetry provider, reader, or worker task.
#[derive(Debug, Clone)]
pub struct TelemetryBuilder {
    resource: ResourceConfig,
    config: TelemetryConfig,
    scopes: Vec<ScopeSpec>,
}

impl TelemetryBuilder {
    pub fn new(resource: ResourceConfig, config: TelemetryConfig) -> Self {
        Self {
            resource,
            config,
            scopes: Vec::new(),
        }
    }

    pub fn with_scope(mut self, scope: ScopeSpec) -> Self {
        self.scopes.push(scope);
        self
    }

    pub fn with_scopes(mut self, scopes: impl IntoIterator<Item = ScopeSpec>) -> Self {
        self.scopes.extend(scopes);
        self
    }

    /// Validate all configuration and build the process-owned [`Telemetry`] handle.
    pub fn build(self) -> Result<Telemetry, TelemetryError> {
        self.resource.validate()?;
        let plan = CompiledPlan::compile(&self.config, &self.scopes)?;
        let otel_resource = self.resource.to_otel_resource();

        let mut scope_handles: BTreeMap<String, InstrumentationScope> = BTreeMap::new();
        for (name, compiled) in &plan.scopes {
            scope_handles.insert(name.clone(), compiled.spec.to_instrumentation_scope());
        }

        // Disabled mode: zero readers, zero background workers, zero network clients.
        if !plan.enabled {
            let meter_provider = SdkMeterProvider::builder()
                .with_resource(otel_resource.clone())
                .build();
            let logger_provider = SdkLoggerProvider::builder()
                .with_resource(otel_resource.clone())
                .build();
            let tracer_provider = SdkTracerProvider::builder()
                .with_resource(otel_resource)
                .build();
            return Ok(Telemetry {
                inner: Arc::new(TelemetryInner {
                    plan,
                    scopes: scope_handles,
                    meter_provider,
                    logger_provider,
                    tracer_provider,
                    local_snapshot: None,
                    workers: Vec::new(),
                    memory_diags: Vec::new(),
                    shutdown_started: AtomicBool::new(false),
                    shutdown_disposition: Mutex::new(None),
                }),
            });
        }

        let cardinality_limit = plan.limits.cardinality_limit;
        let mut meter_builder = SdkMeterProvider::builder()
            .with_resource(otel_resource.clone())
            .with_view(move |inst: &Instrument| {
                Stream::builder()
                    .with_name(inst.name().to_owned())
                    .with_unit(inst.unit().to_owned())
                    .with_cardinality_limit(cardinality_limit)
                    .build()
                    .ok()
            });

        let mut logger_builder = SdkLoggerProvider::builder().with_resource(otel_resource.clone());
        let mut tracer_builder = SdkTracerProvider::builder().with_resource(otel_resource.clone());

        // Local cumulative snapshot reader (independent ManualReader, only if selected).
        let local_snapshot = if !plan.local_snapshot_scopes.is_empty() {
            let reader = SharedManualReader::cumulative();
            meter_builder = meter_builder.with_reader(reader.clone());
            Some(LocalSnapshotReader::new(
                reader,
                plan.local_snapshot_scopes.clone(),
                plan.limits.max_streams,
                plan.limits.snapshot_min_interval,
                plan.generation,
            ))
        } else {
            None
        };

        let mut workers: Vec<(DestinationId, DestinationWorkerHandle)> = Vec::new();
        let mut memory_diags: Vec<Arc<DestinationDiagnostics>> = Vec::new();

        for (dest_id, compiled_dest) in &plan.destinations {
            match &compiled_dest.kind {
                CompiledDestinationKind::Memory { .. } => {
                    memory_diags.push(Arc::new(DestinationDiagnostics::new(
                        dest_id.clone(),
                        "memory",
                        None,
                        compiled_dest.signals,
                        compiled_dest.effective_interval,
                    )));
                }
                CompiledDestinationKind::OtlpHttp {
                    config: otlp,
                    endpoint,
                } => {
                    let diag = Arc::new(DestinationDiagnostics::new(
                        dest_id.clone(),
                        "otlp_http",
                        Some(endpoint.sanitized_display.clone()),
                        compiled_dest.signals,
                        compiled_dest.effective_interval,
                    ));
                    let parts = spawn_otlp_worker(
                        diag,
                        otlp,
                        endpoint.clone(),
                        compiled_dest.effective_interval,
                        compiled_dest.signals,
                        compiled_dest.allowed_scopes.clone(),
                        otel_resource.clone(),
                    )?;
                    if let Some(reader) = parts.metric_reader {
                        meter_builder = meter_builder.with_reader(reader);
                    }
                    if let Some(log_proc) = parts.log_processor {
                        logger_builder = logger_builder.with_log_processor(log_proc);
                    }
                    if let Some(span_proc) = parts.span_processor {
                        tracer_builder = tracer_builder.with_span_processor(span_proc);
                    }
                    workers.push((dest_id.clone(), parts.handle));
                }
            }
        }

        let meter_provider = meter_builder.build();
        let logger_provider = logger_builder.build();
        let tracer_provider = tracer_builder.build();

        Ok(Telemetry {
            inner: Arc::new(TelemetryInner {
                plan,
                scopes: scope_handles,
                meter_provider,
                logger_provider,
                tracer_provider,
                local_snapshot,
                workers,
                memory_diags,
                shutdown_started: AtomicBool::new(false),
                shutdown_disposition: Mutex::new(None),
            }),
        })
    }
}

/// Process-owned, cloneable handle to the shared OpenTelemetry SDK.
///
/// Inject this handle into modules; never relies on global provider mutation.
#[derive(Debug, Clone)]
pub struct Telemetry {
    inner: Arc<TelemetryInner>,
}

#[derive(Debug)]
struct TelemetryInner {
    plan: CompiledPlan,
    scopes: BTreeMap<String, InstrumentationScope>,
    meter_provider: SdkMeterProvider,
    logger_provider: SdkLoggerProvider,
    tracer_provider: SdkTracerProvider,
    local_snapshot: Option<LocalSnapshotReader>,
    workers: Vec<(DestinationId, DestinationWorkerHandle)>,
    memory_diags: Vec<Arc<DestinationDiagnostics>>,
    shutdown_started: AtomicBool,
    shutdown_disposition: Mutex<Option<ShutdownDisposition>>,
}

impl Drop for TelemetryInner {
    fn drop(&mut self) {
        // Non-blocking teardown on drop: never block an async worker thread.
        for (_, worker) in &self.workers {
            worker.cancel_nonblocking();
        }
        if !self.shutdown_started.swap(true, Ordering::SeqCst) {
            let _ = self.meter_provider.shutdown();
            let _ = self.logger_provider.shutdown();
            let _ = self.tracer_provider.shutdown();
        }
    }
}

impl Telemetry {
    /// Construct a disabled no-op `Telemetry` handle requiring no backend.
    pub fn disabled(resource: ResourceConfig) -> Result<Self, TelemetryError> {
        TelemetryBuilder::new(resource, TelemetryConfig::disabled()).build()
    }

    /// Whether telemetry collection/export is enabled for this process handle.
    pub fn is_enabled(&self) -> bool {
        self.inner.plan.enabled
    }

    /// Acquire the native OpenTelemetry [`Meter`] for a registered scope.
    pub fn meter(&self, scope_name: &str) -> Result<Meter, TelemetryError> {
        let scope = self
            .inner
            .scopes
            .get(scope_name)
            .ok_or_else(|| TelemetryError::UnknownScope(scope_name.to_owned()))?;
        Ok(self.inner.meter_provider.meter_with_scope(scope.clone()))
    }

    /// Acquire the native OpenTelemetry [`SdkLogger`] for a registered scope.
    pub fn logger(&self, scope_name: &str) -> Result<SdkLogger, TelemetryError> {
        let scope = self
            .inner
            .scopes
            .get(scope_name)
            .ok_or_else(|| TelemetryError::UnknownScope(scope_name.to_owned()))?;
        Ok(self.inner.logger_provider.logger_with_scope(scope.clone()))
    }

    /// Acquire the native OpenTelemetry [`SdkTracer`] for a registered scope.
    pub fn tracer(&self, scope_name: &str) -> Result<SdkTracer, TelemetryError> {
        let scope = self
            .inner
            .scopes
            .get(scope_name)
            .ok_or_else(|| TelemetryError::UnknownScope(scope_name.to_owned()))?;
        Ok(self.inner.tracer_provider.tracer_with_scope(scope.clone()))
    }

    /// Access the immutable [`CompiledPlan`].
    pub fn plan(&self) -> &CompiledPlan {
        &self.inner.plan
    }

    /// Access the sanitized, credential-free [`RoutePlanPreview`].
    pub fn preview(&self) -> &RoutePlanPreview {
        &self.inner.plan.preview
    }

    /// Read a bounded, rate-limited cumulative local snapshot.
    ///
    /// Does not consume or reset any outbound exporter's cumulative reader.
    pub fn snapshot(&self) -> TelemetrySnapshot {
        match &self.inner.local_snapshot {
            Some(reader) => reader.snapshot(),
            None => TelemetrySnapshot::disabled(self.inner.plan.generation),
        }
    }

    /// Read sanitized telemetry self-diagnostics.
    ///
    /// Always available even when outbound collectors fail; never emits
    /// telemetry itself.
    pub fn status(&self) -> TelemetryStatus {
        let local_snapshot = match &self.inner.local_snapshot {
            Some(reader) => reader.status(),
            None => LocalSnapshotStatus {
                enabled: false,
                quality: SnapshotQuality::Disabled,
                age: None,
                last_collected_at: None,
                stream_count: 0,
            },
        };

        let mut destinations =
            Vec::with_capacity(self.inner.memory_diags.len() + self.inner.workers.len());
        for diag in &self.inner.memory_diags {
            destinations.push(diag.snapshot());
        }
        for (_, worker) in &self.inner.workers {
            destinations.push(worker.diag.snapshot());
        }
        destinations.sort_by(|a, b| a.id.cmp(&b.id));

        let shutdown_disposition = self.inner.shutdown_disposition.lock().ok().and_then(|g| *g);

        TelemetryStatus {
            enabled: self.inner.plan.enabled,
            plan_generation: self.inner.plan.generation,
            local_snapshot,
            destinations,
            shutdown_disposition,
        }
    }

    /// Flush all active outbound destination workers within `deadline`.
    pub async fn flush(&self, deadline: Duration) -> bool {
        if !self.inner.plan.enabled || self.inner.workers.is_empty() {
            return true;
        }
        let mut all_ok = true;
        for (_, worker) in &self.inner.workers {
            if !worker.flush(deadline).await {
                all_ok = false;
            }
        }
        all_ok
    }

    /// Idempotent, bounded shutdown of all workers and SDK providers.
    pub async fn shutdown(&self, deadline: Duration) -> ShutdownDisposition {
        if !self.inner.plan.enabled {
            let disp = if self.inner.shutdown_started.swap(true, Ordering::SeqCst) {
                ShutdownDisposition::AlreadyShutdown
            } else {
                let _ = self.inner.meter_provider.shutdown();
                let _ = self.inner.logger_provider.shutdown();
                let _ = self.inner.tracer_provider.shutdown();
                ShutdownDisposition::Disabled
            };
            if let Ok(mut guard) = self.inner.shutdown_disposition.lock() {
                if guard.is_none() {
                    *guard = Some(disp);
                }
            }
            return disp;
        }

        if self.inner.shutdown_started.swap(true, Ordering::SeqCst) {
            return ShutdownDisposition::AlreadyShutdown;
        }

        let bounded_deadline = deadline.min(self.inner.plan.limits.shutdown_deadline);
        let mut all_completed = true;
        for (_, worker) in &self.inner.workers {
            if !worker.shutdown(bounded_deadline).await {
                all_completed = false;
            }
        }

        let _ = self
            .inner
            .meter_provider
            .shutdown_with_timeout(bounded_deadline);
        let _ = self
            .inner
            .logger_provider
            .shutdown_with_timeout(bounded_deadline);
        let _ = self
            .inner
            .tracer_provider
            .shutdown_with_timeout(bounded_deadline);

        let disposition = if all_completed {
            ShutdownDisposition::Completed
        } else {
            ShutdownDisposition::TimedOut
        };
        if let Ok(mut guard) = self.inner.shutdown_disposition.lock() {
            *guard = Some(disposition);
        }
        disposition
    }
}
