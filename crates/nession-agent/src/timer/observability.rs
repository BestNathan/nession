//! Agent-local Run Timeline (`TimerRunEvent`) and structured Execution Logs (#5773).
//!
//! Ownership invariants:
//! - Both `<run_id>.timeline.json` and `<run_id>.log` live strictly on the
//!   executing Agent with Unix `0600` permissions. Server SQLite never stores
//!   timeline events or raw execution logs.
//! - Timeline keeps at most [`TIMER_TIMELINE_MAX_EVENTS`] (64) entries per run,
//!   preserving head (32) + tail (32) with `truncated = true`.
//! - Repeated `quiet_terminal` ticks collapse into a single counter rather than
//!   flooding the timeline or marking completion.
//! - Structured log lines use `[ts] [stage] [level] msg`, capped at
//!   [`TIMER_LOG_MAX_BYTES`] (256 KB) with line-boundary ring truncation.
//! - Secret redaction (`redact_secret_patterns`) runs on **both** write and read.
//!   ENV values are never logged — only key names.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use nession_protocol::contracts::timer::v1::{
    is_forbidden_secret_key, redact_secret_patterns, AgentTimerRunLogPayload,
    AgentTimerRunLogResponsePayload, AgentTimerRunTimelineResponsePayload, TimerRunEvent,
    TimerRunEventLevel, TimerRunEventMetadataEntry, TimerRunEventStage, TimerRunLogChunk,
    TimerRunObservabilityUnavailableReason, TIMER_FAILURE_SUMMARY_MAX_CONTEXT_LINES,
    TIMER_LOG_DEFAULT_LIMIT_BYTES, TIMER_LOG_MAX_BYTES, TIMER_LOG_MAX_LIMIT_BYTES,
    TIMER_LOG_MAX_RETENTION_DAYS, TIMER_LOG_MAX_RETENTION_RUNS, TIMER_LOG_MAX_TAIL_LINES,
    TIMER_SUMMARY_MAX_CHARS, TIMER_TIMELINE_MAX_EVENTS, TIMER_TIMELINE_METADATA_MAX_KEYS,
    TIMER_TIMELINE_METADATA_VALUE_MAX_CHARS, TIMER_TIMELINE_SUMMARY_MAX_CHARS,
};
use serde::{Deserialize, Serialize};
use tracing::warn;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedRunTimeline {
    #[serde(default)]
    next_seq: u32,
    #[serde(default)]
    events: Vec<TimerRunEvent>,
    #[serde(default)]
    truncated: bool,
    #[serde(default)]
    quiet_terminal_count: u32,
    #[serde(default)]
    log_truncated: bool,
}

#[derive(Debug, Clone, Default)]
struct InMemoryRunObs {
    timeline: PersistedRunTimeline,
    log_bytes: Vec<u8>,
}

/// Manages bounded, `0600`, dual-redacted Agent-local Timeline and Execution
/// Log artifacts for Timer Runs (#5773).
pub struct TimerRunObservabilityStore {
    log_dir: Option<PathBuf>,
    memory: Mutex<BTreeMap<String, InMemoryRunObs>>,
}

