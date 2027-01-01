//! Tiered retrieval policy (`SC-01`) with progressive context disclosure:
//! - Default queries return ONLY `active` curated Memory records from `main`
//!   plus `<=7d` hot-window conversation details bounded by byte/token budgets.
//! - Cold raw archive (`>7d`) segments are NEVER fetched automatically by
//!   default retrieval; they are fetched strictly on explicit request or
//!   curated-record provenance drill-down via `catalog/shards.json`.
//! - Always distinguishes `absent` vs `pruned_or_unavailable` vs `filtered`,
//!   reusing `#5709` (`nession_coding_agent`) `ConversationRef`, `Coverage`,
//!   and `RetentionBoundary`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{DateTime, Datelike, Duration, Utc};
use nession_coding_agent::read_model::{Coverage, ProjectionFilter};
use nession_coding_agent::read_pagination::RetentionBoundary;
use nession_coding_agent::{Completeness, ConversationRef};
use serde::{Deserialize, Serialize};

use crate::adapter::{ManifestFilter, MemoryStorageAdapter, SegmentLocator};
use crate::error::MemoryError;
use crate::fts::{FtsSearchQuery, LocalMemoryFtsIndex};
use crate::identity::{CanonicalConversationIdentity, ConversationManifest, PruningGapMarker};
use crate::record::{MemoryRecord, MemoryStatus, RecordRange};
use crate::shard::ShardCatalog;
use crate::store::CuratedMemoryStore;

/// Default hot-window horizon (7 days).
pub const DEFAULT_HOT_WINDOW_DAYS: i64 = 7;

/// Default byte budget for hot-window conversation details returned in one query.
pub const DEFAULT_MAX_HOT_BYTES: usize = 256 * 1024;

/// Default estimated token budget for hot-window conversation details.
pub const DEFAULT_MAX_HOT_TOKENS: usize = 64_000;

/// Default maximum curated `active` Memory records returned in one query.
pub const DEFAULT_MAX_CURATED_RECORDS: usize = 50;

/// Progressive context disclosure bounds for [`TieredRetriever::retrieve_default`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TieredRetrievalPolicy {
    pub hot_window_days: i64,
    pub max_hot_bytes: usize,
    pub max_hot_tokens: usize,
    pub max_curated_records: usize,
}

impl Default for TieredRetrievalPolicy {
    fn default() -> Self {
        Self {
            hot_window_days: DEFAULT_HOT_WINDOW_DAYS,
            max_hot_bytes: DEFAULT_MAX_HOT_BYTES,
            max_hot_tokens: DEFAULT_MAX_HOT_TOKENS,
            max_curated_records: DEFAULT_MAX_CURATED_RECORDS,
        }
    }
}

impl TieredRetrievalPolicy {
    pub fn validate(&self) -> Result<(), MemoryError> {
        if self.hot_window_days < 0 {
            return Err(MemoryError::Validation(
                "hot_window_days must be >= 0".into(),
            ));
        }
        if self.max_curated_records == 0 {
            return Err(MemoryError::Validation(
                "max_curated_records must be >= 1".into(),
            ));
        }
        Ok(())
    }
}

/// Explicit distinction between available, absent, pruned/unavailable, and filtered data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ConversationCoverageState {
    Available,
    Absent {
        reason: String,
    },
    PrunedOrUnavailable {
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pruning_gap: Option<PruningGapMarker>,
    },
    Filtered {
        reason: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        applied_filters: Vec<ProjectionFilter>,
    },
}

/// One `<=7d` hot-window conversation detail slice included in a default query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotConversationItem {
    pub conversation_ref: ConversationRef,
    pub identity: CanonicalConversationIdentity,
    pub last_activity_at: DateTime<Utc>,
    pub coverage_state: ConversationCoverageState,
    pub coverage: Coverage,
    pub boundary: RetentionBoundary,
    pub bytes_returned: usize,
    pub estimated_tokens: usize,
    pub lines: Vec<String>,
}

