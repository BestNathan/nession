//! Canonical process-owned `TelemetryBuilder` and `Telemetry` lifecycle handle.
//!
//! No library-level `opentelemetry::global::set_*_provider` mutation, no
//! duplicate global tracing subscriber, and no hidden runtime creation.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use opentelemetry::logs::LoggerProvider as _;
use opentelemetry::metrics::{Meter, MeterProvider as _};
use opentelemetry::trace::TracerProvider as _;
use opentelemetry::InstrumentationScope;
use opentelemetry_sdk::logs::{SdkLogger, SdkLoggerProvider};
use opentelemetry_sdk::metrics::{Instrument, SdkMeterProvider, Stream};
use opentelemetry_sdk::trace::{SdkTracer, SdkTracerProvider};
use opentelemetry_sdk::Resource;

use crate::config::{DestinationId, TelemetryConfig};
use crate::delivery::{
    spawn_otlp_worker_with_reader, DestinationWorkerHandle, DynamicLogRouter, DynamicSpanRouter,
};
use crate::diagnostics::{DestinationDiagnostics, ShutdownDisposition, TelemetryStatus};
use crate::error::TelemetryError;
use crate::identity::{ResourceConfig, ScopeSpec};
use crate::readers::{LocalSnapshotReader, SharedManualReader, TelemetrySnapshot};
use crate::routes::{CompiledDestinationKind, CompiledPlan, RoutePlanPreview};

/// Result returned after atomically applying a new routing plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyPlanResult {
    pub applied_revision: u64,
    pub plan_generation: u64,
    pub active_destinations: usize,
    pub enabled: bool,
}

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
    ///
    /// Keeps one permanent cumulative `ManualReader` and dynamic log/span
    /// routers alive across the process lifetime so [`Telemetry::apply_plan`]
    /// can hot-swap destinations and policies without restarting sessions or
    /// resetting counters.
    pub fn build(self) -> Result<Telemetry, TelemetryError> {
        self.resource.validate()?;
        let plan = CompiledPlan::compile(&self.config, &self.scopes)?;
        let otel_resource = self.resource.to_otel_resource();

        let mut scope_handles: BTreeMap<String, InstrumentationScope> = BTreeMap::new();
        for (name, compiled) in &plan.scopes {
            scope_handles.insert(name.clone(), compiled.spec.to_instrumentation_scope());
        }

        let cardinality_limit = plan.limits.cardinality_limit;
        let permanent_reader = SharedManualReader::cumulative();
        let export_reader = SharedManualReader::cumulative();
        let meter_provider = SdkMeterProvider::builder()
            .with_resource(otel_resource.clone())
            .with_view(move |inst: &Instrument| {
                Stream::builder()
                    .with_name(inst.name().to_owned())
                    .with_unit(inst.unit().to_owned())
                    .with_cardinality_limit(cardinality_limit)
                    .build()
                    .ok()
            })
            .with_reader(permanent_reader.clone())
            .with_reader(export_reader.clone())
            .build();

        let log_router = DynamicLogRouter::new();
        let span_router = DynamicSpanRouter::new();
        let logger_provider = SdkLoggerProvider::builder()
            .with_resource(otel_resource.clone())
            .with_log_processor(log_router.clone())
            .build();
        let tracer_provider = SdkTracerProvider::builder()
            .with_resource(otel_resource.clone())
            .with_span_processor(span_router.clone())
            .build();

        let local_snapshot = LocalSnapshotReader::new(
            permanent_reader,
            plan.enabled && !plan.local_snapshot_scopes.is_empty(),
            plan.local_snapshot_scopes.clone(),
            plan.limits.max_streams,
            plan.limits.snapshot_min_interval,
            plan.generation,
        );

        let mut workers: Vec<(DestinationId, Arc<DestinationWorkerHandle>)> = Vec::new();
        let mut memory_diags: Vec<Arc<DestinationDiagnostics>> = Vec::new();
        let mut log_procs = Vec::new();
        let mut span_procs = Vec::new();

        if plan.enabled {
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
                    CompiledDestinationKind::Sqlite { .. } => {
                        memory_diags.push(Arc::new(DestinationDiagnostics::new(
                            dest_id.clone(),
                            "sqlite",
                            None,
                            compiled_dest.signals,
                            compiled_dest.effective_interval,
                        )));
                    }
                    CompiledDestinationKind::OtlpHttp {
                        config: otlp,
                        endpoint,
                        ..
                    } => {
                        let diag = Arc::new(DestinationDiagnostics::new(
                            dest_id.clone(),
                            "otlp_http",
                            Some(endpoint.sanitized_display.clone()),
                            compiled_dest.signals,
                            compiled_dest.effective_interval,
                        ));
                        let parts = spawn_otlp_worker_with_reader(
                            diag,
                            otlp,
                            endpoint.clone(),
                            compiled_dest.effective_interval,
                            compiled_dest.signals,
                            compiled_dest.allowed_scopes.clone(),
                            otel_resource.clone(),
                            Some(export_reader.clone()),
                        )?;
                        if let Some(lp) = parts.log_processor {
                            log_procs.push(Arc::new(lp));
                        }
                        if let Some(sp) = parts.span_processor {
                            span_procs.push(Arc::new(sp));
                        }
                        workers.push((dest_id.clone(), Arc::new(parts.handle)));
                    }
                }
            }
        }

        log_router.replace(log_procs);
        span_router.replace(span_procs);

        Ok(Telemetry {
            inner: Arc::new(TelemetryInner {
                resource: otel_resource,
                export_reader,
                log_router,
                span_router,
                scopes: scope_handles,
                meter_provider,
                logger_provider,
                tracer_provider,
                local_snapshot,
                active: RwLock::new(ActiveState {
                    applied_revision: 0,
                    plan,
                    workers,
                    memory_diags,
                }),
                shutdown_started: AtomicBool::new(false),
                shutdown_disposition: Mutex::new(None),
            }),
        })
    }
}

