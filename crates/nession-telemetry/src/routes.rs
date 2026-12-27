//! Static immutable Class/Policy/Destination route compiler and sanitized
//! route-plan preview.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::config::{
    CanonicalEndpoint, DeliveryMode, DestinationConfig, DestinationId, DestinationKind,
    MetricTemporality, OtlpHttpConfig, SdkLimits, TelemetryConfig,
};
use crate::error::TelemetryError;
use crate::identity::{ClassSet, InstrumentDecl, ScopeSpec, SignalSet, TelemetryClass};

static NEXT_PLAN_GENERATION: AtomicU64 = AtomicU64::new(1);

const MIN_INTERVAL: Duration = Duration::from_millis(10);
const MAX_INTERVAL: Duration = Duration::from_secs(3_600);
const MAX_MEMORY_ENTRIES: usize = 10_000;

/// Sanitized route preview for one compiled destination.
///
/// Contains only IDs, canonical scope names, intervals, signals, sanitized
/// endpoints (never userinfo/query/auth), and deterministic merge reasons.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DestinationRoutePreview {
    pub destination_id: DestinationId,
    pub kind: String,
    pub sanitized_endpoint: Option<String>,
    pub effective_interval: Duration,
    #[serde(default)]
    pub effective_delivery: DeliveryMode,
    pub signals: SignalSet,
    pub scopes: Vec<String>,
    pub classes: Vec<String>,
    pub reason: String,
}

/// Effective binding source preview for one built-in class on a node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassBindingPreview {
    pub class_id: String,
    pub policy_id: String,
    pub policy_name: String,
    pub source: String,
    pub enabled: bool,
    pub delivery: DeliveryMode,
    pub interval_ms: u64,
    pub destinations: Vec<String>,
}

/// Sanitized route preview for one registered scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeRoutePreview {
    pub scope: String,
    pub version: String,
    pub classes: Vec<String>,
    pub local_snapshot: bool,
    pub destinations: Vec<DestinationId>,
    pub active: bool,
}

/// Sanitized, credential-free inspection view of a [`CompiledPlan`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutePlanPreview {
    pub generation: u64,
    pub enabled: bool,
    pub scopes: Vec<ScopeRoutePreview>,
    pub destinations: Vec<DestinationRoutePreview>,
    pub local_snapshot_scopes: Vec<String>,
    #[serde(default)]
    pub bindings: Vec<ClassBindingPreview>,
    #[serde(default)]
    pub conflicts: Vec<String>,
}

/// Compiled destination target after class union, deduplication, and shortest
/// compatible period selection.
#[derive(Debug, Clone)]
pub enum CompiledDestinationKind {
    Memory {
        max_entries: usize,
    },
    OtlpHttp {
        config: Box<OtlpHttpConfig>,
        endpoint: CanonicalEndpoint,
        #[allow(dead_code)]
        durable_spool: bool,
    },
    Sqlite {
        config: crate::model::SqliteDestinationConfig,
    },
}

/// One compiled, deduplicated destination route.
#[derive(Debug, Clone)]
pub struct CompiledDestination {
    pub id: DestinationId,
    pub kind: CompiledDestinationKind,
    pub effective_interval: Duration,
    pub effective_delivery: DeliveryMode,
    pub signals: SignalSet,
    pub allowed_scopes: BTreeSet<String>,
    pub contributing_classes: BTreeSet<TelemetryClass>,
}

/// One compiled instrumentation scope.
#[derive(Debug, Clone)]
pub struct CompiledScope {
    pub spec: ScopeSpec,
    pub active: bool,
    pub local_snapshot: bool,
    pub destinations: BTreeSet<DestinationId>,
}

/// Immutable validated routing plan produced at bootstrap before any side effects.
#[derive(Debug, Clone)]
pub struct CompiledPlan {
    pub generation: u64,
    pub enabled: bool,
    pub limits: SdkLimits,
    pub scopes: BTreeMap<String, CompiledScope>,
    pub destinations: BTreeMap<DestinationId, CompiledDestination>,
    pub local_snapshot_scopes: BTreeSet<String>,
    pub preview: RoutePlanPreview,
}