/// Pointer to a `>7d` cold conversation omitted from default context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColdArchivePointer {
    pub conversation_ref: ConversationRef,
    pub identity: CanonicalConversationIdentity,
    pub last_activity_at: DateTime<Utc>,
    pub source_generation: u64,
    pub year: i32,
    pub month: u32,
    pub resolved_shard: Option<String>,
    pub coverage_state: ConversationCoverageState,
    pub coverage: Coverage,
    pub boundary: RetentionBoundary,
}

/// Explicit entry for an absent/empty conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbsentConversationItem {
    pub conversation_ref: ConversationRef,
    pub identity: CanonicalConversationIdentity,
    pub coverage_state: ConversationCoverageState,
    pub coverage: Coverage,
    pub boundary: RetentionBoundary,
}

/// Explicit entry for a pruned or unavailable conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrunedConversationItem {
    pub conversation_ref: ConversationRef,
    pub identity: CanonicalConversationIdentity,
    pub coverage_state: ConversationCoverageState,
    pub coverage: Coverage,
    pub boundary: RetentionBoundary,
}

/// Aggregate coverage accounting across a default retrieval response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetrievalCoverageSummary {
    pub hot_included: usize,
    pub hot_budget_truncated: usize,
    pub cold_filtered: usize,
    pub pruned_or_unavailable: usize,
    pub absent_or_empty: usize,
    pub aggregate_coverage: Coverage,
    pub aggregate_boundary: RetentionBoundary,
}

/// Request for default tiered retrieval (`SC-01`).
#[derive(Debug, Clone)]
pub struct DefaultRetrievalRequest {
    pub agent_id: String,
    pub now: DateTime<Utc>,
    pub policy: TieredRetrievalPolicy,
    pub query: Option<FtsSearchQuery>,
    pub manifest_filter: ManifestFilter,
    /// Optional explicit conversation identities to verify presence; any missing
    /// identity is reported explicitly under `absent_conversations`.
    pub requested_identities: Vec<CanonicalConversationIdentity>,
}

/// Output of [`TieredRetriever::retrieve_default`].
#[derive(Debug, Clone)]
pub struct DefaultRetrievalResponse {
    pub curated_records: Vec<MemoryRecord>,
    pub hot_conversations: Vec<HotConversationItem>,
    pub cold_archive_omitted: Vec<ColdArchivePointer>,
    pub absent_conversations: Vec<AbsentConversationItem>,
    pub pruned_conversations: Vec<PrunedConversationItem>,
    pub coverage_summary: RetrievalCoverageSummary,
    /// Diagnostic counter proving default retrieval fetched zero cold archive segments.
    pub cold_segments_fetched: usize,
}

/// Explicit authorization trigger for fetching a `>7d` cold raw archive segment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ColdFetchTrigger {
    ExplicitRequest {
        reason: String,
    },
    ProvenanceDrillDown {
        memory_id: String,
        provenance_index: usize,
    },
}

/// Request to fetch a cold raw archive segment on demand (`SC-01`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColdFetchRequest {
    pub trigger: ColdFetchTrigger,
    pub identity: CanonicalConversationIdentity,
    pub source_generation: u64,
    pub segment_seq: u32,
    pub year: i32,
    pub month: u32,
    pub preferred_shard: Option<String>,
    pub expected_sha256: Option<String>,
    pub record_range: Option<RecordRange>,
}

/// Result of an explicit cold archive fetch or provenance drill-down.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColdFetchResult {
    pub trigger: ColdFetchTrigger,
    pub conversation_ref: ConversationRef,
    pub identity: CanonicalConversationIdentity,
    pub resolved_shard: Option<String>,
    pub source_generation: u64,
    pub segment_seq: u32,
    pub verified_sha256: Option<String>,
    pub record_range: Option<RecordRange>,
    pub lines: Vec<String>,
    pub coverage_state: ConversationCoverageState,
    pub coverage: Coverage,
    pub boundary: RetentionBoundary,
}

/// Registry binding a hot-window adapter and `catalog/shards.json` cold shard adapters.
pub struct ShardAdapterRegistry {
    hot_adapter: Arc<dyn MemoryStorageAdapter>,
    shard_catalog: ShardCatalog,
    shard_adapters: BTreeMap<String, Arc<dyn MemoryStorageAdapter>>,
}