#[derive(Debug)]
struct ActiveState {
    applied_revision: u64,
    plan: CompiledPlan,
    workers: Vec<(DestinationId, Arc<DestinationWorkerHandle>)>,
    memory_diags: Vec<Arc<DestinationDiagnostics>>,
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
    resource: Resource,
    export_reader: SharedManualReader,
    log_router: DynamicLogRouter,
    span_router: DynamicSpanRouter,
    scopes: BTreeMap<String, InstrumentationScope>,
    meter_provider: SdkMeterProvider,
    logger_provider: SdkLoggerProvider,
    tracer_provider: SdkTracerProvider,
    local_snapshot: LocalSnapshotReader,
    active: RwLock<ActiveState>,
    shutdown_started: AtomicBool,
    shutdown_disposition: Mutex<Option<ShutdownDisposition>>,
}

impl Drop for TelemetryInner {
    fn drop(&mut self) {
        // Non-blocking teardown on drop: never block an async worker thread.
        if let Ok(active) = self.active.read() {
            for (_, worker) in &active.workers {
                worker.cancel_nonblocking();
            }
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
        self.inner
            .active
            .read()
            .map(|a| a.plan.enabled)
            .unwrap_or(false)
    }

    /// Current applied dynamic configuration revision (0 for initial bootstrap).
    pub fn applied_revision(&self) -> u64 {
        self.inner
            .active
            .read()
            .map(|a| a.applied_revision)
            .unwrap_or(0)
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

    /// List all registered scope names owned by this handle.
    pub fn registered_scopes(&self) -> Vec<String> {
        self.inner.scopes.keys().cloned().collect()
    }

    /// Clone the currently active [`CompiledPlan`].
    pub fn plan(&self) -> CompiledPlan {
        self.inner
            .active
            .read()
            .map(|a| a.plan.clone())
            .unwrap_or_else(|e| e.into_inner().plan.clone())
    }

    /// Clone the sanitized, credential-free [`RoutePlanPreview`].
    pub fn preview(&self) -> RoutePlanPreview {
        self.inner
            .active
            .read()
            .map(|a| a.plan.preview.clone())
            .unwrap_or_else(|e| e.into_inner().plan.preview.clone())
    }

    /// Atomically swap in a newly compiled [`CompiledPlan`] without restarting
    /// sessions or resetting cumulative counters/histograms.
    ///
    /// Rejects stale revisions (`desired_revision <= applied_revision` when
    /// `applied_revision > 0`). On any worker build error, the prior applied
    /// revision and workers remain intact (rollback guarantee).
    pub async fn apply_plan(
        &self,
        desired_revision: u64,
        plan: CompiledPlan,
    ) -> Result<ApplyPlanResult, TelemetryError> {
        let current_rev = self.applied_revision();
        if current_rev > 0 && desired_revision <= current_rev {
            return Err(TelemetryError::StaleRevision {
                current: current_rev,
                incoming: desired_revision,
            });
        }

        // Build all new workers BEFORE touching active state (rollback-safe).
        let mut new_workers: Vec<(DestinationId, Arc<DestinationWorkerHandle>)> = Vec::new();
        let mut new_memory_diags: Vec<Arc<DestinationDiagnostics>> = Vec::new();
        let mut new_log_procs = Vec::new();
        let mut new_span_procs = Vec::new();

        if plan.enabled {
            for (dest_id, compiled_dest) in &plan.destinations {
                match &compiled_dest.kind {
                    CompiledDestinationKind::Memory { .. } => {
                        new_memory_diags.push(Arc::new(DestinationDiagnostics::new(
                            dest_id.clone(),
                            "memory",
                            None,
                            compiled_dest.signals,
                            compiled_dest.effective_interval,
                        )));
                    }
                    CompiledDestinationKind::Sqlite { .. } => {
                        new_memory_diags.push(Arc::new(DestinationDiagnostics::new(
                            dest_id.clone(),
                            "sqlite",
                            None,
                            compiled_dest.signals,
                            compiled_dest.effective_interval,
                        )));
                    }
                    CompiledDestinationKind::OtlpHttp {
                        config: otlp,
                        endpoint,
                        ..
                    } => {
                        let diag = Arc::new(DestinationDiagnostics::new(
                            dest_id.clone(),
                            "otlp_http",
                            Some(endpoint.sanitized_display.clone()),
                            compiled_dest.signals,
                            compiled_dest.effective_interval,
                        ));
                        match spawn_otlp_worker_with_reader(
                            diag,
                            otlp,
                            endpoint.clone(),
                            compiled_dest.effective_interval,
                            compiled_dest.signals,
                            compiled_dest.allowed_scopes.clone(),
                            self.inner.resource.clone(),
                            Some(self.inner.export_reader.clone()),
                        ) {
                            Ok(parts) => {
                                if let Some(lp) = parts.log_processor {
                                    new_log_procs.push(Arc::new(lp));
                                }
                                if let Some(sp) = parts.span_processor {
                                    new_span_procs.push(Arc::new(sp));
                                }
                                new_workers.push((dest_id.clone(), Arc::new(parts.handle)));
                            }
                            Err(err) => {
                                for (_, w) in new_workers {
                                    w.cancel_nonblocking();
                                }
                                return Err(err);
                            }
                        }
                    }
                }
            }
        }

        let plan_generation = plan.generation;
        let enabled = plan.enabled;
        let active_destinations = plan.destinations.len();
        let snapshot_enabled = plan.enabled && !plan.local_snapshot_scopes.is_empty();
        let snapshot_scopes = plan.local_snapshot_scopes.clone();
        let max_streams = plan.limits.max_streams;
        let drain_timeout = plan.limits.shutdown_deadline.min(Duration::from_secs(2));

        // Atomic swap of log/span routers, snapshot visibility, and active state.
        self.inner.log_router.replace(new_log_procs);
        self.inner.span_router.replace(new_span_procs);
        self.inner.local_snapshot.reconfigure(
            snapshot_enabled,
            snapshot_scopes,
            max_streams,
            plan_generation,
        );

        let old_workers = {
            let mut active = self.inner.active.write().map_err(|_| {
                TelemetryError::Storage("telemetry active state lock poisoned".to_owned())
            })?;
            let old = std::mem::replace(&mut active.workers, new_workers);
            active.memory_diags = new_memory_diags;
            active.plan = plan;
            active.applied_revision = desired_revision;
            old
        };

        // Drain superseded workers outside the lock.
        for (_, worker) in old_workers {
            let _ = worker.shutdown(drain_timeout).await;
        }

        Ok(ApplyPlanResult {
            applied_revision: desired_revision,
            plan_generation,
            active_destinations,
            enabled,
        })
    }

    /// Read a bounded, rate-limited cumulative local snapshot.
    ///
    /// Does not consume or reset any outbound exporter's cumulative reader.
    pub fn snapshot(&self) -> TelemetrySnapshot {
        self.inner.local_snapshot.snapshot()
    }

    /// Read sanitized telemetry self-diagnostics.
    ///
    /// Always available even when outbound collectors fail; never emits
    /// telemetry itself.
    pub fn status(&self) -> TelemetryStatus {
        let local_snapshot = self.inner.local_snapshot.status();

        let (enabled, plan_generation, destinations) = match self.inner.active.read() {
            Ok(active) => {
                let mut dests =
                    Vec::with_capacity(active.memory_diags.len() + active.workers.len());
                for diag in &active.memory_diags {
                    dests.push(diag.snapshot());
                }
                for (_, worker) in &active.workers {
                    dests.push(worker.diag.snapshot());
                }
                dests.sort_by(|a, b| a.id.cmp(&b.id));
                (active.plan.enabled, active.plan.generation, dests)
            }
            Err(_) => (false, 0, Vec::new()),
        };

        let shutdown_disposition = self.inner.shutdown_disposition.lock().ok().and_then(|g| *g);

        TelemetryStatus {
            enabled,
            plan_generation,
            local_snapshot,
            destinations,
            shutdown_disposition,
        }
    }

    /// Flush all active outbound destination workers within `deadline`.
    pub async fn flush(&self, deadline: Duration) -> bool {
        let (enabled, workers) = match self.inner.active.read() {
            Ok(active) => (active.plan.enabled, active.workers.clone()),
            Err(_) => return false,
        };
        if !enabled || workers.is_empty() {
            return true;
        }
        let mut all_ok = true;
        for (_, worker) in workers {
            if !worker.flush(deadline).await {
                all_ok = false;
            }
        }
        all_ok
    }

    /// Idempotent, bounded shutdown of all workers and SDK providers.
    pub async fn shutdown(&self, deadline: Duration) -> ShutdownDisposition {
        let (enabled, shutdown_limit, workers) = match self.inner.active.read() {
            Ok(active) => (
                active.plan.enabled,
                active.plan.limits.shutdown_deadline,
                active.workers.clone(),
            ),
            Err(_) => (false, Duration::from_secs(5), Vec::new()),
        };

        if !enabled {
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

        let bounded_deadline = deadline.min(shutdown_limit);
        let mut all_completed = true;
        for (_, worker) in workers {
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
