//! End-to-end Memory P0 incremental sync coordinator (`SC-01..SC-06`).
//!
//! Orchestrates:
//! 1. Opt-in gate (`config.enabled == false` returns `Disabled` immediately).
//! 2. Hourly batch cadence (`batch_interval_secs`) skipping no-op cycles.
//! 3. Attribution exclusion checks (excluding `/tmp`, `~/.nession`, `$HOME`,
//!    and non-allowlisted repos).
//! 4. SQLite WAL checkpoint delta classification (initial/unchanged/append/rewrite).
//! 5. Immutable `<=16 MiB` segmentation + fail-closed secret redaction.
//! 6. Idempotent per-segment upload + immediate confirmation checkpointing
//!    (resume after mid-upload failure never re-uploads confirmed sealed segments).
//! 7. Single batch flush (`flush_batch`) + rolling shard budget evaluation.

use std::sync::Arc;

use chrono::{DateTime, Datelike, Utc};
use nession_coding_agent::read_model::Coverage;
use nession_coding_agent::read_pagination::{RetentionBoundary, SnapshotWatermark};
use nession_coding_agent::Completeness;

use crate::adapter::{
    BatchFlushReceipt, MemoryStorageAdapter, PutManifestRequest, PutOutcome, PutSegmentRequest,
};
use crate::checkpoint::{
    classify_source_delta, CheckpointRecord, CheckpointStatus, CheckpointStore,
    SealedSegmentRecord, SourceDelta,
};
use crate::config::MemorySyncConfig;
use crate::discovery::{DiscoveredSource, DiscoveryStatus};
use crate::error::MemoryError;
use crate::identity::{
    sha256_hex, ConversationManifest, LosslessPolicySnapshot, SealedSegmentMeta,
};
use crate::redaction::RedactionGate;
use crate::segmenter::{
    complete_newline_prefix, read_logical_bytes, seal_delta_segments, SealOptions,
};
use crate::shard::{ShardCatalog, ShardDecision};

/// Outcome of batch cadence evaluation for a sync cycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchOutcome {
    Disabled,
    IntervalNotElapsed,
    SkippedNoOp,
    Flushed(BatchFlushReceipt),
}

/// Summary of one failed source inside a sync cycle (never embeds secret bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncErrorSummary {
    pub conversation_id: String,
    pub reason: String,
}

/// Counters emitted by one sync cycle.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncCycleStats {
    pub considered: usize,
    pub excluded_by_policy: usize,
    pub unchanged: usize,
    pub rewritten_generations: usize,
    pub empty_no_transcript: usize,
    pub pruning_gaps: usize,
    pub segments_created: usize,
    pub segments_deduplicated: usize,
    pub segments_skipped_resumed: usize,
    pub manifests_written: usize,
    pub redactions_applied: usize,
    pub blocked_redaction: usize,
    pub errors: Vec<SyncErrorSummary>,
}

/// Full report returned by [`MemorySyncCoordinator::run_cycle`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncCycleReport {
    pub batch_outcome: BatchOutcome,
    pub stats: SyncCycleStats,
    pub shard_decision: Option<ShardDecision>,
}

/// Inputs for one sync cycle.
pub struct SyncCycleRequest {
    pub sources: Vec<DiscoveredSource>,
    pub now: DateTime<Utc>,
    pub force_immediate: bool,
    pub last_batch_at: Option<DateTime<Utc>>,
    pub commit_message: String,
}

/// Coordinator executing incremental sync cycles against any [`MemoryStorageAdapter`].
pub struct MemorySyncCoordinator {
    config: MemorySyncConfig,
    redaction_gate: RedactionGate,
    adapter: Arc<dyn MemoryStorageAdapter>,
}

impl MemorySyncCoordinator {
    pub fn new(
        config: MemorySyncConfig,
        redaction_gate: RedactionGate,
        adapter: Arc<dyn MemoryStorageAdapter>,
    ) -> Self {
        Self {
            config,
            redaction_gate,
            adapter,
        }
    }