impl ShardAdapterRegistry {
    pub fn new(hot_adapter: Arc<dyn MemoryStorageAdapter>, shard_catalog: ShardCatalog) -> Self {
        Self {
            hot_adapter,
            shard_catalog,
            shard_adapters: BTreeMap::new(),
        }
    }

    pub fn register_shard_adapter(
        &mut self,
        shard_name: impl Into<String>,
        adapter: Arc<dyn MemoryStorageAdapter>,
    ) {
        self.shard_adapters.insert(shard_name.into(), adapter);
    }

    pub fn shard_catalog(&self) -> &ShardCatalog {
        &self.shard_catalog
    }

    pub fn hot_adapter(&self) -> &dyn MemoryStorageAdapter {
        self.hot_adapter.as_ref()
    }
}

/// Orchestrator enforcing tiered retrieval policy (`SC-01`).
pub struct TieredRetriever<'a> {
    store: &'a CuratedMemoryStore,
    fts: Option<&'a LocalMemoryFtsIndex>,
    registry: &'a ShardAdapterRegistry,
}

impl<'a> TieredRetriever<'a> {
    pub fn new(
        store: &'a CuratedMemoryStore,
        fts: Option<&'a LocalMemoryFtsIndex>,
        registry: &'a ShardAdapterRegistry,
    ) -> Self {
        Self {
            store,
            fts,
            registry,
        }
    }