impl TimerRunObservabilityStore {
    pub fn new(log_dir: Option<PathBuf>) -> Self {
        if let Some(dir) = &log_dir {
            let _ = fs::create_dir_all(dir);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
            }
        }
        Self {
            log_dir,
            memory: Mutex::new(BTreeMap::new()),
        }
    }

    /// Return the local structured log path if it currently exists on disk.
    pub fn log_path(&self, run_id: &str) -> Option<PathBuf> {
        let path = self.log_dir.as_ref()?.join(format!("{run_id}.log"));
        path.exists().then_some(path)
    }

    /// Return the local timeline JSON path if it currently exists on disk.
    pub fn timeline_path(&self, run_id: &str) -> Option<PathBuf> {
        let path = self
            .log_dir
            .as_ref()?
            .join(format!("{run_id}.timeline.json"));
        path.exists().then_some(path)
    }

    /// Record one structured timeline event, sanitizing summary & metadata,
    /// stripping forbidden secret keys, and enforcing 64-event head+tail truncation.
    pub fn record_event(
        &self,
        run_id: &str,
        ts_ms: i64,
        stage: TimerRunEventStage,
        level: TimerRunEventLevel,
        summary: &str,
        metadata: Vec<(&str, String)>,
    ) {
        let clean_summary = sanitize_bounded(summary, TIMER_TIMELINE_SUMMARY_MAX_CHARS);
        let clean_meta = sanitize_metadata(metadata);
        self.mutate_timeline(run_id, |tl| {
            tl.next_seq = tl.next_seq.saturating_add(1);
            let event = TimerRunEvent {
                seq: tl.next_seq,
                ts_ms,
                stage,
                level,
                summary: clean_summary,
                metadata: clean_meta,
                quiet_terminal_count: None,
            };
            push_event_head_tail(tl, event, TIMER_TIMELINE_MAX_EVENTS);
        });
    }

    /// Collapse repeated `quiet_terminal` ticks into a counter rather than
    /// appending noisy duplicate events or falsely signaling completion.
    pub fn record_quiet_terminal(&self, run_id: &str, ts_ms: i64, ticks: u32) {
        if ticks == 0 {
            return;
        }
        self.mutate_timeline(run_id, |tl| {
            tl.quiet_terminal_count = tl.quiet_terminal_count.saturating_add(ticks);
            let count = tl.quiet_terminal_count;
            let summary = format!(
                "Quiet terminal observed (collapsed count={count}); never treated as completion"
            );
            let metadata = vec![
                TimerRunEventMetadataEntry {
                    key: "quiet_terminal_collapsed".into(),
                    value: count.to_string(),
                },
                TimerRunEventMetadataEntry {
                    key: "never_completes".into(),
                    value: "true".into(),
                },
            ];
            if let Some(last) = tl.events.last_mut() {
                if last.stage == TimerRunEventStage::EventObserved
                    && last.quiet_terminal_count.is_some()
                {
                    last.ts_ms = ts_ms;
                    last.summary = summary;
                    last.metadata = metadata;
                    last.quiet_terminal_count = Some(count);
                    return;
                }
            }
            tl.next_seq = tl.next_seq.saturating_add(1);
            let event = TimerRunEvent {
                seq: tl.next_seq,
                ts_ms,
                stage: TimerRunEventStage::EventObserved,
                level: TimerRunEventLevel::Warn,
                summary,
                metadata,
                quiet_terminal_count: Some(count),
            };
            push_event_head_tail(tl, event, TIMER_TIMELINE_MAX_EVENTS);
        });
    }

    /// Append one structured diagnostic line `[ts] [stage] [level] msg` with
    /// write-time redaction and 256 KB line-boundary ring truncation.
    pub fn append_log(
        &self,
        run_id: &str,
        ts_ms: i64,
        stage: TimerRunEventStage,
        level: TimerRunEventLevel,
        msg: &str,
    ) -> bool {
        let ts = format_rfc3339_ms(ts_ms);
        let sanitized = redact_single_line(msg);
        let line = format!(
            "[{ts}] [{}] [{}] {sanitized}\n",
            stage.as_str(),
            level.as_str()
        );
        self.append_formatted_bytes(run_id, line.as_bytes())
    }

    /// Append multi-line raw executor diagnostic text as structured redacted lines.
    pub fn append_raw_log_lines(
        &self,
        run_id: &str,
        ts_ms: i64,
        stage: TimerRunEventStage,
        level: TimerRunEventLevel,
        raw: &str,
    ) -> bool {
        let ts = format_rfc3339_ms(ts_ms);
        let mut buf = String::new();
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let sanitized = redact_single_line(trimmed);
            buf.push_str(&format!(
                "[{ts}] [{}] [{}] {sanitized}\n",
                stage.as_str(),
                level.as_str()
            ));
        }
        if buf.is_empty() {
            return false;
        }
        self.append_formatted_bytes(run_id, buf.as_bytes())
    }

    /// Collect up to `max_lines` sanitized recent context lines for the concise
    /// Server-side failure summary (#5773 `2=A`).
    pub fn recent_context_lines(&self, run_id: &str, max_lines: usize) -> Vec<String> {
        if max_lines == 0 {
            return Vec::new();
        }
        let bytes = self.load_log_bytes(run_id).unwrap_or_default();
        if bytes.is_empty() {
            return Vec::new();
        }
        let text = String::from_utf8_lossy(&bytes);
        let mut lines = Vec::new();
        for raw_line in text.lines().rev() {
            let trimmed = raw_line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let chunk = parse_log_line(0, trimmed);
            let msg = chunk
                .message
                .unwrap_or_else(|| redact_secret_patterns(trimmed));
            if !msg.is_empty() && !lines.iter().any(|existing: &String| existing == &msg) {
                lines.push(msg);
                if lines.len() >= max_lines {
                    break;
                }
            }
        }
        lines.reverse();
        lines
    }

    /// Read the Agent-local Run Timeline with read-time redaction.
    pub fn read_timeline(
        &self,
        run_id: &str,
        run_known_in_journal: bool,
    ) -> AgentTimerRunTimelineResponsePayload {
        let Some(mut tl) = self.load_timeline(run_id) else {
            let reason = if run_known_in_journal {
                TimerRunObservabilityUnavailableReason::PrunedLocally
            } else {
                TimerRunObservabilityUnavailableReason::NotFound
            };
            return AgentTimerRunTimelineResponsePayload {
                available: false,
                unavailable_reason: Some(reason),
                events: Vec::new(),
                truncated: false,
                quiet_terminal_count: None,
                error: Some(match reason {
                    TimerRunObservabilityUnavailableReason::PrunedLocally => {
                        "timeline was pruned locally on the Agent".into()
                    }
                    _ => format!("timeline not found for run `{run_id}`"),
                }),
            };
        };

        // Defensive read-time redaction pass.
        for ev in &mut tl.events {
            ev.summary = sanitize_bounded(&ev.summary, TIMER_TIMELINE_SUMMARY_MAX_CHARS);
            ev.metadata.retain(|m| !is_forbidden_secret_key(&m.key));
            for m in &mut ev.metadata {
                m.value = sanitize_bounded(&m.value, TIMER_TIMELINE_METADATA_VALUE_MAX_CHARS);
            }
        }

        AgentTimerRunTimelineResponsePayload {
            available: true,
            unavailable_reason: None,
            events: tl.events,
            truncated: tl.truncated,
            quiet_terminal_count: (tl.quiet_terminal_count > 0).then_some(tl.quiet_terminal_count),
            error: None,
        }
    }

    /// Read the Agent-local Execution Log with read-time redaction, byte/line
    /// bounds, backward pagination (`Load older`), and forward tail refresh.
    pub fn read_log(
        &self,
        payload: &AgentTimerRunLogPayload,
        run_known_in_journal: bool,
    ) -> AgentTimerRunLogResponsePayload {
        let Some(bytes) = self.load_log_bytes(&payload.run_id) else {
            let reason = if run_known_in_journal {
                TimerRunObservabilityUnavailableReason::PrunedLocally
            } else {
                TimerRunObservabilityUnavailableReason::NotFound
            };
            return AgentTimerRunLogResponsePayload {
                available: false,
                unavailable_reason: Some(reason),
                chunks: Vec::new(),
                next_offset: 0,
                has_more: false,
                truncated: false,
                error: Some(match reason {
                    TimerRunObservabilityUnavailableReason::PrunedLocally => {
                        "execution log was pruned locally on the Agent".into()
                    }
                    _ => format!("execution log not found for run `{}`", payload.run_id),
                }),
            };
        };

        let log_truncated = self
            .load_timeline(&payload.run_id)
            .is_some_and(|t| t.log_truncated);
        let limit_bytes = payload
            .limit_bytes
            .unwrap_or(TIMER_LOG_DEFAULT_LIMIT_BYTES)
            .clamp(1, TIMER_LOG_MAX_LIMIT_BYTES) as usize;
        let tail_limit = payload
            .tail_lines
            .map(|n| n.clamp(1, TIMER_LOG_MAX_TAIL_LINES) as usize);

        let lines = split_lines_with_offsets(&bytes);
        let file_len = bytes.len() as u64;

        let (selected, next_offset, has_more) = match (payload.cursor_offset, tail_limit) {
            // Backward pagination ("Load older"): read up to `tail_lines` ending at `cursor_offset`.
            (Some(end_cursor), Some(max_lines)) => {
                let end_pos = end_cursor.min(file_len);
                let before: Vec<_> = lines
                    .into_iter()
                    .filter(|(start, end, _)| *end <= end_pos && *start < end_pos)
                    .collect();
                let (picked, first_offset) = take_tail_bounded(&before, max_lines, limit_bytes);
                let more = first_offset > 0 || log_truncated;
                (picked, first_offset, more)
            }
            // Forward scan / live tail refresh: read starting at `cursor_offset`.
            (Some(start_cursor), None) => {
                let start_pos = start_cursor.min(file_len);
                let after: Vec<_> = lines
                    .into_iter()
                    .filter(|(start, _, _)| *start >= start_pos)
                    .collect();
                let (picked, end_offset) = take_head_bounded(&after, limit_bytes);
                let more = end_offset < file_len;
                (picked, end_offset, more)
            }
            // Initial load (default tail).
            (None, maybe_tail) => {
                let max_lines = maybe_tail.unwrap_or(200);
                let (picked, first_offset) = take_tail_bounded(&lines, max_lines, limit_bytes);
                let more = first_offset > 0 || log_truncated;
                (picked, file_len, more)
            }
        };

        let chunks = selected
            .into_iter()
            .map(|(offset, raw_line)| parse_log_line(offset, &raw_line))
            .collect();

        AgentTimerRunLogResponsePayload {
            available: true,
            unavailable_reason: None,
            chunks,
            next_offset,
            has_more,
            truncated: log_truncated,
            error: None,
        }
    }

    /// Deterministically prune local log/timeline artifacts older than
    /// [`TIMER_LOG_MAX_RETENTION_DAYS`], exceeding [`TIMER_LOG_MAX_RETENTION_RUNS`]
    /// latest terminal runs, or no longer retained in the journal.
    ///
    /// Returns the list of pruned `run_id`s so the caller updates
    /// `local_log_retained = false` in the journal.
    pub fn prune_runs(
        &self,
        active_run_ids: &BTreeSet<String>,
        terminal_runs: &[(String, i64)],
        now_ms: i64,
    ) -> Vec<String> {
        let cutoff_ms = now_ms.saturating_sub(TIMER_LOG_MAX_RETENTION_DAYS * 24 * 3600 * 1000);
        let mut sorted_terminal = terminal_runs.to_vec();
        sorted_terminal.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));

        let mut keep: BTreeSet<String> = active_run_ids.clone();
        for (run_id, ts_ms) in sorted_terminal.iter().take(TIMER_LOG_MAX_RETENTION_RUNS) {
            if *ts_ms >= cutoff_ms {
                keep.insert(run_id.clone());
            }
        }

        let mut pruned = BTreeSet::new();

        if let Ok(mut guard) = self.memory.lock() {
            let mem_drop: Vec<String> = guard
                .keys()
                .filter(|id| !keep.contains(*id))
                .cloned()
                .collect();
            for id in mem_drop {
                guard.remove(&id);
                pruned.insert(id);
            }
        }

        if let Some(dir) = &self.log_dir {
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                        continue;
                    };
                    let run_id = name
                        .strip_suffix(".timeline.json")
                        .or_else(|| name.strip_suffix(".log"));
                    let Some(run_id) = run_id else {
                        continue;
                    };
                    if !keep.contains(run_id) {
                        let _ = fs::remove_file(&path);
                        pruned.insert(run_id.to_string());
                    }
                }
            }
        }

        pruned.into_iter().collect()
    }

    fn mutate_timeline<F>(&self, run_id: &str, f: F)
    where
        F: FnOnce(&mut PersistedRunTimeline),
    {
        if self.log_dir.is_some() {
            let mut tl = self.load_timeline(run_id).unwrap_or_default();
            f(&mut tl);
            if let Err(err) = self.save_timeline_disk(run_id, &tl) {
                warn!("Failed to persist Timer run timeline for `{run_id}`: {err}");
            }
            return;
        }
        if let Ok(mut guard) = self.memory.lock() {
            let entry = guard.entry(run_id.to_string()).or_default();
            f(&mut entry.timeline);
        }
    }

    fn append_formatted_bytes(&self, run_id: &str, incoming: &[u8]) -> bool {
        if incoming.is_empty() {
            return false;
        }
        if let Some(dir) = &self.log_dir {
            if fs::create_dir_all(dir).is_err() {
                return false;
            }
            let path = dir.join(format!("{run_id}.log"));
            let mut existing = fs::read(&path).unwrap_or_default();
            existing.extend_from_slice(incoming);
            let (bounded, was_truncated) = ring_truncate_lines(&existing, TIMER_LOG_MAX_BYTES);
            if write_file_0600_atomic(&path, &bounded).is_err() {
                return false;
            }
            if was_truncated {
                self.mutate_timeline(run_id, |tl| {
                    tl.log_truncated = true;
                });
            }
            return true;
        }
        if let Ok(mut guard) = self.memory.lock() {
            let entry = guard.entry(run_id.to_string()).or_default();
            entry.log_bytes.extend_from_slice(incoming);
            let (bounded, was_truncated) =
                ring_truncate_lines(&entry.log_bytes, TIMER_LOG_MAX_BYTES);
            entry.log_bytes = bounded;
            if was_truncated {
                entry.timeline.log_truncated = true;
            }
            return true;
        }
        false
    }

    fn load_timeline(&self, run_id: &str) -> Option<PersistedRunTimeline> {
        if let Some(dir) = &self.log_dir {
            let path = dir.join(format!("{run_id}.timeline.json"));
            let bytes = fs::read(path).ok()?;
            return serde_json::from_slice(&bytes).ok();
        }
        self.memory
            .lock()
            .ok()
            .and_then(|g| g.get(run_id).map(|e| e.timeline.clone()))
    }

    fn save_timeline_disk(&self, run_id: &str, tl: &PersistedRunTimeline) -> std::io::Result<()> {
        let Some(dir) = &self.log_dir else {
            return Ok(());
        };
        fs::create_dir_all(dir)?;
        let path = dir.join(format!("{run_id}.timeline.json"));
        let bytes = serde_json::to_vec_pretty(tl)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        write_file_0600_atomic(&path, &bytes)
    }

    fn load_log_bytes(&self, run_id: &str) -> Option<Vec<u8>> {
        if let Some(dir) = &self.log_dir {
            let path = dir.join(format!("{run_id}.log"));
            return fs::read(path).ok();
        }
        self.memory
            .lock()
            .ok()
            .and_then(|g| g.get(run_id).map(|e| e.log_bytes.clone()))
    }
}

