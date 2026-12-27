//! Native cumulative `ManualReader` wrapper and bounded, rate-limited local
//! snapshot reader.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime};

use opentelemetry_sdk::error::{OTelSdkError, OTelSdkResult};
use opentelemetry_sdk::metrics::data::{AggregatedMetrics, MetricData, ResourceMetrics};
use opentelemetry_sdk::metrics::reader::MetricReader;
use opentelemetry_sdk::metrics::{
    InstrumentKind as SdkInstrumentKind, ManualReader, Pipeline, Temporality,
};
use serde::{Deserialize, Serialize};

use crate::diagnostics::{LocalSnapshotStatus, SnapshotQuality};

/// Cloneable `Arc`-backed handle around OpenTelemetry's native [`ManualReader`].
///
/// Each `SharedManualReader` owns its own independent SDK [`Pipeline`] inside
/// the process's single `SdkMeterProvider`, so collecting from one reader never
/// resets or consumes another reader's cumulative state.
#[derive(Debug, Clone)]
pub(crate) struct SharedManualReader(Arc<ManualReader>);

impl SharedManualReader {
    pub(crate) fn cumulative() -> Self {
        Self(Arc::new(
            ManualReader::builder()
                .with_temporality(Temporality::Cumulative)
                .build(),
        ))
    }

    pub(crate) fn collect_metrics(&self) -> Result<ResourceMetrics, OTelSdkError> {
        let mut rm = ResourceMetrics::default();
        self.0.collect(&mut rm)?;
        Ok(rm)
    }
}

impl MetricReader for SharedManualReader {
    fn register_pipeline(&self, pipeline: Weak<Pipeline>) {
        self.0.register_pipeline(pipeline);
    }

    fn collect(&self, rm: &mut ResourceMetrics) -> OTelSdkResult {
        self.0.collect(rm)
    }

    fn force_flush(&self) -> OTelSdkResult {
        self.0.force_flush()
    }

    fn shutdown_with_timeout(&self, timeout: Duration) -> OTelSdkResult {
        self.0.shutdown_with_timeout(timeout)
    }

    fn temporality(&self, kind: SdkInstrumentKind) -> Temporality {
        self.0.temporality(kind)
    }
}

/// One scalar cumulative/gauge data point in a local [`TelemetrySnapshot`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnapshotScalarPoint {
    pub attributes: Vec<(String, String)>,
    pub value: f64,
}

/// One histogram data point in a local [`TelemetrySnapshot`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnapshotHistogramPoint {
    pub attributes: Vec<(String, String)>,
    pub count: u64,
    pub sum: f64,
    pub bounds: Vec<f64>,
    pub bucket_counts: Vec<u64>,
}

/// Aggregated data shape captured in a local [`TelemetrySnapshot`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SnapshotMetricData {
    Sum {
        is_monotonic: bool,
        start_time: Option<SystemTime>,
        time: Option<SystemTime>,
        points: Vec<SnapshotScalarPoint>,
    },
    Gauge {
        start_time: Option<SystemTime>,
        time: Option<SystemTime>,
        points: Vec<SnapshotScalarPoint>,
    },
    Histogram {
        start_time: Option<SystemTime>,
        time: Option<SystemTime>,
        points: Vec<SnapshotHistogramPoint>,
    },
}

/// One metric series in a local [`TelemetrySnapshot`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnapshotMetric {
    pub scope: String,
    pub scope_version: Option<String>,
    pub name: String,
    pub unit: String,
    pub data: SnapshotMetricData,
}

/// Bounded latest cumulative snapshot (not history), with explicit generation,
/// age, and data-quality classification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TelemetrySnapshot {
    pub generation: u64,
    pub collected_at: Option<SystemTime>,
    pub age: Duration,
    pub quality: SnapshotQuality,
    pub metrics: Vec<SnapshotMetric>,
    pub truncated: bool,
}

impl TelemetrySnapshot {
    pub fn disabled(generation: u64) -> Self {
        Self {
            generation,
            collected_at: None,
            age: Duration::ZERO,
            quality: SnapshotQuality::Disabled,
            metrics: Vec::new(),
            truncated: false,
        }
    }
}

#[derive(Debug, Clone)]
struct CachedSnapshot {
    captured_instant: Instant,
    snapshot: TelemetrySnapshot,
}

/// Bounded, rate-limited local cumulative snapshot reader with dynamically
/// swappable active scope filter (never resets the underlying `ManualReader`).
#[derive(Debug)]
pub(crate) struct LocalSnapshotReader {
    reader: SharedManualReader,
    state: Mutex<LocalSnapshotState>,
    min_interval: Duration,
    cache: Mutex<Option<CachedSnapshot>>,
}

#[derive(Debug, Clone)]
struct LocalSnapshotState {
    enabled: bool,
    allowed_scopes: BTreeSet<String>,
    max_streams: usize,
    generation: u64,
}