impl CompiledPlan {
    /// Compile and validate a complete static routing plan from immutable
    /// configuration and registered scopes.
    pub fn compile(config: &TelemetryConfig, scopes: &[ScopeSpec]) -> Result<Self, TelemetryError> {
        config.limits.validate()?;

        if scopes.len() > config.limits.max_scopes {
            return Err(TelemetryError::LimitExceeded {
                limit: "max_scopes",
                actual: scopes.len(),
                max: config.limits.max_scopes,
            });
        }
        if config.destinations.len() > config.limits.max_destinations {
            return Err(TelemetryError::LimitExceeded {
                limit: "max_destinations",
                actual: config.destinations.len(),
                max: config.limits.max_destinations,
            });
        }

        // 1. Validate scopes and detect conflicting scope or instrument metadata.
        let mut validated_scopes: BTreeMap<String, ScopeSpec> = BTreeMap::new();
        let mut total_declared_streams = 0usize;
        for spec in scopes {
            spec.validate()?;
            total_declared_streams = total_declared_streams.saturating_add(spec.instruments.len());
            if let Some(existing) = validated_scopes.get(&spec.name) {
                if existing.version != spec.version
                    || existing.classes != spec.classes
                    || existing.signals != spec.signals
                {
                    return Err(TelemetryError::ConflictingScopeIdentity {
                        name: spec.name.clone(),
                        reason: "duplicate scope registration with differing version, classes, or signals".to_owned(),
                    });
                }
                check_instrument_conflicts(&spec.name, &existing.instruments, &spec.instruments)?;
                return Err(TelemetryError::ConflictingScopeIdentity {
                    name: spec.name.clone(),
                    reason: "duplicate scope registration is not allowed".to_owned(),
                });
            }
            validated_scopes.insert(spec.name.clone(), spec.clone());
        }

        if total_declared_streams > config.limits.max_streams {
            return Err(TelemetryError::LimitExceeded {
                limit: "max_streams",
                actual: total_declared_streams,
                max: config.limits.max_streams,
            });
        }

        let generation = NEXT_PLAN_GENERATION.fetch_add(1, Ordering::Relaxed);

        // 2. Validate destinations (security, endpoint canonicalization, alias/loop detection).
        let validated_destinations = validate_destinations(&config.destinations)?;

        // 3. Validate policies (delivery mode, temporality, interval, destination refs).
        validate_policies(config, &validated_destinations)?;

        // 4. Disabled global config -> no active collection or export, zero routes.
        if !config.enabled {
            let mut compiled_scopes = BTreeMap::new();
            let mut scope_previews = Vec::with_capacity(validated_scopes.len());
            for (name, spec) in validated_scopes {
                scope_previews.push(ScopeRoutePreview {
                    scope: name.clone(),
                    version: spec.version.clone(),
                    classes: spec.classes.iter().map(|c| c.as_str().to_owned()).collect(),
                    local_snapshot: false,
                    destinations: Vec::new(),
                    active: false,
                });
                compiled_scopes.insert(
                    name,
                    CompiledScope {
                        spec,
                        active: false,
                        local_snapshot: false,
                        destinations: BTreeSet::new(),
                    },
                );
            }
            let preview = RoutePlanPreview {
                generation,
                enabled: false,
                scopes: scope_previews,
                destinations: Vec::new(),
                local_snapshot_scopes: Vec::new(),
                bindings: Vec::new(),
                conflicts: Vec::new(),
            };
            return Ok(Self {
                generation,
                enabled: false,
                limits: config.limits.clone(),
                scopes: compiled_scopes,
                destinations: BTreeMap::new(),
                local_snapshot_scopes: BTreeSet::new(),
                preview,
            });
        }

        // 5. Resolve complete ClassSet per scope: ignore disabled memberships,
        //    union remaining destinations, dedupe by destination/canonical sink,
        //    and choose shortest compatible period.
        let mut compiled_scopes: BTreeMap<String, CompiledScope> = BTreeMap::new();
        let mut compiled_destinations: BTreeMap<DestinationId, CompiledDestination> =
            BTreeMap::new();
        let mut local_snapshot_scopes: BTreeSet<String> = BTreeSet::new();
        let mut total_route_edges = 0usize;

        for (scope_name, spec) in validated_scopes {
            let mut scope_destinations: BTreeSet<DestinationId> = BTreeSet::new();
            let mut scope_local_snapshot = false;
            let mut any_enabled_class = false;

            for class in spec.classes.iter() {
                let Some(policy) = config.policies.get(class) else {
                    return Err(TelemetryError::UnknownClass {
                        scope: scope_name,
                        class: class.to_string(),
                    });
                };

                if !policy.enabled {
                    continue;
                }
                any_enabled_class = true;

                if policy.local_snapshot {
                    scope_local_snapshot = true;
                }

                // Deduplicate repeated destination IDs within one policy.
                let unique_dests: BTreeSet<&DestinationId> = policy.destinations.iter().collect();
                for dest_id in unique_dests {
                    let Some(vdest) = validated_destinations.get(dest_id) else {
                        return Err(TelemetryError::UnknownDestination {
                            class: class.to_string(),
                            destination: dest_id.to_string(),
                        });
                    };

                    let requested_signals = spec.signals.intersection(policy.signals);
                    if requested_signals.is_empty() {
                        continue;
                    }

                    // Verify destination supports every requested signal; never silently downgrade.
                    match vdest {
                        ValidatedDestination::Memory { max_entries } => {
                            scope_local_snapshot = true;
                            scope_destinations.insert(dest_id.clone());
                            let entry = compiled_destinations
                                .entry(dest_id.clone())
                                .or_insert_with(|| CompiledDestination {
                                    id: dest_id.clone(),
                                    kind: CompiledDestinationKind::Memory {
                                        max_entries: *max_entries,
                                    },
                                    effective_interval: policy.interval,
                                    effective_delivery: DeliveryMode::BestEffort,
                                    signals: SignalSet::EMPTY,
                                    allowed_scopes: BTreeSet::new(),
                                    contributing_classes: BTreeSet::new(),
                                });
                            if policy.interval < entry.effective_interval {
                                entry.effective_interval = policy.interval;
                            }
                            entry.signals = entry.signals.union(requested_signals);
                            entry.allowed_scopes.insert(scope_name.clone());
                            entry.contributing_classes.insert(class.clone());
                        }
                        ValidatedDestination::OtlpHttp {
                            config: otlp,
                            endpoint,
                        } => {
                            for sig in requested_signals.signals() {
                                if !otlp.signals.contains(sig) {
                                    return Err(TelemetryError::UnsupportedSignal {
                                        scope: scope_name,
                                        destination: dest_id.to_string(),
                                        signal: sig.as_str().to_owned(),
                                    });
                                }
                            }
                            scope_destinations.insert(dest_id.clone());
                            let entry = compiled_destinations
                                .entry(dest_id.clone())
                                .or_insert_with(|| CompiledDestination {
                                    id: dest_id.clone(),
                                    kind: CompiledDestinationKind::OtlpHttp {
                                        config: otlp.clone(),
                                        endpoint: endpoint.clone(),
                                        durable_spool: false,
                                    },
                                    effective_interval: policy.interval,
                                    effective_delivery: DeliveryMode::BestEffort,
                                    signals: SignalSet::EMPTY,
                                    allowed_scopes: BTreeSet::new(),
                                    contributing_classes: BTreeSet::new(),
                                });
                            if policy.interval < entry.effective_interval {
                                entry.effective_interval = policy.interval;
                            }
                            entry.signals = entry.signals.union(requested_signals);
                            entry.allowed_scopes.insert(scope_name.clone());
                            entry.contributing_classes.insert(class.clone());
                        }
                    }
                }
            }

            if scope_local_snapshot {
                local_snapshot_scopes.insert(scope_name.clone());
            }

            let active =
                any_enabled_class && (scope_local_snapshot || !scope_destinations.is_empty());
            total_route_edges = total_route_edges.saturating_add(scope_destinations.len());
            if total_route_edges > config.limits.max_routes {
                return Err(TelemetryError::LimitExceeded {
                    limit: "max_routes",
                    actual: total_route_edges,
                    max: config.limits.max_routes,
                });
            }

            compiled_scopes.insert(
                scope_name,
                CompiledScope {
                    spec,
                    active,
                    local_snapshot: scope_local_snapshot,
                    destinations: scope_destinations,
                },
            );
        }

        // Build sanitized RoutePlanPreview (never contains credentials or raw URLs).
        let scope_previews = compiled_scopes
            .values()
            .map(|cs| ScopeRoutePreview {
                scope: cs.spec.name.clone(),
                version: cs.spec.version.clone(),
                classes: cs
                    .spec
                    .classes
                    .iter()
                    .map(|c| c.as_str().to_owned())
                    .collect(),
                local_snapshot: cs.local_snapshot,
                destinations: cs.destinations.iter().cloned().collect(),
                active: cs.active,
            })
            .collect();

        let destination_previews = compiled_destinations
            .values()
            .map(|cd| {
                let (kind, sanitized_endpoint) = match &cd.kind {
                    CompiledDestinationKind::Memory { .. } => ("memory", None),
                    CompiledDestinationKind::OtlpHttp { endpoint, .. } => {
                        ("otlp_http", Some(endpoint.sanitized_display.clone()))
                    }
                    CompiledDestinationKind::Sqlite { .. } => ("sqlite", None),
                };
                let classes: Vec<String> = cd
                    .contributing_classes
                    .iter()
                    .map(|c| c.as_str().to_owned())
                    .collect();
                let reason = format!(
                    "deduped across classes [{}] with shortest compatible interval {}ms ({})",
                    classes.join(","),
                    cd.effective_interval.as_millis(),
                    cd.effective_delivery.as_str()
                );
                DestinationRoutePreview {
                    destination_id: cd.id.clone(),
                    kind: kind.to_owned(),
                    sanitized_endpoint,
                    effective_interval: cd.effective_interval,
                    effective_delivery: cd.effective_delivery,
                    signals: cd.signals,
                    scopes: cd.allowed_scopes.iter().cloned().collect(),
                    classes,
                    reason,
                }
            })
            .collect();

        let preview = RoutePlanPreview {
            generation,
            enabled: true,
            scopes: scope_previews,
            destinations: destination_previews,
            local_snapshot_scopes: local_snapshot_scopes.iter().cloned().collect(),
            bindings: Vec::new(),
            conflicts: Vec::new(),
        };

        Ok(Self {
            generation,
            enabled: true,
            limits: config.limits.clone(),
            scopes: compiled_scopes,
            destinations: compiled_destinations,
            local_snapshot_scopes,
            preview,
        })
    }