/// Format sorted unique ENV key names only — values are never accepted or logged.
pub fn format_env_keys(keys: &[String]) -> String {
    let mut unique: Vec<&str> = keys
        .iter()
        .map(|k| k.trim())
        .filter(|k| !k.is_empty())
        .collect();
    unique.sort_unstable();
    unique.dedup();
    if unique.is_empty() {
        "[]".into()
    } else {
        format!("[{}]", unique.join(","))
    }
}

/// Build the concise Server-side failure summary stored on `TimerRunRecord.error_reason`
/// (#5773 `2=A`): sanitized `error_reason` (line 1) + up to 3 sanitized context
/// lines, bounded strictly within [`TIMER_SUMMARY_MAX_CHARS`].
pub fn build_failure_summary(
    error_reason: &str,
    recent_context_lines: &[String],
) -> Option<String> {
    let head = redact_single_line(error_reason);
    if head.is_empty() {
        return None;
    }
    let mut lines = vec![head];
    for raw in recent_context_lines.iter().rev() {
        if lines.len() > TIMER_FAILURE_SUMMARY_MAX_CONTEXT_LINES {
            break;
        }
        let clean = redact_single_line(raw);
        if clean.is_empty() || lines.iter().any(|existing| existing == &clean) {
            continue;
        }
        lines.push(clean);
    }
    // Preserve head first, then context lines in chronological order.
    if let Some(tail) = lines.get_mut(1..) {
        if tail.len() > 1 {
            tail.reverse();
        }
    }
    let joined = lines.join("\n");
    if joined.chars().count() <= TIMER_SUMMARY_MAX_CHARS {
        return Some(joined);
    }
    Some(joined.chars().take(TIMER_SUMMARY_MAX_CHARS).collect())
}