impl LocalSnapshotReader {
    pub(crate) fn new(
        reader: SharedManualReader,
        enabled: bool,
        allowed_scopes: BTreeSet<String>,
        max_streams: usize,
        min_interval: Duration,
        generation: u64,
    ) -> Self {
        Self {
            reader,
            state: Mutex::new(LocalSnapshotState {
                enabled,
                allowed_scopes,
                max_streams,
                generation,
            }),
            min_interval,
            cache: Mutex::new(None),
        }
    }

    /// Update active snapshot visibility and generation atomically WITHOUT
    /// resetting cumulative counters/histograms in the underlying reader.
    pub(crate) fn reconfigure(
        &self,
        enabled: bool,
        allowed_scopes: BTreeSet<String>,
        max_streams: usize,
        generation: u64,
    ) {
        if let Ok(mut state) = self.state.lock() {
            state.enabled = enabled;
            state.allowed_scopes = allowed_scopes;
            state.max_streams = max_streams;
            state.generation = generation;
        }
        // Invalidate short coalescing cache so the caller observes the updated
        // visibility immediately while underlying cumulative state persists.
        if let Ok(mut cache) = self.cache.lock() {
            *cache = None;
        }
    }

    /// Collect or return a rate-limited cached cumulative snapshot.
    pub(crate) fn snapshot(&self) -> TelemetrySnapshot {
        let state = match self.state.lock() {
            Ok(g) => g.clone(),
            Err(_) => {
                return TelemetrySnapshot {
                    generation: 0,
                    collected_at: None,
                    age: Duration::ZERO,
                    quality: SnapshotQuality::Stale,
                    metrics: Vec::new(),
                    truncated: false,
                };
            }
        };
        if !state.enabled || state.allowed_scopes.is_empty() {
            return TelemetrySnapshot::disabled(state.generation);
        }

        let now = Instant::now();
        if let Ok(guard) = self.cache.lock() {
            if let Some(cached) = guard.as_ref() {
                if now.duration_since(cached.captured_instant) < self.min_interval {
                    let mut out = cached.snapshot.clone();
                    out.age = now.duration_since(cached.captured_instant);
                    return out;
                }
            }
        }

        let collected_at = SystemTime::now();
        let rm = match self.reader.collect_metrics() {
            Ok(rm) => rm,
            Err(_) => {
                // Reader shut down or unavailable: return stale cache if present,
                // otherwise Stale/NoData.
                if let Ok(guard) = self.cache.lock() {
                    if let Some(cached) = guard.as_ref() {
                        let mut out = cached.snapshot.clone();
                        out.age = now.duration_since(cached.captured_instant);
                        out.quality = SnapshotQuality::Stale;
                        return out;
                    }
                }
                return TelemetrySnapshot {
                    generation: state.generation,
                    collected_at: None,
                    age: Duration::ZERO,
                    quality: SnapshotQuality::Stale,
                    metrics: Vec::new(),
                    truncated: false,
                };
            }
        };

        let mut metrics = Vec::new();
        let mut truncated = false;

        for sm in rm.scope_metrics() {
            let scope_name = sm.scope().name();
            if !state.allowed_scopes.contains(scope_name) {
                continue;
            }
            let scope_version = sm.scope().version().map(str::to_owned);
            for metric in sm.metrics() {
                if metrics.len() >= state.max_streams {
                    truncated = true;
                    break;
                }
                if let Some(data) = convert_metric_data(metric.data()) {
                    metrics.push(SnapshotMetric {
                        scope: scope_name.to_owned(),
                        scope_version: scope_version.clone(),
                        name: metric.name().to_owned(),
                        unit: metric.unit().to_owned(),
                        data,
                    });
                }
            }
            if truncated {
                break;
            }
        }

        let quality = if metrics.is_empty() {
            SnapshotQuality::NoData
        } else {
            SnapshotQuality::Available
        };

        let snapshot = TelemetrySnapshot {
            generation: state.generation,
            collected_at: Some(collected_at),
            age: Duration::ZERO,
            quality,
            metrics,
            truncated,
        };

        if let Ok(mut guard) = self.cache.lock() {
            *guard = Some(CachedSnapshot {
                captured_instant: now,
                snapshot: snapshot.clone(),
            });
        }

        snapshot
    }