    /// Returns `true` if any active outbound OTLP HTTP destination exists.
    pub fn has_otlp_destinations(&self) -> bool {
        self.destinations
            .values()
            .any(|d| matches!(d.kind, CompiledDestinationKind::OtlpHttp { .. }))
    }

    /// Compile a dynamic routing plan for one node from a versioned
    /// [`crate::model::TelemetryConfigDocument`], enforcing single effective
    /// Policy per built-in Class, multi-Class union + dedup, shortest compatible
    /// period, durable capability merging, scope-filter conflict rejection,
    /// SSRF/loop security, and explicit binding provenance.
    pub fn compile_for_node(
        doc: &crate::model::TelemetryConfigDocument,
        node_id: &str,
        scopes: &[ScopeSpec],
        self_endpoints: &[String],
    ) -> Result<Self, TelemetryError> {
        crate::model::validate_document(doc, self_endpoints)?;

        if scopes.len() > doc.limits.max_scopes {
            return Err(TelemetryError::LimitExceeded {
                limit: "max_scopes",
                actual: scopes.len(),
                max: doc.limits.max_scopes,
            });
        }

        let mut validated_scopes: BTreeMap<String, ScopeSpec> = BTreeMap::new();
        let mut total_streams = 0usize;
        for spec in scopes {
            spec.validate()?;
            for c in spec.classes.iter() {
                if !crate::model::is_builtin_class(c) {
                    return Err(TelemetryError::UnknownClass {
                        scope: spec.name.clone(),
                        class: c.to_string(),
                    });
                }
            }
            total_streams = total_streams.saturating_add(spec.instruments.len());
            if let Some(existing) = validated_scopes.get(&spec.name) {
                check_instrument_conflicts(&spec.name, &existing.instruments, &spec.instruments)?;
                return Err(TelemetryError::ConflictingScopeIdentity {
                    name: spec.name.clone(),
                    reason: "duplicate scope registration is not allowed".to_owned(),
                });
            }
            validated_scopes.insert(spec.name.clone(), spec.clone());
        }
        if total_streams > doc.limits.max_streams {
            return Err(TelemetryError::LimitExceeded {
                limit: "max_streams",
                actual: total_streams,
                max: doc.limits.max_streams,
            });
        }

        let generation = NEXT_PLAN_GENERATION.fetch_add(1, Ordering::Relaxed);
        let node_ov = doc.node_overrides.get(node_id);

        // Resolve effective per-class binding provenance.
        let mut effective_policies: BTreeMap<
            TelemetryClass,
            (&crate::model::NamedPolicy, &'static str),
        > = BTreeMap::new();
        let mut binding_previews = Vec::new();
        for class in [TelemetryClass::runtime(), TelemetryClass::business()] {
            let (pid, source) = crate::model::resolve_effective_policy_id(doc, node_id, &class)
                .ok_or_else(|| TelemetryError::InvalidPolicy {
                    class: class.to_string(),
                    reason: "missing effective policy binding".to_owned(),
                })?;
            let policy = doc
                .policies
                .get(&pid)
                .ok_or_else(|| TelemetryError::UnknownPolicy(pid.to_string()))?;
            let resolved_dests: Vec<String> = policy
                .destinations
                .iter()
                .map(|d| {
                    node_ov
                        .and_then(|ov| ov.destination_overrides.get(d))
                        .unwrap_or(d)
                        .to_string()
                })
                .collect();
            binding_previews.push(ClassBindingPreview {
                class_id: class.to_string(),
                policy_id: policy.id.to_string(),
                policy_name: policy.name.clone(),
                source: source.to_owned(),
                enabled: doc.enabled && policy.enabled,
                delivery: policy.delivery,
                interval_ms: u64::try_from(policy.interval.as_millis()).unwrap_or(u64::MAX),
                destinations: resolved_dests,
            });
            effective_policies.insert(class, (policy, source));
        }

        if !doc.enabled {
            let mut compiled_scopes = BTreeMap::new();
            let mut scope_previews = Vec::new();
            for (name, spec) in validated_scopes {
                scope_previews.push(ScopeRoutePreview {
                    scope: name.clone(),
                    version: spec.version.clone(),
                    classes: spec.classes.iter().map(|c| c.as_str().to_owned()).collect(),
                    local_snapshot: false,
                    destinations: Vec::new(),
                    active: false,
                });
                compiled_scopes.insert(
                    name,
                    CompiledScope {
                        spec,
                        active: false,
                        local_snapshot: false,
                        destinations: BTreeSet::new(),
                    },
                );
            }
            return Ok(Self {
                generation,
                enabled: false,
                limits: doc.limits.clone(),
                scopes: compiled_scopes,
                destinations: BTreeMap::new(),
                local_snapshot_scopes: BTreeSet::new(),
                preview: RoutePlanPreview {
                    generation,
                    enabled: false,
                    scopes: scope_previews,
                    destinations: Vec::new(),
                    local_snapshot_scopes: Vec::new(),
                    bindings: binding_previews,
                    conflicts: Vec::new(),
                },
            });
        }

        let mut compiled_scopes: BTreeMap<String, CompiledScope> = BTreeMap::new();
        let mut compiled_destinations: BTreeMap<DestinationId, CompiledDestination> =
            BTreeMap::new();
        let mut dest_filters: BTreeMap<DestinationId, Option<BTreeSet<String>>> = BTreeMap::new();
        let mut local_snapshot_scopes: BTreeSet<String> = BTreeSet::new();
        let mut total_route_edges = 0usize;

        let self_canonical: BTreeSet<String> = self_endpoints
            .iter()
            .filter_map(|raw| {
                let u = url::Url::parse(raw).ok()?;
                let host = u.host_str()?.trim_start_matches('[').trim_end_matches(']');
                let port = u
                    .port_or_known_default()
                    .unwrap_or(if u.scheme() == "https" { 443 } else { 80 });
                let norm_host = if host.eq_ignore_ascii_case("localhost") {
                    "127.0.0.1".to_owned()
                } else {
                    host.to_ascii_lowercase()
                };
                let path = u.path().trim_end_matches('/');
                Some(if path.is_empty() || path == "/" {
                    format!("{}://{norm_host}:{port}", u.scheme())
                } else {
                    format!("{}://{norm_host}:{port}{path}", u.scheme())
                })
            })
            .collect();

        for (scope_name, spec) in validated_scopes {
            let mut scope_destinations = BTreeSet::new();
            let mut scope_local_snapshot = false;
            let mut any_enabled_class = false;

            for class in spec.classes.iter() {
                let (policy, _) =
                    effective_policies
                        .get(class)
                        .ok_or_else(|| TelemetryError::UnknownClass {
                            scope: scope_name.clone(),
                            class: class.to_string(),
                        })?;
                if !policy.enabled {
                    continue;
                }
                if let Some(filter) = policy.normalized_scope_filter() {
                    if !filter.contains(&scope_name) {
                        continue;
                    }
                }
                any_enabled_class = true;
                if policy.local_snapshot {
                    scope_local_snapshot = true;
                }

                let unique_dests: BTreeSet<DestinationId> = policy
                    .destinations
                    .iter()
                    .map(|d| {
                        node_ov
                            .and_then(|ov| ov.destination_overrides.get(d))
                            .unwrap_or(d)
                            .clone()
                    })
                    .collect();

                for dest_id in unique_dests {
                    let dest_spec = doc.destinations.get(&dest_id).ok_or_else(|| {
                        TelemetryError::UnknownDestination {
                            class: class.to_string(),
                            destination: dest_id.to_string(),
                        }
                    })?;

                    // Reject conflicting scope_filter declarations targeting the same destination.
                    let policy_filter = policy.normalized_scope_filter();
                    if let Some(prev_filter) = dest_filters.get(&dest_id) {
                        if prev_filter != &policy_filter {
                            return Err(TelemetryError::IncompatibleRouteMerge {
                                destination: dest_id.to_string(),
                                reason: format!(
                                    "conflicting scope_filter declarations targeting destination '{dest_id}'"
                                ),
                            });
                        }
                    } else {
                        dest_filters.insert(dest_id.clone(), policy_filter);
                    }

                    let requested_signals = spec.signals.intersection(policy.signals);
                    if requested_signals.is_empty() {
                        continue;
                    }

                    if policy.delivery == DeliveryMode::Durable && !dest_spec.supports_durable() {
                        return Err(TelemetryError::IncompatibleRouteMerge {
                            destination: dest_id.to_string(),
                            reason: format!(
                                "policy '{}' requests durable delivery, unsupported by destination '{dest_id}'",
                                policy.id
                            ),
                        });
                    }

                    for sig in requested_signals.signals() {
                        if !dest_spec.supports_signal(sig) {
                            return Err(TelemetryError::UnsupportedSignal {
                                scope: scope_name.clone(),
                                destination: dest_id.to_string(),
                                signal: sig.as_str().to_owned(),
                            });
                        }
                    }

                    let compiled_kind = match &dest_spec.kind {
                        crate::model::DestinationSpecKind::Memory { max_entries } => {
                            scope_local_snapshot = true;
                            CompiledDestinationKind::Memory {
                                max_entries: *max_entries,
                            }
                        }
                        crate::model::DestinationSpecKind::Sqlite(sql) => {
                            CompiledDestinationKind::Sqlite {
                                config: sql.clone(),
                            }
                        }
                        crate::model::DestinationSpecKind::OtlpHttp(otlp) => {
                            let canonical = crate::model::validate_destination_security(
                                &dest_id,
                                otlp,
                                &self_canonical,
                            )?;
                            CompiledDestinationKind::OtlpHttp {
                                config: Box::new(otlp.to_otlp_http_config(None)),
                                endpoint: canonical,
                                durable_spool: otlp.durable_spool,
                            }
                        }
                    };

                    scope_destinations.insert(dest_id.clone());
                    let entry = compiled_destinations
                        .entry(dest_id.clone())
                        .or_insert_with(|| CompiledDestination {
                            id: dest_id.clone(),
                            kind: compiled_kind,
                            effective_interval: policy.interval,
                            effective_delivery: policy.delivery,
                            signals: SignalSet::EMPTY,
                            allowed_scopes: BTreeSet::new(),
                            contributing_classes: BTreeSet::new(),
                        });

                    if policy.interval < entry.effective_interval {
                        entry.effective_interval = policy.interval;
                    }
                    if policy.delivery == DeliveryMode::Durable {
                        entry.effective_delivery = DeliveryMode::Durable;
                    }
                    entry.signals = entry.signals.union(requested_signals);
                    entry.allowed_scopes.insert(scope_name.clone());
                    entry.contributing_classes.insert(class.clone());
                }
            }

            if scope_local_snapshot {
                local_snapshot_scopes.insert(scope_name.clone());
            }
            let active =
                any_enabled_class && (scope_local_snapshot || !scope_destinations.is_empty());
            total_route_edges = total_route_edges.saturating_add(scope_destinations.len());
            if total_route_edges > doc.limits.max_routes {
                return Err(TelemetryError::LimitExceeded {
                    limit: "max_routes",
                    actual: total_route_edges,
                    max: doc.limits.max_routes,
                });
            }

            compiled_scopes.insert(
                scope_name,
                CompiledScope {
                    spec,
                    active,
                    local_snapshot: scope_local_snapshot,
                    destinations: scope_destinations,
                },
            );
        }

        let scope_previews = compiled_scopes
            .values()
            .map(|cs| ScopeRoutePreview {
                scope: cs.spec.name.clone(),
                version: cs.spec.version.clone(),
                classes: cs
                    .spec
                    .classes
                    .iter()
                    .map(|c| c.as_str().to_owned())
                    .collect(),
                local_snapshot: cs.local_snapshot,
                destinations: cs.destinations.iter().cloned().collect(),
                active: cs.active,
            })
            .collect();

        let destination_previews = compiled_destinations
            .values()
            .map(|cd| {
                let (kind, sanitized_endpoint) = match &cd.kind {
                    CompiledDestinationKind::Memory { .. } => ("memory", None),
                    CompiledDestinationKind::Sqlite { .. } => ("sqlite", None),
                    CompiledDestinationKind::OtlpHttp { endpoint, .. } => {
                        ("otlp_http", Some(endpoint.sanitized_display.clone()))
                    }
                };
                let classes: Vec<String> = cd
                    .contributing_classes
                    .iter()
                    .map(|c| c.as_str().to_owned())
                    .collect();
                let reason = format!(
                    "deduped across classes [{}] with shortest compatible interval {}ms ({})",
                    classes.join(","),
                    cd.effective_interval.as_millis(),
                    cd.effective_delivery.as_str()
                );
                DestinationRoutePreview {
                    destination_id: cd.id.clone(),
                    kind: kind.to_owned(),
                    sanitized_endpoint,
                    effective_interval: cd.effective_interval,
                    effective_delivery: cd.effective_delivery,
                    signals: cd.signals,
                    scopes: cd.allowed_scopes.iter().cloned().collect(),
                    classes,
                    reason,
                }
            })
            .collect();

        let local_snapshot_scope_list: Vec<String> =
            local_snapshot_scopes.iter().cloned().collect();

        Ok(Self {
            generation,
            enabled: true,
            limits: doc.limits.clone(),
            scopes: compiled_scopes,
            destinations: compiled_destinations,
            local_snapshot_scopes,
            preview: RoutePlanPreview {
                generation,
                enabled: true,
                scopes: scope_previews,
                destinations: destination_previews,
                local_snapshot_scopes: local_snapshot_scope_list,
                bindings: binding_previews,
                conflicts: Vec::new(),
            },
        })
    }
}

enum ValidatedDestination {
    Memory {
        max_entries: usize,
    },
    OtlpHttp {
        config: Box<OtlpHttpConfig>,
        endpoint: CanonicalEndpoint,
    },
}

fn validate_destinations(
    destinations: &BTreeMap<DestinationId, DestinationConfig>,
) -> Result<BTreeMap<DestinationId, ValidatedDestination>, TelemetryError> {
    let mut validated = BTreeMap::new();
    let mut canonical_otlp_owners: BTreeMap<String, DestinationId> = BTreeMap::new();

    for (map_id, dest) in destinations {
        if map_id != &dest.id {
            return Err(TelemetryError::InvalidDestination {
                id: map_id.to_string(),
                reason: format!(
                    "map key '{map_id}' does not match destination id '{}'",
                    dest.id
                ),
            });
        }
        match &dest.kind {
            DestinationKind::Memory { max_entries } => {
                if *max_entries == 0 || *max_entries > MAX_MEMORY_ENTRIES {
                    return Err(TelemetryError::InvalidDestination {
                        id: dest.id.to_string(),
                        reason: format!(
                            "memory max_entries must be within 1..={MAX_MEMORY_ENTRIES}"
                        ),
                    });
                }
                validated.insert(
                    dest.id.clone(),
                    ValidatedDestination::Memory {
                        max_entries: *max_entries,
                    },
                );
            }
            DestinationKind::OtlpHttp(otlp) => {
                let canonical = otlp.validate(&dest.id)?;
                // Reject unspecified wildcard bind addresses (0.0.0.0 / ::) as local loop/misconfig.
                if canonical.canonical_base.contains("://0.0.0.0:")
                    || canonical.canonical_base.contains("://[::]:")
                {
                    return Err(TelemetryError::RouteLoopDetected {
                        destination: dest.id.to_string(),
                        reason: "unspecified bind address (0.0.0.0 / ::) is not a valid outbound destination".to_owned(),
                    });
                }
                if let Some(first) =
                    canonical_otlp_owners.insert(canonical.canonical_base.clone(), dest.id.clone())
                {
                    return Err(TelemetryError::EndpointAliasConflict {
                        canonical_endpoint: canonical.sanitized_display,
                        first: first.to_string(),
                        second: dest.id.to_string(),
                        reason:
                            "distinct destination IDs resolve to the same canonical OTLP endpoint"
                                .to_owned(),
                    });
                }
                validated.insert(
                    dest.id.clone(),
                    ValidatedDestination::OtlpHttp {
                        config: Box::new(otlp.clone()),
                        endpoint: canonical,
                    },
                );
            }
        }
    }
    Ok(validated)
}

fn validate_policies(
    config: &TelemetryConfig,
    destinations: &BTreeMap<DestinationId, ValidatedDestination>,
) -> Result<(), TelemetryError> {
    for (class, policy) in &config.policies {
        if policy.name.is_empty()
            || policy.name.len() > 64
            || policy.name.chars().any(char::is_control)
        {
            return Err(TelemetryError::InvalidPolicy {
                class: class.to_string(),
                reason: "policy name must be non-empty printable text within 64 chars".to_owned(),
            });
        }
        if policy.delivery == DeliveryMode::Durable {
            return Err(TelemetryError::UnsupportedDeliveryMode {
                class: class.to_string(),
                mode: policy.delivery.as_str().to_owned(),
            });
        }
        if policy.temporality != MetricTemporality::Cumulative {
            return Err(TelemetryError::IncompatibleRouteMerge {
                destination: policy.name.clone(),
                reason: format!(
                    "policy '{}' requests unsupported temporality '{}'; SDK V1 supports cumulative only",
                    policy.name,
                    policy.temporality.as_str()
                ),
            });
        }
        if policy.interval < MIN_INTERVAL || policy.interval > MAX_INTERVAL {
            return Err(TelemetryError::InvalidPolicy {
                class: class.to_string(),
                reason: "policy interval must be within 10ms..=3600s".to_owned(),
            });
        }
        for dest_id in &policy.destinations {
            if !destinations.contains_key(dest_id) {
                return Err(TelemetryError::UnknownDestination {
                    class: class.to_string(),
                    destination: dest_id.to_string(),
                });
            }
        }
    }
    Ok(())
}

fn check_instrument_conflicts(
    scope_name: &str,
    first: &[InstrumentDecl],
    second: &[InstrumentDecl],
) -> Result<(), TelemetryError> {
    for a in first {
        for b in second {
            if a.name == b.name && (a.kind != b.kind || a.unit != b.unit) {
                return Err(TelemetryError::ConflictingInstrument {
                    scope: scope_name.to_owned(),
                    instrument: a.name.clone(),
                    reason: format!(
                        "conflicting kind/unit: {:?}/{:?} vs {:?}/{:?}",
                        a.kind, a.unit, b.kind, b.unit
                    ),
                });
            }
        }
    }
    Ok(())
}

/// Helper to build a [`ClassSet`] cleanly in callers/tests.
pub fn class_set(
    classes: impl IntoIterator<Item = TelemetryClass>,
) -> Result<ClassSet, TelemetryError> {
    ClassSet::new(classes)
}