fn push_event_head_tail(tl: &mut PersistedRunTimeline, event: TimerRunEvent, max: usize) {
    if tl.events.len() < max {
        tl.events.push(event);
        return;
    }
    let head_count = max / 2;
    // Drop the oldest tail event right after the preserved head segment so
    // the first `head_count` events and the newest `max - head_count` stay intact.
    if head_count < tl.events.len() {
        tl.events.remove(head_count);
    }
    tl.events.push(event);
    tl.truncated = true;
}

fn sanitize_bounded(input: &str, max_chars: usize) -> String {
    let redacted = redact_secret_patterns(input.trim());
    if redacted.chars().count() <= max_chars {
        redacted
    } else {
        redacted.chars().take(max_chars).collect()
    }
}

fn redact_single_line(input: &str) -> String {
    let single = input.replace(['\r', '\n'], " ");
    redact_secret_patterns(single.trim())
}

fn sanitize_metadata(metadata: Vec<(&str, String)>) -> Vec<TimerRunEventMetadataEntry> {
    let mut out = Vec::new();
    for (key, value) in metadata {
        let clean_key = key.trim();
        if clean_key.is_empty() || is_forbidden_secret_key(clean_key) {
            continue;
        }
        let clean_val = sanitize_bounded(&value, TIMER_TIMELINE_METADATA_VALUE_MAX_CHARS);
        out.push(TimerRunEventMetadataEntry {
            key: clean_key.to_string(),
            value: clean_val,
        });
        if out.len() >= TIMER_TIMELINE_METADATA_MAX_KEYS {
            break;
        }
    }
    out
}