    /// Execute default retrieval: returns ONLY `active` curated Memory records
    /// from `main` plus `<=7d` hot-window conversation details. Cold `>7d`
    /// archive segments are NEVER fetched here.
    pub async fn retrieve_default(
        &self,
        req: &DefaultRetrievalRequest,
    ) -> Result<DefaultRetrievalResponse, MemoryError> {
        req.policy.validate()?;

        let curated_records = self.select_active_curated_records(req)?;

        // Collect manifests (metadata only — zero cold get_segment calls).
        let mut manifest_map: BTreeMap<
            CanonicalConversationIdentity,
            (ConversationManifest, Option<String>),
        > = BTreeMap::new();

        for manifest in self
            .registry
            .hot_adapter
            .list_manifests(&req.manifest_filter)
            .await?
        {
            insert_latest_manifest(&mut manifest_map, manifest, None);
        }

        for (shard_name, adapter) in &self.registry.shard_adapters {
            for manifest in adapter.list_manifests(&req.manifest_filter).await? {
                insert_latest_manifest(&mut manifest_map, manifest, Some(shard_name.clone()));
            }
        }

        let cutoff = req.now - Duration::days(req.policy.hot_window_days);

        let mut manifests: Vec<(ConversationManifest, Option<String>)> =
            manifest_map.into_values().collect();
        manifests.sort_by(|(a, _), (b, _)| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.identity.cmp(&b.identity))
        });

        let mut seen_identities = BTreeSet::new();
        let mut hot_conversations = Vec::new();
        let mut cold_archive_omitted = Vec::new();
        let mut absent_conversations = Vec::new();
        let mut pruned_conversations = Vec::new();

        let mut remaining_bytes = req.policy.max_hot_bytes;
        let mut remaining_tokens = req.policy.max_hot_tokens;
        let mut hot_budget_truncated = 0usize;

        let mut aggregate_coverage = Coverage {
            source_completeness: Completeness::Complete,
            raw_records: 0,
            projected_records: 0,
            filtered_records: 0,
            unknown_records: 0,
            malformed_records: 0,
            unreadable_records: 0,
            partial_tail: false,
            applied_filters: Vec::new(),
        };
        let mut aggregate_boundary = RetentionBoundary::default();

        for (manifest, manifest_shard) in manifests {
            seen_identities.insert(manifest.identity.clone());
            let conv_ref = manifest.identity.to_conversation_ref(&req.agent_id);

            // 1. Absent / empty (0-step) conversation.
            if manifest.empty_no_transcript {
                let mut cov = manifest.coverage.clone();
                if cov.source_completeness == Completeness::Pending {
                    cov.source_completeness = Completeness::Unknown;
                }
                absent_conversations.push(AbsentConversationItem {
                    conversation_ref: conv_ref,
                    identity: manifest.identity,
                    coverage_state: ConversationCoverageState::Absent {
                        reason: "empty_no_transcript".into(),
                    },
                    coverage: cov,
                    boundary: manifest.boundary,
                });
                continue;
            }

            // 2. Pruned / unavailable conversation.
            if manifest.pruning_gap.is_some()
                || (manifest.segments.is_empty()
                    && manifest.coverage.source_completeness != Completeness::Complete)
            {
                aggregate_coverage.source_completeness = Completeness::Partial;
                let reason = if manifest.pruning_gap.is_some() {
                    "source_pruned_by_provider_retention"
                } else {
                    "segments_unavailable"
                };
                pruned_conversations.push(PrunedConversationItem {
                    conversation_ref: conv_ref,
                    identity: manifest.identity,
                    coverage_state: ConversationCoverageState::PrunedOrUnavailable {
                        reason: reason.into(),
                        pruning_gap: manifest.pruning_gap,
                    },
                    coverage: manifest.coverage,
                    boundary: manifest.boundary,
                });
                continue;
            }

            // 3. Cold archive (>7d): NEVER load raw segments automatically.
            if manifest.updated_at < cutoff {
                let resolved_shard = self
                    .registry
                    .shard_catalog
                    .resolve_shards_for_date(manifest.year, manifest.month)?
                    .first()
                    .map(|s| s.name.clone())
                    .or(manifest_shard);

                let mut cov = manifest.coverage.clone();
                cov.add_filter(ProjectionFilter::HistoryWindowCapped);
                cov.filtered_records = cov
                    .filtered_records
                    .saturating_add(manifest.watermark.retained_count);

                let mut boundary = manifest.boundary.clone();
                boundary.older_history_truncated = true;
                boundary.omitted_older_records = Some(manifest.watermark.retained_count);
                boundary.limit_reason = Some("cold_archive_older_than_hot_window".into());

                aggregate_coverage.add_filter(ProjectionFilter::HistoryWindowCapped);
                aggregate_coverage.filtered_records = aggregate_coverage
                    .filtered_records
                    .saturating_add(manifest.watermark.retained_count);
                aggregate_boundary.older_history_truncated = true;
                aggregate_boundary.omitted_older_records = Some(
                    aggregate_boundary
                        .omitted_older_records
                        .unwrap_or(0)
                        .saturating_add(manifest.watermark.retained_count),
                );
                if aggregate_boundary.limit_reason.is_none() {
                    aggregate_boundary.limit_reason =
                        Some("cold_archive_older_than_hot_window".into());
                }

                cold_archive_omitted.push(ColdArchivePointer {
                    conversation_ref: conv_ref,
                    identity: manifest.identity,
                    last_activity_at: manifest.updated_at,
                    source_generation: manifest.source_generation,
                    year: manifest.year,
                    month: manifest.month,
                    resolved_shard,
                    coverage_state: ConversationCoverageState::Filtered {
                        reason: "cold_archive_older_than_hot_window".into(),
                        applied_filters: vec![ProjectionFilter::HistoryWindowCapped],
                    },
                    coverage: cov,
                    boundary,
                });
                continue;
            }

            // 4. Hot window (<=7d): serve detailed context bounded by byte/token budgets.
            let mut lines = Vec::new();
            let mut bytes_used = 0usize;
            let mut tokens_used = 0usize;
            let mut budget_hit = false;
            let mut missing_hot_segment = false;
            let mut raw_seen = 0u64;

            for seg in &manifest.segments {
                let locator = SegmentLocator {
                    identity: manifest.identity.clone(),
                    source_generation: seg.source_generation,
                    segment_seq: seg.segment_seq,
                    year: manifest.year,
                    month: manifest.month,
                    expected_sha256: Some(seg.segment_sha256.clone()),
                };
                if manifest_shard.is_some()
                    && self
                        .registry
                        .hot_adapter
                        .head_segment(&locator)
                        .await?
                        .is_none()
                {
                    missing_hot_segment = true;
                    break;
                }
                let retrieved = match self.registry.hot_adapter.get_segment(&locator).await {
                    Ok(r) => r,
                    Err(_) => {
                        missing_hot_segment = true;
                        break;
                    }
                };
                let text = String::from_utf8(retrieved.logical_bytes).map_err(|_| {
                    MemoryError::Storage("hot conversation segment is not valid UTF-8".into())
                })?;
                for line in text.lines() {
                    raw_seen = raw_seen.saturating_add(1);
                    let line_bytes = line.len().saturating_add(1);
                    let line_tokens = estimate_tokens(line);
                    if line_bytes > remaining_bytes || line_tokens > remaining_tokens {
                        budget_hit = true;
                        break;
                    }
                    remaining_bytes -= line_bytes;
                    remaining_tokens -= line_tokens;
                    bytes_used = bytes_used.saturating_add(line_bytes);
                    tokens_used = tokens_used.saturating_add(line_tokens);
                    lines.push(line.to_string());
                }
                if budget_hit {
                    break;
                }
            }

            if missing_hot_segment && lines.is_empty() {
                aggregate_coverage.source_completeness = Completeness::Partial;
                pruned_conversations.push(PrunedConversationItem {
                    conversation_ref: conv_ref,
                    identity: manifest.identity,
                    coverage_state: ConversationCoverageState::PrunedOrUnavailable {
                        reason: "hot_segment_unavailable".into(),
                        pruning_gap: manifest.pruning_gap,
                    },
                    coverage: manifest.coverage,
                    boundary: manifest.boundary,
                });
                continue;
            }

            let mut cov = manifest.coverage.clone();
            cov.raw_records = cov.raw_records.max(raw_seen);
            cov.projected_records = u64::try_from(lines.len()).unwrap_or(u64::MAX);
            let mut boundary = manifest.boundary.clone();

            let coverage_state = if budget_hit {
                hot_budget_truncated += 1;
                cov.add_filter(ProjectionFilter::PayloadBounded);
                let omitted = manifest
                    .watermark
                    .retained_count
                    .saturating_sub(cov.projected_records);
                cov.filtered_records = cov.filtered_records.saturating_add(omitted);
                boundary.older_history_truncated = true;
                boundary.omitted_older_records = Some(omitted);
                boundary.limit_reason = Some("hot_budget_capped".into());

                aggregate_coverage.add_filter(ProjectionFilter::PayloadBounded);
                aggregate_coverage.filtered_records =
                    aggregate_coverage.filtered_records.saturating_add(omitted);
                aggregate_boundary.older_history_truncated = true;
                if aggregate_boundary.limit_reason.is_none() {
                    aggregate_boundary.limit_reason = Some("hot_budget_capped".into());
                }

                ConversationCoverageState::Filtered {
                    reason: "hot_budget_capped".into(),
                    applied_filters: vec![ProjectionFilter::PayloadBounded],
                }
            } else {
                ConversationCoverageState::Available
            };

            aggregate_coverage.raw_records = aggregate_coverage
                .raw_records
                .saturating_add(cov.raw_records);
            aggregate_coverage.projected_records = aggregate_coverage
                .projected_records
                .saturating_add(cov.projected_records);

            hot_conversations.push(HotConversationItem {
                conversation_ref: conv_ref,
                identity: manifest.identity,
                last_activity_at: manifest.updated_at,
                coverage_state,
                coverage: cov,
                boundary,
                bytes_returned: bytes_used,
                estimated_tokens: tokens_used,
                lines,
            });
        }

        // Explicitly surface any caller-requested identities that are completely absent.
        for req_id in &req.requested_identities {
            if !seen_identities.contains(req_id) {
                absent_conversations.push(AbsentConversationItem {
                    conversation_ref: req_id.to_conversation_ref(&req.agent_id),
                    identity: req_id.clone(),
                    coverage_state: ConversationCoverageState::Absent {
                        reason: "conversation_not_found".into(),
                    },
                    coverage: Coverage::unknown_empty(),
                    boundary: RetentionBoundary::default(),
                });
            }
        }

        let coverage_summary = RetrievalCoverageSummary {
            hot_included: hot_conversations.len(),
            hot_budget_truncated,
            cold_filtered: cold_archive_omitted.len(),
            pruned_or_unavailable: pruned_conversations.len(),
            absent_or_empty: absent_conversations.len(),
            aggregate_coverage,
            aggregate_boundary,
        };

        Ok(DefaultRetrievalResponse {
            curated_records,
            hot_conversations,
            cold_archive_omitted,
            absent_conversations,
            pruned_conversations,
            coverage_summary,
            cold_segments_fetched: 0,
        })
    }

    /// Explicitly fetch a cold raw archive segment via `catalog/shards.json`.
    pub async fn fetch_cold_segment(
        &self,
        agent_id: &str,
        req: &ColdFetchRequest,
    ) -> Result<ColdFetchResult, MemoryError> {
        if let ColdFetchTrigger::ExplicitRequest { ref reason } = req.trigger {
            if reason.trim().is_empty() {
                return Err(MemoryError::Validation(
                    "explicit cold archive fetch requires a non-empty reason".into(),
                ));
            }
        }
        if let Some(range) = req.record_range {
            range.validate()?;
        }

        let candidate_shards: Vec<String> = match req.preferred_shard {
            Some(ref name) => {
                if self
                    .registry
                    .shard_catalog
                    .resolve_shard_by_name(name)
                    .is_none()
                {
                    return Err(MemoryError::NotFound(format!(
                        "preferred shard '{name}' is not listed in catalog/shards.json"
                    )));
                }
                vec![name.clone()]
            }
            None => self
                .registry
                .shard_catalog
                .resolve_shards_for_date(req.year, req.month)?
                .into_iter()
                .map(|s| s.name.clone())
                .collect(),
        };

        let locator = SegmentLocator {
            identity: req.identity.clone(),
            source_generation: req.source_generation,
            segment_seq: req.segment_seq,
            year: req.year,
            month: req.month,
            expected_sha256: req.expected_sha256.clone(),
        };

        let conv_ref = req.identity.to_conversation_ref(agent_id);
        let manifest_filter = ManifestFilter {
            provider_id: Some(req.identity.provider_id.clone()),
            storage_scope_id: Some(req.identity.storage_scope_id.clone()),
            conversation_id: Some(req.identity.conversation_id.clone()),
        };

        let mut observed_pruning_gap: Option<PruningGapMarker> = None;

        for shard_name in &candidate_shards {
            let Some(adapter) = self.registry.shard_adapters.get(shard_name) else {
                continue;
            };
            if let Some(head) = adapter.head_segment(&locator).await? {
                if let Some(ref expected) = req.expected_sha256 {
                    if head.logical_sha256 != *expected {
                        return Err(MemoryError::Validation(format!(
                            "cold segment SHA-256 mismatch in shard '{shard_name}'"
                        )));
                    }
                }
                let retrieved = adapter.get_segment(&locator).await?;
                if let Some(ref expected) = req.expected_sha256 {
                    if retrieved.logical_sha256 != *expected {
                        return Err(MemoryError::Validation(format!(
                            "cold segment payload SHA-256 mismatch in shard '{shard_name}'"
                        )));
                    }
                }
                let text = String::from_utf8(retrieved.logical_bytes).map_err(|_| {
                    MemoryError::Storage("cold archive segment is not valid UTF-8".into())
                })?;
                let all_lines: Vec<&str> = text.lines().collect();
                let raw_count = u64::try_from(all_lines.len()).unwrap_or(u64::MAX);

                let (selected_lines, filtered, boundary) = match req.record_range {
                    Some(range) => {
                        let start_idx = usize::try_from(range.start_line.saturating_sub(1))
                            .unwrap_or(usize::MAX);
                        let end_idx = usize::try_from(range.end_line)
                            .unwrap_or(all_lines.len())
                            .min(all_lines.len());
                        let slice = all_lines.get(start_idx..end_idx).unwrap_or(&[]);
                        let projected = u64::try_from(slice.len()).unwrap_or(u64::MAX);
                        let older_truncated = start_idx > 0;
                        let newer_truncated = end_idx < all_lines.len();
                        let boundary = RetentionBoundary {
                            older_history_truncated: older_truncated,
                            newer_history_truncated: newer_truncated,
                            omitted_older_records: older_truncated
                                .then_some(u64::try_from(start_idx).unwrap_or(u64::MAX)),
                            limit_reason: (older_truncated || newer_truncated)
                                .then(|| "provenance_record_range_slice".to_string()),
                        };
                        (
                            slice.iter().map(|s| (*s).to_string()).collect::<Vec<_>>(),
                            raw_count.saturating_sub(projected),
                            boundary,
                        )
                    }
                    None => (
                        all_lines.into_iter().map(str::to_string).collect(),
                        0,
                        RetentionBoundary::default(),
                    ),
                };

                let mut cov = Coverage {
                    source_completeness: Completeness::Complete,
                    raw_records: raw_count,
                    projected_records: u64::try_from(selected_lines.len()).unwrap_or(u64::MAX),
                    filtered_records: filtered,
                    unknown_records: 0,
                    malformed_records: 0,
                    unreadable_records: 0,
                    partial_tail: false,
                    applied_filters: Vec::new(),
                };
                let state = if filtered > 0 {
                    cov.add_filter(ProjectionFilter::PayloadBounded);
                    ConversationCoverageState::Filtered {
                        reason: "provenance_record_range_slice".into(),
                        applied_filters: vec![ProjectionFilter::PayloadBounded],
                    }
                } else {
                    ConversationCoverageState::Available
                };

                return Ok(ColdFetchResult {
                    trigger: req.trigger.clone(),
                    conversation_ref: conv_ref,
                    identity: req.identity.clone(),
                    resolved_shard: Some(shard_name.clone()),
                    source_generation: req.source_generation,
                    segment_seq: req.segment_seq,
                    verified_sha256: Some(retrieved.logical_sha256),
                    record_range: req.record_range,
                    lines: selected_lines,
                    coverage_state: state,
                    coverage: cov,
                    boundary,
                });
            }

            if observed_pruning_gap.is_none() {
                for manifest in adapter.list_manifests(&manifest_filter).await? {
                    if let Some(gap) = manifest.pruning_gap {
                        observed_pruning_gap = Some(gap);
                        break;
                    }
                }
            }
        }

        if let Some(gap) = observed_pruning_gap {
            return Ok(ColdFetchResult {
                trigger: req.trigger.clone(),
                conversation_ref: conv_ref,
                identity: req.identity.clone(),
                resolved_shard: candidate_shards.first().cloned(),
                source_generation: req.source_generation,
                segment_seq: req.segment_seq,
                verified_sha256: None,
                record_range: req.record_range,
                lines: Vec::new(),
                coverage_state: ConversationCoverageState::PrunedOrUnavailable {
                    reason: "source_pruned_by_provider_retention".into(),
                    pruning_gap: Some(gap),
                },
                coverage: Coverage {
                    source_completeness: Completeness::Partial,
                    ..Coverage::unknown_empty()
                },
                boundary: RetentionBoundary::default(),
            });
        }

        Ok(ColdFetchResult {
            trigger: req.trigger.clone(),
            conversation_ref: conv_ref,
            identity: req.identity.clone(),
            resolved_shard: candidate_shards.first().cloned(),
            source_generation: req.source_generation,
            segment_seq: req.segment_seq,
            verified_sha256: None,
            record_range: req.record_range,
            lines: Vec::new(),
            coverage_state: ConversationCoverageState::Absent {
                reason: "cold_segment_not_found".into(),
            },
            coverage: Coverage::unknown_empty(),
            boundary: RetentionBoundary::default(),
        })
    }

    /// Drill down from a curated Memory record's `provenance[provenance_index]`
    /// entry to fetch the exact anchored P0 segment slice from the resolved shard.
    pub async fn drill_down_provenance(
        &self,
        agent_id: &str,
        record: &MemoryRecord,
        provenance_index: usize,
    ) -> Result<ColdFetchResult, MemoryError> {
        let prov = record.provenance.get(provenance_index).ok_or_else(|| {
            MemoryError::NotFound(format!(
                "provenance index {provenance_index} out of bounds for memory_id '{}'",
                record.memory_id
            ))
        })?;
        prov.validate()?;

        let (year, month) = match (prov.year, prov.month) {
            (Some(y), Some(m)) => (y, m),
            _ => self
                .locate_manifest_year_month(&prov.conversation_identity)
                .await?
                .unwrap_or_else(|| (prov.extracted_at.year(), prov.extracted_at.month())),
        };

        let req = ColdFetchRequest {
            trigger: ColdFetchTrigger::ProvenanceDrillDown {
                memory_id: record.memory_id.clone(),
                provenance_index,
            },
            identity: prov.conversation_identity.clone(),
            source_generation: prov.source_generation,
            segment_seq: prov.segment_seq,
            year,
            month,
            preferred_shard: prov.shard_name.clone(),
            expected_sha256: Some(prov.source_sha256.clone()),
            record_range: Some(prov.record_range),
        };
        self.fetch_cold_segment(agent_id, &req).await
    }

    fn select_active_curated_records(
        &self,
        req: &DefaultRetrievalRequest,
    ) -> Result<Vec<MemoryRecord>, MemoryError> {
        let all_active = self.store.list_active_records()?;
        let active_by_id: BTreeMap<String, MemoryRecord> = all_active
            .into_iter()
            .map(|r| (r.memory_id.clone(), r))
            .collect();

        let mut selected = if let (Some(ref query), Some(fts)) = (&req.query, self.fts) {
            let mut active_query = query.clone();
            active_query.statuses = vec![MemoryStatus::Active];
            if active_query.limit == 0 || active_query.limit > req.policy.max_curated_records {
                active_query.limit = req.policy.max_curated_records;
            }
            let hits = fts.search(&active_query)?;
            let mut ordered = Vec::with_capacity(hits.len());
            for hit in hits {
                if let Some(rec) = active_by_id.get(&hit.memory_id) {
                    ordered.push(rec.clone());
                }
            }
            ordered
        } else {
            let mut list: Vec<MemoryRecord> = active_by_id.into_values().collect();
            if let Some(ref query) = req.query {
                list.retain(|rec| {
                    (query.kinds.is_empty() || query.kinds.contains(&rec.kind))
                        && (query.scopes.is_empty() || query.scopes.contains(&rec.scope))
                        && (query.project_id.is_none() || rec.project_id == query.project_id)
                        && query
                            .updated_after
                            .is_none_or(|after| rec.updated_at >= after)
                        && query
                            .updated_before
                            .is_none_or(|before| rec.updated_at <= before)
                });
            }
            list.sort_by(|a, b| {
                b.updated_at
                    .cmp(&a.updated_at)
                    .then_with(|| a.memory_id.cmp(&b.memory_id))
            });
            list
        };

        selected.truncate(req.policy.max_curated_records);
        Ok(selected)
    }

    async fn locate_manifest_year_month(
        &self,
        identity: &CanonicalConversationIdentity,
    ) -> Result<Option<(i32, u32)>, MemoryError> {
        let filter = ManifestFilter {
            provider_id: Some(identity.provider_id.clone()),
            storage_scope_id: Some(identity.storage_scope_id.clone()),
            conversation_id: Some(identity.conversation_id.clone()),
        };
        if let Some(m) = self
            .registry
            .hot_adapter
            .list_manifests(&filter)
            .await?
            .into_iter()
            .next()
        {
            return Ok(Some((m.year, m.month)));
        }
        for adapter in self.registry.shard_adapters.values() {
            if let Some(m) = adapter.list_manifests(&filter).await?.into_iter().next() {
                return Ok(Some((m.year, m.month)));
            }
        }
        Ok(None)
    }
}

fn insert_latest_manifest(
    map: &mut BTreeMap<CanonicalConversationIdentity, (ConversationManifest, Option<String>)>,
    manifest: ConversationManifest,
    shard_name: Option<String>,
) {
    let key = manifest.identity.clone();
    match map.get(&key) {
        Some((existing, _)) if existing.updated_at > manifest.updated_at => {}
        Some((existing, _))
            if existing.updated_at == manifest.updated_at
                && existing.source_generation >= manifest.source_generation => {}
        _ => {
            map.insert(key, (manifest, shard_name));
        }
    }
}

fn estimate_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4).max(1)
}