    /// Return current snapshot diagnostics without forcing a new collection.
    pub(crate) fn status(&self) -> LocalSnapshotStatus {
        let enabled = self
            .state
            .lock()
            .map(|s| s.enabled && !s.allowed_scopes.is_empty())
            .unwrap_or(false);
        if !enabled {
            return LocalSnapshotStatus {
                enabled: false,
                quality: SnapshotQuality::Disabled,
                age: None,
                last_collected_at: None,
                stream_count: 0,
            };
        }
        if let Ok(guard) = self.cache.lock() {
            if let Some(cached) = guard.as_ref() {
                return LocalSnapshotStatus {
                    enabled: true,
                    quality: cached.snapshot.quality,
                    age: Some(Instant::now().duration_since(cached.captured_instant)),
                    last_collected_at: cached.snapshot.collected_at,
                    stream_count: cached.snapshot.metrics.len(),
                };
            }
        }
        LocalSnapshotStatus {
            enabled: true,
            quality: SnapshotQuality::NoData,
            age: None,
            last_collected_at: None,
            stream_count: 0,
        }
    }
}

fn convert_attrs<'a>(
    attrs: impl Iterator<Item = &'a opentelemetry::KeyValue>,
) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = attrs
        .map(|kv| (kv.key.as_str().to_owned(), kv.value.as_str().into_owned()))
        .collect();
    out.sort();
    out
}

fn convert_metric_data(data: &AggregatedMetrics) -> Option<SnapshotMetricData> {
    match data {
        AggregatedMetrics::U64(md) => match md {
            MetricData::Sum(sum) => Some(SnapshotMetricData::Sum {
                is_monotonic: sum.is_monotonic(),
                start_time: Some(sum.start_time()),
                time: Some(sum.time()),
                points: sum
                    .data_points()
                    .map(|dp| SnapshotScalarPoint {
                        attributes: convert_attrs(dp.attributes()),
                        value: dp.value() as f64,
                    })
                    .collect(),
            }),
            MetricData::Gauge(gauge) => Some(SnapshotMetricData::Gauge {
                start_time: gauge.start_time(),
                time: Some(gauge.time()),
                points: gauge
                    .data_points()
                    .map(|dp| SnapshotScalarPoint {
                        attributes: convert_attrs(dp.attributes()),
                        value: dp.value() as f64,
                    })
                    .collect(),
            }),
            MetricData::Histogram(hist) => Some(SnapshotMetricData::Histogram {
                start_time: Some(hist.start_time()),
                time: Some(hist.time()),
                points: hist
                    .data_points()
                    .map(|dp| SnapshotHistogramPoint {
                        attributes: convert_attrs(dp.attributes()),
                        count: dp.count(),
                        sum: dp.sum() as f64,
                        bounds: dp.bounds().collect(),
                        bucket_counts: dp.bucket_counts().collect(),
                    })
                    .collect(),
            }),
            MetricData::ExponentialHistogram(_) => None,
        },
        AggregatedMetrics::I64(md) => match md {
            MetricData::Sum(sum) => Some(SnapshotMetricData::Sum {
                is_monotonic: sum.is_monotonic(),
                start_time: Some(sum.start_time()),
                time: Some(sum.time()),
                points: sum
                    .data_points()
                    .map(|dp| SnapshotScalarPoint {
                        attributes: convert_attrs(dp.attributes()),
                        value: dp.value() as f64,
                    })
                    .collect(),
            }),
            MetricData::Gauge(gauge) => Some(SnapshotMetricData::Gauge {
                start_time: gauge.start_time(),
                time: Some(gauge.time()),
                points: gauge
                    .data_points()
                    .map(|dp| SnapshotScalarPoint {
                        attributes: convert_attrs(dp.attributes()),
                        value: dp.value() as f64,
                    })
                    .collect(),
            }),
            MetricData::Histogram(_) | MetricData::ExponentialHistogram(_) => None,
        },
        AggregatedMetrics::F64(md) => match md {
            MetricData::Sum(sum) => Some(SnapshotMetricData::Sum {
                is_monotonic: sum.is_monotonic(),
                start_time: Some(sum.start_time()),
                time: Some(sum.time()),
                points: sum
                    .data_points()
                    .map(|dp| SnapshotScalarPoint {
                        attributes: convert_attrs(dp.attributes()),
                        value: dp.value(),
                    })
                    .collect(),
            }),
            MetricData::Gauge(gauge) => Some(SnapshotMetricData::Gauge {
                start_time: gauge.start_time(),
                time: Some(gauge.time()),
                points: gauge
                    .data_points()
                    .map(|dp| SnapshotScalarPoint {
                        attributes: convert_attrs(dp.attributes()),
                        value: dp.value(),
                    })
                    .collect(),
            }),
            MetricData::Histogram(hist) => Some(SnapshotMetricData::Histogram {
                start_time: Some(hist.start_time()),
                time: Some(hist.time()),
                points: hist
                    .data_points()
                    .map(|dp| SnapshotHistogramPoint {
                        attributes: convert_attrs(dp.attributes()),
                        count: dp.count(),
                        sum: dp.sum(),
                        bounds: dp.bounds().collect(),
                        bucket_counts: dp.bucket_counts().collect(),
                    })
                    .collect(),
            }),
            MetricData::ExponentialHistogram(_) => None,
        },
    }
}