fn format_rfc3339_ms(ts_ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ts_ms)
        .map(|dt| dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
        .unwrap_or_else(|| ts_ms.to_string())
}

fn ring_truncate_lines(bytes: &[u8], max_bytes: usize) -> (Vec<u8>, bool) {
    if bytes.len() <= max_bytes {
        return (bytes.to_vec(), false);
    }
    let excess = bytes.len() - max_bytes;
    let cut = match bytes
        .get(excess..)
        .and_then(|rest| rest.iter().position(|b| *b == b'\n'))
    {
        Some(rel) => excess + rel + 1,
        None => excess,
    };
    let sliced = bytes.get(cut.min(bytes.len())..).unwrap_or_default();
    (sliced.to_vec(), true)
}

fn split_lines_with_offsets(bytes: &[u8]) -> Vec<(u64, u64, String)> {
    let mut out = Vec::new();
    let mut start = 0usize;
    for (idx, b) in bytes.iter().enumerate() {
        if *b == b'\n' {
            let line =
                String::from_utf8_lossy(bytes.get(start..idx).unwrap_or_default()).into_owned();
            out.push((start as u64, (idx + 1) as u64, line));
            start = idx + 1;
        }
    }
    if let Some(tail) = bytes.get(start..).filter(|s| !s.is_empty()) {
        let line = String::from_utf8_lossy(tail).into_owned();
        out.push((start as u64, bytes.len() as u64, line));
    }
    out
}