    pub fn config(&self) -> &MemorySyncConfig {
        &self.config
    }

    pub async fn run_cycle(
        &self,
        checkpoints: &CheckpointStore,
        shard_catalog: Option<&mut ShardCatalog>,
        req: SyncCycleRequest,
    ) -> Result<SyncCycleReport, MemoryError> {
        let mut stats = SyncCycleStats::default();
        if !self.config.enabled {
            return Ok(SyncCycleReport {
                batch_outcome: BatchOutcome::Disabled,
                stats,
                shard_decision: None,
            });
        }

        if !req.force_immediate {
            if let Some(last) = req.last_batch_at {
                let elapsed = req.now.signed_duration_since(last).num_seconds();
                let min_interval =
                    i64::try_from(self.config.batch_interval_secs).unwrap_or(i64::MAX);
                if elapsed < min_interval {
                    return Ok(SyncCycleReport {
                        batch_outcome: BatchOutcome::IntervalNotElapsed,
                        stats,
                        shard_decision: None,
                    });
                }
            }
        }

        let mut dirty_bytes_estimate = 0u64;
        let mut has_pending_writes = false;

        for source in req.sources {
            stats.considered += 1;
            if !source.attribution.is_allowed() {
                stats.excluded_by_policy += 1;
                continue;
            }

            let year = source.last_activity_at.year();
            let month = source.last_activity_at.month();

            match &source.status {
                DiscoveryStatus::PruningGap(marker) => {
                    stats.pruning_gaps += 1;
                    let existing = checkpoints.get(&source.identity)?;
                    if existing
                        .as_ref()
                        .is_some_and(|cp| cp.status == CheckpointStatus::PruningGap)
                    {
                        stats.unchanged += 1;
                        continue;
                    }
                    let generation = existing.map_or(1, |cp| cp.source_generation);
                    let manifest = ConversationManifest {
                        schema_version: 1,
                        identity: source.identity.clone(),
                        agent_id: self.config.agent_id.clone(),
                        source_generation: generation,
                        year,
                        month,
                        lineage: source.lineage.clone(),
                        segments: Vec::new(),
                        pruning_gap: Some(marker.clone()),
                        coverage: Coverage::unknown_empty(),
                        watermark: SnapshotWatermark {
                            retained_count: 0,
                            retained_start_order: 0,
                            retained_end_order: 0,
                            source_bytes: 0,
                            snapshot_digest: sha256_hex(b""),
                        },
                        boundary: RetentionBoundary::default(),
                        lossless_policy: LosslessPolicySnapshot {
                            strip_telemetry: self.config.strip_telemetry,
                            strip_encrypted_content: self.config.strip_encrypted_content,
                        },
                        empty_no_transcript: true,
                        updated_at: req.now,
                    };
                    self.adapter
                        .put_manifest(PutManifestRequest { manifest })
                        .await?;
                    checkpoints.upsert(&CheckpointRecord {
                        identity: source.identity.clone(),
                        source_generation: generation,
                        byte_offset: 0,
                        prefix_sha256: sha256_hex(b""),
                        line_count: 0,
                        last_activity_at: source.last_activity_at,
                        last_segment_seq: 0,
                        last_segment_sha256: None,
                        status: CheckpointStatus::PruningGap,
                    })?;
                    stats.manifests_written += 1;
                    has_pending_writes = true;
                }
                DiscoveryStatus::EmptyNoTranscript => {
                    stats.empty_no_transcript += 1;
                    let existing = checkpoints.get(&source.identity)?;
                    if existing
                        .as_ref()
                        .is_some_and(|cp| cp.status == CheckpointStatus::EmptyNoTranscript)
                    {
                        stats.unchanged += 1;
                        continue;
                    }
                    let generation = existing.map_or(1, |cp| cp.source_generation);
                    let manifest = ConversationManifest {
                        schema_version: 1,
                        identity: source.identity.clone(),
                        agent_id: self.config.agent_id.clone(),
                        source_generation: generation,
                        year,
                        month,
                        lineage: source.lineage.clone(),
                        segments: Vec::new(),
                        pruning_gap: None,
                        coverage: Coverage::unknown_empty(),
                        watermark: SnapshotWatermark {
                            retained_count: 0,
                            retained_start_order: 0,
                            retained_end_order: 0,
                            source_bytes: 0,
                            snapshot_digest: sha256_hex(b""),
                        },
                        boundary: RetentionBoundary::default(),
                        lossless_policy: LosslessPolicySnapshot {
                            strip_telemetry: self.config.strip_telemetry,
                            strip_encrypted_content: self.config.strip_encrypted_content,
                        },
                        empty_no_transcript: true,
                        updated_at: req.now,
                    };
                    self.adapter
                        .put_manifest(PutManifestRequest { manifest })
                        .await?;
                    checkpoints.upsert(&CheckpointRecord {
                        identity: source.identity.clone(),
                        source_generation: generation,
                        byte_offset: 0,
                        prefix_sha256: sha256_hex(b""),
                        line_count: 0,
                        last_activity_at: source.last_activity_at,
                        last_segment_seq: 0,
                        last_segment_sha256: None,
                        status: CheckpointStatus::EmptyNoTranscript,
                    })?;
                    stats.manifests_written += 1;
                    has_pending_writes = true;
                }
                DiscoveryStatus::Active => {
                    let Some(ref path) = source.source_path else {
                        stats.errors.push(SyncErrorSummary {
                            conversation_id: source.identity.conversation_id.clone(),
                            reason: "active source missing path".into(),
                        });
                        continue;
                    };
                    let logical_raw = match read_logical_bytes(
                        path,
                        source.compressed_zstd,
                        &self.redaction_gate,
                    ) {
                        Ok(bytes) => bytes,
                        Err(err) => {
                            if matches!(
                                err,
                                MemoryError::CredentialDenied { .. }
                                    | MemoryError::RedactionBlocked { .. }
                                    | MemoryError::FailClosedRedactorError { .. }
                            ) {
                                stats.blocked_redaction += 1;
                            }
                            stats.errors.push(SyncErrorSummary {
                                conversation_id: source.identity.conversation_id.clone(),
                                reason: err.to_string(),
                            });
                            continue;
                        }
                    };
                    let complete = complete_newline_prefix(&logical_raw);
                    if complete.is_empty() {
                        stats.empty_no_transcript += 1;
                        continue;
                    }

                    let existing_cp = checkpoints.get(&source.identity)?;
                    let delta = classify_source_delta(existing_cp.as_ref(), complete);
                    let (generation, start_offset, prev_seq, prev_lines) = match delta {
                        SourceDelta::Initial { generation } => (generation, 0u64, 0u32, 0u64),
                        SourceDelta::Unchanged { generation } => {
                            // Resume any locally sealed but unconfirmed segments.
                            let prior_segs =
                                checkpoints.list_segments(&source.identity, generation)?;
                            let has_unconfirmed = prior_segs.iter().any(|s| !s.confirmed_remote);
                            if !has_unconfirmed {
                                stats.unchanged += 1;
                                continue;
                            }
                            let cp = existing_cp.as_ref();
                            let prev_seq = cp.map_or(0, |c| c.last_segment_seq);
                            let prev_lines = cp.map_or(0, |c| c.line_count);
                            let start_offset = cp.map_or(0, |c| c.byte_offset);
                            (generation, start_offset, prev_seq, prev_lines)
                        }
                        SourceDelta::Appended {
                            generation,
                            start_offset,
                        } => {
                            let prev_seq = existing_cp.as_ref().map_or(0, |c| c.last_segment_seq);
                            let prev_lines = existing_cp.as_ref().map_or(0, |c| c.line_count);
                            (generation, start_offset, prev_seq, prev_lines)
                        }
                        SourceDelta::Rewritten { new_generation, .. } => {
                            stats.rewritten_generations += 1;
                            (new_generation, 0u64, 0u32, 0u64)
                        }
                    };

                    let sealed = match seal_delta_segments(
                        &source.identity,
                        generation,
                        prev_seq.saturating_add(1),
                        complete,
                        start_offset,
                        &SealOptions {
                            config: &self.config,
                            redaction_gate: &self.redaction_gate,
                            now: req.now,
                        },
                    ) {
                        Ok(segs) => segs,
                        Err(err) => {
                            if matches!(
                                err,
                                MemoryError::RedactionBlocked { .. }
                                    | MemoryError::FailClosedRedactorError { .. }
                                    | MemoryError::CredentialDenied { .. }
                            ) {
                                stats.blocked_redaction += 1;
                            }
                            stats.errors.push(SyncErrorSummary {
                                conversation_id: source.identity.conversation_id.clone(),
                                reason: err.to_string(),
                            });
                            continue;
                        }
                    };

                    let confirmed_seqs: std::collections::BTreeSet<u32> = checkpoints
                        .list_segments(&source.identity, generation)?
                        .into_iter()
                        .filter(|s| s.confirmed_remote)
                        .map(|s| s.segment_seq)
                        .collect();

                    let mut last_seq = prev_seq;
                    let mut last_sha = existing_cp
                        .as_ref()
                        .filter(|c| c.source_generation == generation)
                        .and_then(|c| c.last_segment_sha256.clone());
                    let mut last_confirmed_offset = start_offset;
                    let mut total_lines = prev_lines;
                    let mut upload_failed = false;

                    for seg in sealed {
                        stats.redactions_applied = stats
                            .redactions_applied
                            .saturating_add(seg.redaction_report.total_redactions);

                        if confirmed_seqs.contains(&seg.key.segment_seq) {
                            stats.segments_skipped_resumed += 1;
                            last_seq = seg.key.segment_seq;
                            last_sha = Some(seg.key.segment_sha256.clone());
                            last_confirmed_offset = seg.raw_byte_end;
                            total_lines = total_lines.saturating_add(seg.line_count);
                            continue;
                        }

                        checkpoints.record_sealed_segment(&SealedSegmentRecord {
                            identity: source.identity.clone(),
                            source_generation: generation,
                            segment_seq: seg.key.segment_seq,
                            segment_sha256: seg.key.segment_sha256.clone(),
                            logical_bytes: u64::try_from(seg.logical_bytes.len())
                                .unwrap_or(u64::MAX),
                            line_count: seg.line_count,
                            byte_start: seg.raw_byte_start,
                            byte_end: seg.raw_byte_end,
                            confirmed_remote: false,
                            created_at: seg.created_at,
                        })?;

                        let receipt = match self
                            .adapter
                            .put_segment(PutSegmentRequest {
                                key: seg.key.clone(),
                                year,
                                month,
                                logical_bytes: seg.logical_bytes.clone(),
                                line_count: seg.line_count,
                                created_at: seg.created_at,
                            })
                            .await
                        {
                            Ok(r) => r,
                            Err(err) => {
                                stats.errors.push(SyncErrorSummary {
                                    conversation_id: source.identity.conversation_id.clone(),
                                    reason: err.to_string(),
                                });
                                upload_failed = true;
                                break;
                            }
                        };

                        checkpoints.mark_segment_confirmed(
                            &source.identity,
                            generation,
                            seg.key.segment_seq,
                        )?;
                        match receipt.outcome {
                            PutOutcome::Created => {
                                stats.segments_created += 1;
                                dirty_bytes_estimate =
                                    dirty_bytes_estimate.saturating_add(receipt.stored_bytes);
                                has_pending_writes = true;
                            }
                            PutOutcome::AlreadyExists => {
                                stats.segments_deduplicated += 1;
                            }
                        }

                        last_seq = seg.key.segment_seq;
                        last_sha = Some(seg.key.segment_sha256.clone());
                        last_confirmed_offset = seg.raw_byte_end;
                        total_lines = total_lines.saturating_add(seg.line_count);

                        let confirmed_len =
                            usize::try_from(last_confirmed_offset).unwrap_or(complete.len());
                        let prefix_slice = complete.get(..confirmed_len).unwrap_or(complete);
                        checkpoints.upsert(&CheckpointRecord {
                            identity: source.identity.clone(),
                            source_generation: generation,
                            byte_offset: last_confirmed_offset,
                            prefix_sha256: sha256_hex(prefix_slice),
                            line_count: total_lines,
                            last_activity_at: source.last_activity_at,
                            last_segment_seq: last_seq,
                            last_segment_sha256: last_sha.clone(),
                            status: CheckpointStatus::Uploading,
                        })?;
                    }

                    if upload_failed {
                        continue;
                    }

                    let all_gen_segments =
                        checkpoints.list_segments(&source.identity, generation)?;
                    let seg_metas: Vec<SealedSegmentMeta> = all_gen_segments
                        .iter()
                        .map(|s| SealedSegmentMeta {
                            source_generation: s.source_generation,
                            segment_seq: s.segment_seq,
                            filename: format!("seg-{:04}.jsonl", s.segment_seq),
                            segment_sha256: s.segment_sha256.clone(),
                            logical_bytes: s.logical_bytes,
                            line_count: s.line_count,
                            byte_start: s.byte_start,
                            byte_end: s.byte_end,
                            created_at: s.created_at,
                        })
                        .collect();

                    let digest = sha256_hex(complete);
                    let manifest = ConversationManifest {
                        schema_version: 1,
                        identity: source.identity.clone(),
                        agent_id: self.config.agent_id.clone(),
                        source_generation: generation,
                        year,
                        month,
                        lineage: source.lineage.clone(),
                        segments: seg_metas,
                        pruning_gap: None,
                        coverage: Coverage {
                            source_completeness: Completeness::Complete,
                            raw_records: total_lines,
                            projected_records: total_lines,
                            filtered_records: 0,
                            unknown_records: 0,
                            malformed_records: 0,
                            unreadable_records: 0,
                            partial_tail: logical_raw.len() > complete.len(),
                            applied_filters: Vec::new(),
                        },
                        watermark: SnapshotWatermark {
                            retained_count: total_lines,
                            retained_start_order: 0,
                            retained_end_order: total_lines.saturating_sub(1),
                            source_bytes: last_confirmed_offset,
                            snapshot_digest: digest,
                        },
                        boundary: RetentionBoundary::default(),
                        lossless_policy: LosslessPolicySnapshot {
                            strip_telemetry: self.config.strip_telemetry,
                            strip_encrypted_content: self.config.strip_encrypted_content,
                        },
                        empty_no_transcript: false,
                        updated_at: req.now,
                    };
                    self.adapter
                        .put_manifest(PutManifestRequest { manifest })
                        .await?;
                    stats.manifests_written += 1;
                    has_pending_writes = true;

                    let confirmed_len =
                        usize::try_from(last_confirmed_offset).unwrap_or(complete.len());
                    let prefix_slice = complete.get(..confirmed_len).unwrap_or(complete);
                    checkpoints.upsert(&CheckpointRecord {
                        identity: source.identity.clone(),
                        source_generation: generation,
                        byte_offset: last_confirmed_offset,
                        prefix_sha256: sha256_hex(prefix_slice),
                        line_count: total_lines,
                        last_activity_at: source.last_activity_at,
                        last_segment_seq: last_seq,
                        last_segment_sha256: last_sha,
                        status: CheckpointStatus::Synced,
                    })?;
                }
            }
        }

        if !has_pending_writes {
            return Ok(SyncCycleReport {
                batch_outcome: BatchOutcome::SkippedNoOp,
                stats,
                shard_decision: None,
            });
        }

        let shard_decision = match shard_catalog {
            Some(catalog) => Some(catalog.plan_write(
                req.now.year(),
                req.now.month(),
                dirty_bytes_estimate,
                req.now,
            )?),
            None => None,
        };

        let receipt = self.adapter.flush_batch(&req.commit_message).await?;
        Ok(SyncCycleReport {
            batch_outcome: BatchOutcome::Flushed(receipt),
            stats,
            shard_decision,
        })
    }
}