fn take_tail_bounded(
    lines: &[(u64, u64, String)],
    max_lines: usize,
    limit_bytes: usize,
) -> (Vec<(u64, String)>, u64) {
    let mut picked = Vec::new();
    let mut used = 0usize;
    let mut first_offset = 0u64;
    for (start, _end, text) in lines.iter().rev().take(max_lines) {
        let line_len = text.len() + 1;
        if !picked.is_empty() && used + line_len > limit_bytes {
            break;
        }
        used += line_len;
        first_offset = *start;
        picked.push((*start, text.clone()));
    }
    picked.reverse();
    (picked, first_offset)
}

fn take_head_bounded(
    lines: &[(u64, u64, String)],
    limit_bytes: usize,
) -> (Vec<(u64, String)>, u64) {
    let mut picked = Vec::new();
    let mut used = 0usize;
    let mut end_offset = 0u64;
    for (start, end, text) in lines {
        let line_len = text.len() + 1;
        if !picked.is_empty() && used + line_len > limit_bytes {
            break;
        }
        used += line_len;
        end_offset = *end;
        picked.push((*start, text.clone()));
    }
    (picked, end_offset)
}

fn parse_log_line(offset: u64, raw: &str) -> TimerRunLogChunk {
    // Re-redact on read (dual redaction defense-in-depth).
    let safe = redact_secret_patterns(raw);
    if let Some(rest) = safe.strip_prefix('[') {
        if let Some((ts, after_ts)) = rest.split_once("] [") {
            if let Some((stage, after_stage)) = after_ts.split_once("] [") {
                if let Some((lvl, msg)) = after_stage.split_once("] ") {
                    return TimerRunLogChunk {
                        offset,
                        text: safe.clone(),
                        ts: Some(ts.to_string()),
                        stage: Some(stage.to_string()),
                        level: Some(TimerRunEventLevel::parse_lossy(lvl)),
                        message: Some(msg.to_string()),
                    };
                }
            }
        }
    }
    TimerRunLogChunk {
        offset,
        text: safe.clone(),
        ts: None,
        stage: None,
        level: Some(TimerRunEventLevel::Info),
        message: Some(safe),
    }
}

fn write_file_0600_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    {
        let mut opts = OpenOptions::new();
        opts.create(true).write(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeline_head_tail_truncation_and_quiet_terminal_collapse_and_0600_mode() {
        let dir = tempfile::tempdir().unwrap();
        let store = TimerRunObservabilityStore::new(Some(dir.path().to_path_buf()));

        for i in 0..80 {
            store.record_event(
                "run-trunc",
                1_000 + i as i64,
                TimerRunEventStage::EventObserved,
                TimerRunEventLevel::Info,
                &format!("step-{i} sk-secret-{i}"),
                vec![("api_key", "should-drop".into()), ("step", i.to_string())],
            );
        }
        store.record_quiet_terminal("run-trunc", 2_000, 1);
        store.record_quiet_terminal("run-trunc", 2_010, 3);

        let resp = store.read_timeline("run-trunc", true);
        assert!(resp.available);
        assert!(resp.truncated);
        assert_eq!(resp.events.len(), TIMER_TIMELINE_MAX_EVENTS);
        assert_eq!(resp.quiet_terminal_count, Some(4));
        // Head preserved
        assert!(resp.events[0].summary.starts_with("step-0"));
        assert!(!resp.events[0].summary.contains("sk-secret"));
        assert!(resp.events[0].summary.contains("[REDACTED]"));
        assert!(resp.events[0].metadata.iter().all(|m| m.key != "api_key"));
        // Tail preserved with single collapsed quiet_terminal event
        let last = resp.events.last().unwrap();
        assert_eq!(last.quiet_terminal_count, Some(4));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(store.timeline_path("run-trunc").unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn logs_ring_truncate_dual_redact_paginate_and_prune() {
        let dir = tempfile::tempdir().unwrap();
        let store = TimerRunObservabilityStore::new(Some(dir.path().to_path_buf()));

        // Write secret -> redacted on write.
        store.append_log(
            "run-log-1",
            1_700_000_000_000,
            TimerRunEventStage::Prepared,
            TimerRunEventLevel::Info,
            &format!(
                "env_keys={} token=ghp_abc123",
                format_env_keys(&["Z_KEY".into(), "A_KEY".into(), "A_KEY".into()])
            ),
        );
        let disk_text = fs::read_to_string(store.log_path("run-log-1").unwrap()).unwrap();
        assert!(disk_text.contains("[A_KEY,Z_KEY]"));
        assert!(!disk_text.contains("ghp_abc123"));
        assert!(disk_text.contains("[REDACTED]"));

        // Inject raw secret directly into file to prove READ-time redaction also fires.
        let path = store.log_path("run-log-1").unwrap();
        let mut raw = fs::read_to_string(&path).unwrap();
        raw.push_str("[2026-12-30T00:00:01.000Z] [session] [error] leaked Bearer raw-bearer-tok\n");
        fs::write(&path, raw).unwrap();

        let tail = store.read_log(
            &AgentTimerRunLogPayload {
                timer_id: "timer-1".into(),
                run_id: "run-log-1".into(),
                cursor_offset: None,
                limit_bytes: Some(32 * 1024),
                tail_lines: Some(10),
            },
            true,
        );
        assert!(tail.available);
        assert_eq!(tail.chunks.len(), 2);
        assert!(!tail.chunks[1].text.contains("raw-bearer-tok"));
        assert!(tail.chunks[1].text.contains("[REDACTED]"));

        // Ring truncate > 256KB
        let big_line = "x".repeat(4000);
        for _ in 0..80 {
            store.append_log(
                "run-big",
                1_700_000_000_000,
                TimerRunEventStage::EventObserved,
                TimerRunEventLevel::Info,
                &big_line,
            );
        }
        let big_len = fs::metadata(store.log_path("run-big").unwrap())
            .unwrap()
            .len();
        assert!(big_len <= TIMER_LOG_MAX_BYTES as u64);
        assert!(store.read_timeline("run-big", true).available);

        let big_read = store.read_log(
            &AgentTimerRunLogPayload {
                timer_id: "timer-1".into(),
                run_id: "run-big".into(),
                cursor_offset: None,
                limit_bytes: Some(16 * 1024),
                tail_lines: Some(2),
            },
            true,
        );
        assert!(big_read.truncated);
        assert!(big_read.has_more);
        assert_eq!(big_read.chunks.len(), 2);

        // Load older using cursor_offset of first returned chunk
        let older = store.read_log(
            &AgentTimerRunLogPayload {
                timer_id: "timer-1".into(),
                run_id: "run-big".into(),
                cursor_offset: Some(big_read.chunks[0].offset),
                limit_bytes: Some(16 * 1024),
                tail_lines: Some(2),
            },
            true,
        );
        assert!(older.available);
        assert_eq!(older.chunks.len(), 2);
        assert!(older.chunks[1].offset < big_read.chunks[0].offset);

        // Prune removes old runs and surfaces pruned_locally honestly
        let active = BTreeSet::new();
        let pruned = store.prune_runs(&active, &[("run-log-1".into(), 100)], 1_000_000_000_000);
        assert!(pruned.contains(&"run-log-1".into()));
        let after_prune = store.read_timeline("run-log-1", true);
        assert!(!after_prune.available);
        assert_eq!(
            after_prune.unavailable_reason,
            Some(TimerRunObservabilityUnavailableReason::PrunedLocally)
        );
    }

    #[test]
    fn failure_summary_caps_at_error_plus_3_sanitized_lines() {
        let summary = build_failure_summary(
            "provider enter refused sk-topsecret",
            &[
                "line 1".into(),
                "line 2 password=hunter2".into(),
                "line 3".into(),
                "line 4".into(),
            ],
        )
        .unwrap();
        let lines: Vec<&str> = summary.lines().collect();
        assert_eq!(lines.len(), 4);
        assert!(lines[0].contains("[REDACTED]"));
        assert!(!summary.contains("sk-topsecret"));
        assert!(!summary.contains("hunter2"));
        assert!(summary.chars().count() <= TIMER_SUMMARY_MAX_CHARS);
    }
}
