//! Agent-local Timer `SchedulerProvider` abstraction and OS-native adapters (#3808).
//!
//! Server owns desired Timer definition and placement; Agent discovers local
//! scheduler capabilities honestly from controlled probes and realizes ONLY
//! Nession-owned user-scope units/plists pointing to the opaque trusted
//! dispatcher (`nession-agent --timer-dispatch`).
//!
//! - `systemd`: user-scope `nession-timer-<id>.{timer,service}` only; never
//!   system scope, never privilege escalation, never runs `enable-linger`.
//! - `launchd`: user-scope `com.nession.timer.<id>.plist` under
//!   `~/Library/LaunchAgents`; surfaces honest sleep/logout/timezone limits.
//! - `internal`: bounded in-memory fallback reporting
//!   `survives_agent_restart = false`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use nession_protocol::contracts::timer::v1::{
    validate_timer_id, TimerDesiredItem, TimerMissedSlotPolicy, TimerProviderAvailability,
    TimerSchedule, TimerSchedulerProviderInfo, TIMER_RECONCILE_MAX_ENTRIES,
};

use super::trigger::{build_opaque_dispatch_argv, DurableTriggerQueue, TimerTriggerRecord};

pub const SYSTEMD_OWNERSHIP_MARKER: &str = "# X-Nession-Managed-Timer=true";
pub const LAUNCHD_OWNERSHIP_MARKER: &str = "X-Nession-Managed-Timer: true";
pub const MAX_LAUNCHD_CALENDAR_INTERVALS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Mockable command boundary so unit tests never touch host systemd/launchd.
pub trait CommandRunner: Send + Sync {
    fn run(
        &self,
        program: &str,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> std::io::Result<CommandOutput>;
}

/// Real OS process runner for production Agent probes and unit management.
#[derive(Debug, Default)]
pub struct OsCommandRunner;

impl CommandRunner for OsCommandRunner {
    fn run(
        &self,
        program: &str,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> std::io::Result<CommandOutput> {
        let mut cmd = Command::new(program);
        cmd.args(args);
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = cmd.output()?;
        Ok(CommandOutput {
            status: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchedulerErrorKind {
    PermissionDenied,
    ManagerUnavailable,
    UnsupportedSchedule,
    InvalidConfig,
    OwnershipViolation,
    CommandFailed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchedulerError {
    pub kind: SchedulerErrorKind,
    pub message: String,
}

impl SchedulerError {
    pub fn new(kind: SchedulerErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn is_blocking(self) -> bool {
        matches!(
            self.kind,
            SchedulerErrorKind::PermissionDenied
                | SchedulerErrorKind::ManagerUnavailable
                | SchedulerErrorKind::InvalidConfig
                | SchedulerErrorKind::OwnershipViolation
                | SchedulerErrorKind::UnsupportedSchedule
        )
    }
}

impl std::fmt::Display for SchedulerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.message)
    }
}

impl std::error::Error for SchedulerError {}

/// Verified state of one locally realized Nession-owned timer resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchedulerRealization {
    pub timer_id: String,
    pub epoch: u64,
    pub revision: u64,
    pub enabled: bool,
    pub provider_kind: String,
    pub unit_name: String,
    pub unit_path: Option<PathBuf>,
    pub active: bool,
    pub next_due_at_ms: Option<i64>,
}

/// Canonical Agent-side scheduler provider contract (#3808).
pub trait SchedulerProvider: Send + Sync {
    fn kind(&self) -> &'static str;
    fn probe(&self) -> TimerSchedulerProviderInfo;
    fn install_or_update(
        &self,
        item: &TimerDesiredItem,
    ) -> Result<SchedulerRealization, SchedulerError>;
    fn remove(&self, timer_id: &str) -> Result<(), SchedulerError>;
    fn inspect(&self, timer_id: &str) -> Result<Option<SchedulerRealization>, SchedulerError>;
    fn list_owned(&self) -> Result<Vec<SchedulerRealization>, SchedulerError>;
    /// Fire due entries when this provider is the bounded in-process `internal`
    /// fallback (#5771). Native OS providers return empty.
    fn fire_due_if_internal(&self, _now_ms: i64) -> Vec<TimerTriggerRecord> {
        Vec::new()
    }
}

// ── Schedule Translation Helpers ────────────────────────────────────────

/// Compute the next due timestamp (best-effort advisory hint for native
/// providers; authoritative trigger time for the `internal` fallback).
pub fn compute_next_due_ms(schedule: &TimerSchedule, now_ms: i64) -> Option<i64> {
    match schedule {
        TimerSchedule::Once { run_at_ms } => Some(*run_at_ms),
        TimerSchedule::Interval {
            every_seconds,
            start_at_ms,
        } => {
            let step = (*every_seconds as i64).saturating_mul(1000);
            if step <= 0 {
                return None;
            }
            match start_at_ms {
                Some(start) if *start > now_ms => Some(*start),
                Some(start) => {
                    let elapsed = now_ms - start;
                    let slots = elapsed / step + 1;
                    Some(start + slots.saturating_mul(step))
                }
                None => Some(now_ms.saturating_add(step)),
            }
        }
        TimerSchedule::Cron { expression, .. } => next_cron_due_utc_ms(expression, now_ms),
    }
}

/// Deterministic next-match scanner for portable 5-field cron expressions
/// (`min hour dom mon dow`) in UTC, bounded to 366 days.
fn next_cron_due_utc_ms(expression: &str, now_ms: i64) -> Option<i64> {
    use chrono::{Datelike, Timelike};
    let fields: Vec<&str> = expression.split_whitespace().collect();
    let [min_f, hour_f, dom_f, mon_f, dow_f] = fields.as_slice() else {
        return None;
    };
    let mins = expand_cron_field(min_f, 0, 59, "minute").ok()?;
    let hours = expand_cron_field(hour_f, 0, 23, "hour").ok()?;
    let doms = expand_cron_field(dom_f, 1, 31, "day-of-month").ok()?;
    let mons = expand_cron_field(mon_f, 1, 12, "month").ok()?;
    let dows = expand_cron_field(dow_f, 0, 7, "day-of-week").ok()?;

    let matches = |list: &[Option<u32>], val: u32, is_dow: bool| {
        list.iter().any(|entry| match entry {
            None => true,
            Some(v) if is_dow => (*v % 7) == val,
            Some(v) => *v == val,
        })
    };

    let start_sec = (now_ms / 60_000 + 1).saturating_mul(60);
    let mut candidate = chrono::DateTime::<chrono::Utc>::from_timestamp(start_sec, 0)?;
    // Bounded search: up to 366 days of minutes (~527k iterations max).
    let max_steps = 366 * 24 * 60;
    for _ in 0..max_steps {
        if !matches(&mons, candidate.month(), false) {
            candidate += chrono::Duration::days(1);
            continue;
        }
        if !matches(&doms, candidate.day(), false)
            || !matches(&dows, candidate.weekday().num_days_from_sunday(), true)
        {
            candidate += chrono::Duration::hours(1);
            continue;
        }
        if !matches(&hours, candidate.hour(), false) {
            candidate += chrono::Duration::minutes(60 - candidate.minute() as i64);
            continue;
        }
        if matches(&mins, candidate.minute(), false) {
            return Some(candidate.timestamp_millis());
        }
        candidate += chrono::Duration::minutes(1);
    }
    None
}

/// Convert a portable 5-field cron expression (`min hour dom mon dow`) plus
/// IANA timezone into a systemd `OnCalendar=` value.
pub fn cron_to_systemd_calendar(
    expression: &str,
    timezone: &str,
) -> Result<String, SchedulerError> {
    let fields: Vec<&str> = expression.split_whitespace().collect();
    let [min_f, hour_f, dom_f, mon_f, dow_raw] = fields.as_slice() else {
        return Err(SchedulerError::new(
            SchedulerErrorKind::UnsupportedSchedule,
            format!("cron expression must have 5 fields, got {}", fields.len()),
        ));
    };
    let min = pad_single_digit(&validate_cron_field(min_f, 0, 59, "minute")?);
    let hour = pad_single_digit(&validate_cron_field(hour_f, 0, 23, "hour")?);
    let dom = validate_cron_field(dom_f, 1, 31, "day-of-month")?;
    let mon = validate_cron_field(mon_f, 1, 12, "month")?;
    let dow_part = if *dow_raw == "*" {
        String::new()
    } else {
        let converted = convert_cron_dow_to_systemd(dow_raw)?;
        format!("{converted} ")
    };
    let tz = timezone.trim();
    if tz.is_empty()
        || tz
            .chars()
            .any(|c| c.is_whitespace() || c == '\n' || c == '\r')
    {
        return Err(SchedulerError::new(
            SchedulerErrorKind::InvalidConfig,
            "invalid timezone for systemd OnCalendar",
        ));
    }
    Ok(format!("{dow_part}*-{mon}-{dom} {hour}:{min}:00 {tz}"))
}

fn pad_single_digit(field: &str) -> String {
    if field.len() == 1 && field.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
        format!("0{field}")
    } else {
        field.to_string()
    }
}

fn validate_cron_field(
    field: &str,
    min: u32,
    max: u32,
    label: &str,
) -> Result<String, SchedulerError> {
    if field == "*" {
        return Ok("*".to_string());
    }
    for part in field.split(',') {
        let (base, step_opt) = match part.split_once('/') {
            Some((b, s)) => (b, Some(s)),
            None => (part, None),
        };
        if let Some(s) = step_opt {
            let step: u32 = s.parse().map_err(|_| {
                SchedulerError::new(
                    SchedulerErrorKind::UnsupportedSchedule,
                    format!("invalid {label} step `{s}`"),
                )
            })?;
            if step == 0 || step > max.max(1) {
                return Err(SchedulerError::new(
                    SchedulerErrorKind::UnsupportedSchedule,
                    format!("{label} step `{step}` out of range"),
                ));
            }
        }
        if base == "*" {
            continue;
        }
        if let Some((start_s, end_s)) = base.split_once('-') {
            let start: u32 = start_s.parse().map_err(|_| {
                SchedulerError::new(
                    SchedulerErrorKind::UnsupportedSchedule,
                    format!("invalid {label} range start `{start_s}`"),
                )
            })?;
            let end: u32 = end_s.parse().map_err(|_| {
                SchedulerError::new(
                    SchedulerErrorKind::UnsupportedSchedule,
                    format!("invalid {label} range end `{end_s}`"),
                )
            })?;
            if start < min || end > max || start > end {
                return Err(SchedulerError::new(
                    SchedulerErrorKind::UnsupportedSchedule,
                    format!("{label} range `{base}` out of bounds ({min}..={max})"),
                ));
            }
        } else {
            let val: u32 = base.parse().map_err(|_| {
                SchedulerError::new(
                    SchedulerErrorKind::UnsupportedSchedule,
                    format!("invalid {label} value `{base}`"),
                )
            })?;
            if val < min || val > max {
                return Err(SchedulerError::new(
                    SchedulerErrorKind::UnsupportedSchedule,
                    format!("{label} value `{val}` out of bounds ({min}..={max})"),
                ));
            }
        }
    }
    Ok(field.to_string())
}

fn convert_cron_dow_to_systemd(raw: &str) -> Result<String, SchedulerError> {
    let day_name = |d: u32| -> Result<&'static str, SchedulerError> {
        match d {
            0 | 7 => Ok("Sun"),
            1 => Ok("Mon"),
            2 => Ok("Tue"),
            3 => Ok("Wed"),
            4 => Ok("Thu"),
            5 => Ok("Fri"),
            6 => Ok("Sat"),
            _ => Err(SchedulerError::new(
                SchedulerErrorKind::UnsupportedSchedule,
                format!("day-of-week `{d}` out of bounds (0..=7)"),
            )),
        }
    };
    let mut out = Vec::new();
    for part in raw.split(',') {
        if let Some((a, b)) = part.split_once('-') {
            let sa: u32 = a.parse().map_err(|_| {
                SchedulerError::new(
                    SchedulerErrorKind::UnsupportedSchedule,
                    format!("invalid day-of-week range `{part}`"),
                )
            })?;
            let sb: u32 = b.parse().map_err(|_| {
                SchedulerError::new(
                    SchedulerErrorKind::UnsupportedSchedule,
                    format!("invalid day-of-week range `{part}`"),
                )
            })?;
            out.push(format!("{}..{}", day_name(sa)?, day_name(sb)?));
        } else {
            let d: u32 = part.parse().map_err(|_| {
                SchedulerError::new(
                    SchedulerErrorKind::UnsupportedSchedule,
                    format!("invalid day-of-week `{part}`"),
                )
            })?;
            out.push(day_name(d)?.to_string());
        }
    }
    Ok(out.join(","))
}

/// Expand a portable 5-field cron expression into bounded launchd
/// `StartCalendarInterval` dictionaries (at most [`MAX_LAUNCHD_CALENDAR_INTERVALS`]).
pub fn cron_to_launchd_calendar_intervals(
    expression: &str,
) -> Result<Vec<BTreeMap<String, i64>>, SchedulerError> {
    let fields: Vec<&str> = expression.split_whitespace().collect();
    let [min_f, hour_f, dom_f, mon_f, dow_f] = fields.as_slice() else {
        return Err(SchedulerError::new(
            SchedulerErrorKind::UnsupportedSchedule,
            format!("cron expression must have 5 fields, got {}", fields.len()),
        ));
    };
    let mins = expand_cron_field(min_f, 0, 59, "minute")?;
    let hours = expand_cron_field(hour_f, 0, 23, "hour")?;
    let doms = expand_cron_field(dom_f, 1, 31, "day-of-month")?;
    let mons = expand_cron_field(mon_f, 1, 12, "month")?;
    let dows = expand_cron_field(dow_f, 0, 7, "day-of-week")?;

    let mut result = Vec::new();
    for m in &mins {
        for h in &hours {
            for d in &doms {
                for mo in &mons {
                    for dw in &dows {
                        if result.len() >= MAX_LAUNCHD_CALENDAR_INTERVALS {
                            return Err(SchedulerError::new(
                                SchedulerErrorKind::UnsupportedSchedule,
                                format!(
                                    "cron expression expands past launchd cap ({MAX_LAUNCHD_CALENDAR_INTERVALS} intervals)"
                                ),
                            ));
                        }
                        let mut map = BTreeMap::new();
                        if let Some(v) = m {
                            map.insert("Minute".to_string(), *v as i64);
                        }
                        if let Some(v) = h {
                            map.insert("Hour".to_string(), *v as i64);
                        }
                        if let Some(v) = d {
                            map.insert("Day".to_string(), *v as i64);
                        }
                        if let Some(v) = mo {
                            map.insert("Month".to_string(), *v as i64);
                        }
                        if let Some(v) = dw {
                            map.insert("Weekday".to_string(), (*v % 7) as i64);
                        }
                        result.push(map);
                    }
                }
            }
        }
    }
    Ok(result)
}

fn expand_cron_field(
    field: &str,
    min: u32,
    max: u32,
    label: &str,
) -> Result<Vec<Option<u32>>, SchedulerError> {
    if field == "*" {
        return Ok(vec![None]);
    }
    let _ = validate_cron_field(field, min, max, label)?;
    let mut vals = Vec::new();
    for part in field.split(',') {
        let (base, step) = match part.split_once('/') {
            Some((b, s)) => (b, s.parse::<u32>().unwrap_or(1)),
            None => (part, 1),
        };
        if base == "*" {
            let mut cur = min;
            while cur <= max {
                vals.push(Some(cur));
                cur = cur.saturating_add(step);
            }
        } else if let Some((a, b)) = base.split_once('-') {
            let start = a.parse::<u32>().unwrap_or(min);
            let end = b.parse::<u32>().unwrap_or(max);
            let mut cur = start;
            while cur <= end {
                vals.push(Some(cur));
                cur = cur.saturating_add(step);
            }
        } else {
            vals.push(Some(base.parse::<u32>().unwrap_or(min)));
        }
    }
    Ok(vals)
}

fn atomic_write_0600(path: &Path, content: &str) -> Result<(), SchedulerError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            let kind = if e.kind() == std::io::ErrorKind::PermissionDenied {
                SchedulerErrorKind::PermissionDenied
            } else {
                SchedulerErrorKind::InvalidConfig
            };
            SchedulerError::new(
                kind,
                format!("failed to create directory {}: {e}", parent.display()),
            )
        })?;
    }
    let tmp = path.with_extension(format!(
        "{}.tmp",
        path.extension().and_then(|s| s.to_str()).unwrap_or("unit")
    ));
    std::fs::write(&tmp, content.as_bytes()).map_err(|e| {
        let kind = if e.kind() == std::io::ErrorKind::PermissionDenied {
            SchedulerErrorKind::PermissionDenied
        } else {
            SchedulerErrorKind::CommandFailed
        };
        SchedulerError::new(kind, format!("failed to write {}: {e}", tmp.display()))
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path).map_err(|e| {
        SchedulerError::new(
            SchedulerErrorKind::CommandFailed,
            format!(
                "failed to rename {} -> {}: {e}",
                tmp.display(),
                path.display()
            ),
        )
    })?;
    Ok(())
}

fn classify_io_err(action: &str, err: std::io::Error) -> SchedulerError {
    if err.kind() == std::io::ErrorKind::NotFound {
        SchedulerError::new(
            SchedulerErrorKind::ManagerUnavailable,
            format!("{action}: binary not found ({err})"),
        )
    } else if err.kind() == std::io::ErrorKind::PermissionDenied {
        SchedulerError::new(
            SchedulerErrorKind::PermissionDenied,
            format!("{action}: permission denied ({err})"),
        )
    } else {
        SchedulerError::new(
            SchedulerErrorKind::CommandFailed,
            format!("{action}: {err}"),
        )
    }
}

fn escape_systemd_arg(arg: &str) -> String {
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    for ch in arg.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '%' => out.push_str("%%"),
            '\n' | '\r' => out.push(' '),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn escape_xml(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

fn parse_marker_value(content: &str, prefix: &str) -> Option<String> {
    content.lines().find_map(|line| {
        line.trim()
            .strip_prefix(prefix)
            .map(|v| v.trim().to_string())
    })
}

// ── Linux user-scope systemd Provider ───────────────────────────────────

#[derive(Clone)]
pub struct SystemdUserProvider {
    agent_id: String,
    unit_dir: PathBuf,
    trigger_dir: PathBuf,
    dispatcher_bin: PathBuf,
    env: Vec<(String, String)>,
    runner: Arc<dyn CommandRunner>,
}

impl SystemdUserProvider {
    pub fn new(
        agent_id: String,
        unit_dir: PathBuf,
        trigger_dir: PathBuf,
        dispatcher_bin: PathBuf,
        env: Vec<(String, String)>,
        runner: Arc<dyn CommandRunner>,
    ) -> Self {
        Self {
            agent_id,
            unit_dir,
            trigger_dir,
            dispatcher_bin,
            env,
            runner,
        }
    }

    pub fn default_unit_dir() -> PathBuf {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            if !xdg.trim().is_empty() {
                return PathBuf::from(xdg).join("systemd/user");
            }
        }
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
        PathBuf::from(home).join(".config/systemd/user")
    }

    fn env_refs(&self) -> Vec<(&str, &str)> {
        self.env
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect()
    }

    fn unit_stem(timer_id: &str) -> String {
        format!("nession-timer-{timer_id}")
    }

    fn timer_path(&self, timer_id: &str) -> PathBuf {
        self.unit_dir
            .join(format!("{}.timer", Self::unit_stem(timer_id)))
    }

    fn service_path(&self, timer_id: &str) -> PathBuf {
        self.unit_dir
            .join(format!("{}.service", Self::unit_stem(timer_id)))
    }

    fn ensure_owned_or_absent(&self, path: &Path) -> Result<Option<String>, SchedulerError> {
        if !path.exists() {
            return Ok(None);
        }
        let content = std::fs::read_to_string(path).map_err(|e| {
            SchedulerError::new(
                SchedulerErrorKind::PermissionDenied,
                format!("cannot inspect existing unit {}: {e}", path.display()),
            )
        })?;
        if !content.contains(SYSTEMD_OWNERSHIP_MARKER) {
            return Err(SchedulerError::new(
                SchedulerErrorKind::OwnershipViolation,
                format!(
                    "refusing to mutate foreign systemd unit {} (missing ownership marker)",
                    path.display()
                ),
            ));
        }
        Ok(Some(content))
    }

    pub fn render_service(&self, item: &TimerDesiredItem) -> String {
        let argv = build_opaque_dispatch_argv(
            &self.dispatcher_bin,
            &self.trigger_dir,
            &self.agent_id,
            &item.definition.timer_id,
            item.epoch,
            item.definition.revision,
            "systemd",
        );
        let exec_start = argv
            .iter()
            .map(|a| escape_systemd_arg(a))
            .collect::<Vec<_>>()
            .join(" ");
        format!(
            "{SYSTEMD_OWNERSHIP_MARKER}\n\
             # X-Nession-Timer-Id={}\n\
             # X-Nession-Timer-Epoch={}\n\
             # X-Nession-Timer-Revision={}\n\
             # X-Nession-Agent-Id={}\n\
             [Unit]\n\
             Description=Nession Timer Dispatcher ({})\n\n\
             [Service]\n\
             Type=oneshot\n\
             ExecStart={exec_start}\n",
            item.definition.timer_id,
            item.epoch,
            item.definition.revision,
            self.agent_id,
            item.definition.timer_id,
        )
    }

    pub fn render_timer(&self, item: &TimerDesiredItem) -> Result<String, SchedulerError> {
        let schedule_lines = match &item.definition.schedule {
            TimerSchedule::Once { run_at_ms } => {
                let secs = run_at_ms / 1000;
                let dt =
                    chrono::DateTime::<chrono::Utc>::from_timestamp(secs, 0).ok_or_else(|| {
                        SchedulerError::new(
                            SchedulerErrorKind::UnsupportedSchedule,
                            format!("invalid once timestamp {run_at_ms}"),
                        )
                    })?;
                format!("OnCalendar={} UTC\n", dt.format("%Y-%m-%d %H:%M:%S"))
            }
            TimerSchedule::Interval { every_seconds, .. } => {
                format!("OnBootSec={every_seconds}s\nOnUnitActiveSec={every_seconds}s\n")
            }
            TimerSchedule::Cron {
                expression,
                timezone,
            } => {
                let cal = cron_to_systemd_calendar(expression, timezone)?;
                format!("OnCalendar={cal}\n")
            }
        };
        let persistent = matches!(
            item.definition.execution_policy.missed_slot,
            TimerMissedSlotPolicy::BoundedCatchUp
        );
        Ok(format!(
            "{SYSTEMD_OWNERSHIP_MARKER}\n\
             # X-Nession-Timer-Id={}\n\
             # X-Nession-Timer-Epoch={}\n\
             # X-Nession-Timer-Revision={}\n\
             # X-Nession-Agent-Id={}\n\
             [Unit]\n\
             Description=Nession Timer ({})\n\n\
             [Timer]\n\
             {schedule_lines}AccuracySec=1s\n\
             Persistent={persistent}\n\
             Unit={}.service\n\n\
             [Install]\n\
             WantedBy=timers.target\n",
            item.definition.timer_id,
            item.epoch,
            item.definition.revision,
            self.agent_id,
            item.definition.timer_id,
            Self::unit_stem(&item.definition.timer_id),
        ))
    }

    fn base_info(
        availability: TimerProviderAvailability,
        reason: Option<String>,
        user_manager_active: bool,
        linger_enabled: Option<bool>,
    ) -> TimerSchedulerProviderInfo {
        TimerSchedulerProviderInfo {
            provider_kind: "systemd".to_string(),
            availability,
            reason,
            supported_schedules: vec!["once".into(), "interval".into(), "cron".into()],
            survives_agent_restart: true,
            survives_reboot: linger_enabled.unwrap_or(false),
            timezone_dst_semantics:
                "systemd OnCalendar evaluates IANA timezone rules natively".to_string(),
            missed_trigger_semantics:
                "Persistent=true only when missed_slot is bounded_catch_up; requires user manager and linger across logout/reboot".to_string(),
            permissions_required: "user-scope D-Bus / systemd --user manager (no root/sudo)".to_string(),
            user_manager_active,
            linger_enabled,
            domain: Some("user".to_string()),
        }
    }
}

impl SchedulerProvider for SystemdUserProvider {
    fn kind(&self) -> &'static str {
        "systemd"
    }

    fn probe(&self) -> TimerSchedulerProviderInfo {
        if !self.unit_dir.is_absolute() {
            return Self::base_info(
                TimerProviderAvailability::Denied,
                Some(format!(
                    "unit_dir must be an absolute path: {}",
                    self.unit_dir.display()
                )),
                false,
                None,
            );
        }
        let env = self.env_refs();
        let res = match self
            .runner
            .run("systemctl", &["--user", "show-environment"], &env)
        {
            Ok(out) => out,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Self::base_info(
                    TimerProviderAvailability::Unsupported,
                    Some("systemctl binary not found".into()),
                    false,
                    None,
                );
            }
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                return Self::base_info(
                    TimerProviderAvailability::Denied,
                    Some(format!("systemctl permission denied: {e}")),
                    false,
                    None,
                );
            }
            Err(e) => {
                return Self::base_info(
                    TimerProviderAvailability::Degraded,
                    Some(format!("systemctl probe failed: {e}")),
                    false,
                    None,
                );
            }
        };

        if res.status != 0 {
            let detail = res.stderr.trim().to_string();
            let lower = detail.to_ascii_lowercase();
            let availability =
                if lower.contains("permission denied") || lower.contains("access denied") {
                    TimerProviderAvailability::Denied
                } else {
                    TimerProviderAvailability::Degraded
                };
            let reason = if detail.is_empty() {
                format!(
                    "systemctl --user show-environment exited with {}",
                    res.status
                )
            } else {
                detail
            };
            return Self::base_info(availability, Some(reason), false, None);
        }

        // Read-only linger check; never calls enable-linger.
        let linger_enabled = std::env::var("USER")
            .ok()
            .filter(|u| !u.trim().is_empty())
            .and_then(|user| {
                self.runner
                    .run("loginctl", &["show-user", &user, "-p", "Linger"], &env)
                    .ok()
                    .filter(|o| o.status == 0)
                    .and_then(|o| {
                        let s = o.stdout.trim();
                        if s.contains("Linger=yes") {
                            Some(true)
                        } else if s.contains("Linger=no") {
                            Some(false)
                        } else {
                            None
                        }
                    })
            });

        Self::base_info(
            TimerProviderAvailability::Available,
            None,
            true,
            linger_enabled,
        )
    }

    fn install_or_update(
        &self,
        item: &TimerDesiredItem,
    ) -> Result<SchedulerRealization, SchedulerError> {
        let timer_id = &item.definition.timer_id;
        validate_timer_id(timer_id)
            .map_err(|e| SchedulerError::new(SchedulerErrorKind::InvalidConfig, e.message))?;

        let service_path = self.service_path(timer_id);
        let timer_path = self.timer_path(timer_id);
        let _ = self.ensure_owned_or_absent(&service_path)?;
        let _ = self.ensure_owned_or_absent(&timer_path)?;

        let service_body = self.render_service(item);
        let timer_body = self.render_timer(item)?;
        atomic_write_0600(&service_path, &service_body)?;
        atomic_write_0600(&timer_path, &timer_body)?;

        let env = self.env_refs();
        let reload = self
            .runner
            .run("systemctl", &["--user", "daemon-reload"], &env)
            .map_err(|e| classify_io_err("systemctl --user daemon-reload", e))?;
        if reload.status != 0 {
            return Err(SchedulerError::new(
                SchedulerErrorKind::CommandFailed,
                format!("systemctl daemon-reload failed: {}", reload.stderr.trim()),
            ));
        }

        let unit_name = format!("{}.timer", Self::unit_stem(timer_id));
        let action = if item.definition.enabled {
            "enable"
        } else {
            "disable"
        };
        let ctl = self
            .runner
            .run("systemctl", &["--user", action, "--now", &unit_name], &env)
            .map_err(|e| classify_io_err("systemctl --user enable/disable", e))?;
        if ctl.status != 0 && item.definition.enabled {
            return Err(SchedulerError::new(
                SchedulerErrorKind::CommandFailed,
                format!(
                    "systemctl {action} --now {unit_name} failed: {}",
                    ctl.stderr.trim()
                ),
            ));
        }

        let now_ms = chrono::Utc::now().timestamp_millis();
        Ok(SchedulerRealization {
            timer_id: timer_id.clone(),
            epoch: item.epoch,
            revision: item.definition.revision,
            enabled: item.definition.enabled,
            provider_kind: "systemd".to_string(),
            unit_name,
            unit_path: Some(timer_path),
            active: item.definition.enabled,
            next_due_at_ms: compute_next_due_ms(&item.definition.schedule, now_ms),
        })
    }

    fn remove(&self, timer_id: &str) -> Result<(), SchedulerError> {
        validate_timer_id(timer_id)
            .map_err(|e| SchedulerError::new(SchedulerErrorKind::InvalidConfig, e.message))?;
        let timer_path = self.timer_path(timer_id);
        let service_path = self.service_path(timer_id);
        let timer_exists = self.ensure_owned_or_absent(&timer_path)?.is_some();
        let service_exists = self.ensure_owned_or_absent(&service_path)?.is_some();
        if !timer_exists && !service_exists {
            return Ok(());
        }

        let env = self.env_refs();
        let unit_name = format!("{}.timer", Self::unit_stem(timer_id));
        let _ = self.runner.run(
            "systemctl",
            &["--user", "disable", "--now", &unit_name],
            &env,
        );
        if timer_exists {
            let _ = std::fs::remove_file(&timer_path);
        }
        if service_exists {
            let _ = std::fs::remove_file(&service_path);
        }
        let _ = self
            .runner
            .run("systemctl", &["--user", "daemon-reload"], &env);
        Ok(())
    }

    fn inspect(&self, timer_id: &str) -> Result<Option<SchedulerRealization>, SchedulerError> {
        let timer_path = self.timer_path(timer_id);
        let Some(content) = self.ensure_owned_or_absent(&timer_path)? else {
            return Ok(None);
        };
        let epoch = parse_marker_value(&content, "# X-Nession-Timer-Epoch=")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let revision = parse_marker_value(&content, "# X-Nession-Timer-Revision=")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        Ok(Some(SchedulerRealization {
            timer_id: timer_id.to_string(),
            epoch,
            revision,
            enabled: true,
            provider_kind: "systemd".to_string(),
            unit_name: format!("{}.timer", Self::unit_stem(timer_id)),
            unit_path: Some(timer_path),
            active: true,
            next_due_at_ms: None,
        }))
    }

    fn list_owned(&self) -> Result<Vec<SchedulerRealization>, SchedulerError> {
        if !self.unit_dir.exists() {
            return Ok(Vec::new());
        }
        let mut owned = Vec::new();
        let entries = std::fs::read_dir(&self.unit_dir).map_err(|e| {
            SchedulerError::new(
                SchedulerErrorKind::PermissionDenied,
                format!("cannot read {}: {e}", self.unit_dir.display()),
            )
        })?;
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(file_name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let Some(rest) = file_name.strip_prefix("nession-timer-") else {
                continue;
            };
            let Some(timer_id) = rest.strip_suffix(".timer") else {
                continue;
            };
            let Ok(content) = std::fs::read_to_string(&path) else {
                continue;
            };
            if !content.contains(SYSTEMD_OWNERSHIP_MARKER) {
                continue;
            }
            let epoch = parse_marker_value(&content, "# X-Nession-Timer-Epoch=")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            let revision = parse_marker_value(&content, "# X-Nession-Timer-Revision=")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            owned.push(SchedulerRealization {
                timer_id: timer_id.to_string(),
                epoch,
                revision,
                enabled: true,
                provider_kind: "systemd".to_string(),
                unit_name: file_name.to_string(),
                unit_path: Some(path),
                active: true,
                next_due_at_ms: None,
            });
        }
        owned.sort_by(|a, b| a.timer_id.cmp(&b.timer_id));
        Ok(owned)
    }
}

// ── macOS user-scope launchd Provider ───────────────────────────────────

#[derive(Clone)]
pub struct LaunchdUserProvider {
    agent_id: String,
    agents_dir: PathBuf,
    trigger_dir: PathBuf,
    dispatcher_bin: PathBuf,
    uid: u32,
    runner: Arc<dyn CommandRunner>,
}

impl LaunchdUserProvider {
    pub fn new(
        agent_id: String,
        agents_dir: PathBuf,
        trigger_dir: PathBuf,
        dispatcher_bin: PathBuf,
        uid: u32,
        runner: Arc<dyn CommandRunner>,
    ) -> Self {
        Self {
            agent_id,
            agents_dir,
            trigger_dir,
            dispatcher_bin,
            uid,
            runner,
        }
    }

    pub fn default_agents_dir() -> PathBuf {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
        PathBuf::from(home).join("Library/LaunchAgents")
    }

    fn label(timer_id: &str) -> String {
        format!("com.nession.timer.{timer_id}")
    }

    fn plist_path(&self, timer_id: &str) -> PathBuf {
        self.agents_dir
            .join(format!("{}.plist", Self::label(timer_id)))
    }

    fn ensure_owned_or_absent(&self, path: &Path) -> Result<Option<String>, SchedulerError> {
        if !path.exists() {
            return Ok(None);
        }
        let content = std::fs::read_to_string(path).map_err(|e| {
            SchedulerError::new(
                SchedulerErrorKind::PermissionDenied,
                format!("cannot inspect existing plist {}: {e}", path.display()),
            )
        })?;
        if !content.contains(LAUNCHD_OWNERSHIP_MARKER) {
            return Err(SchedulerError::new(
                SchedulerErrorKind::OwnershipViolation,
                format!(
                    "refusing to mutate foreign launchd plist {} (missing ownership marker)",
                    path.display()
                ),
            ));
        }
        Ok(Some(content))
    }

    fn detect_domain(&self) -> Result<String, TimerSchedulerProviderInfo> {
        let gui = format!("gui/{}", self.uid);
        let user = format!("user/{}", self.uid);
        match self.runner.run("launchctl", &["print", &gui], &[]) {
            Ok(out) if out.status == 0 => return Ok(gui),
            Ok(out) => {
                let lower = out.stderr.to_ascii_lowercase();
                if lower.contains("permission denied") || lower.contains("operation not permitted")
                {
                    return Err(Self::base_info(
                        TimerProviderAvailability::Denied,
                        Some(out.stderr.trim().to_string()),
                        false,
                        Some(gui),
                    ));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(Self::base_info(
                    TimerProviderAvailability::Unsupported,
                    Some("launchctl binary not found".into()),
                    false,
                    None,
                ));
            }
            Err(e) => {
                return Err(Self::base_info(
                    TimerProviderAvailability::Degraded,
                    Some(format!("launchctl probe failed: {e}")),
                    false,
                    Some(gui),
                ));
            }
        }
        match self.runner.run("launchctl", &["print", &user], &[]) {
            Ok(out) if out.status == 0 => Ok(user),
            Ok(out) => Err(Self::base_info(
                TimerProviderAvailability::Degraded,
                Some(format!(
                    "no active launchd gui/user domain: {}",
                    out.stderr.trim()
                )),
                false,
                Some(user),
            )),
            Err(e) => Err(Self::base_info(
                TimerProviderAvailability::Degraded,
                Some(format!("launchctl user domain probe failed: {e}")),
                false,
                Some(user),
            )),
        }
    }

    pub fn render_plist(&self, item: &TimerDesiredItem) -> Result<String, SchedulerError> {
        let local_offset = *chrono::Local::now().offset();
        self.render_plist_with_offset(item, local_offset)
    }

    /// Render a `launchd` LaunchAgent plist using the given host local UTC
    /// offset for `Once` schedules (`StartCalendarInterval` is always
    /// evaluated in local wall-clock time by `launchd`, #5771).
    pub fn render_plist_with_offset(
        &self,
        item: &TimerDesiredItem,
        local_offset: chrono::FixedOffset,
    ) -> Result<String, SchedulerError> {
        let label = Self::label(&item.definition.timer_id);
        let mut argv = build_opaque_dispatch_argv(
            &self.dispatcher_bin,
            &self.trigger_dir,
            &self.agent_id,
            &item.definition.timer_id,
            item.epoch,
            item.definition.revision,
            "launchd",
        );
        if let TimerSchedule::Once { run_at_ms } = &item.definition.schedule {
            argv.push("--planned-slot".to_string());
            argv.push(run_at_ms.to_string());
        }
        let args_xml = argv
            .iter()
            .map(|a| format!("    <string>{}</string>", escape_xml(a)))
            .collect::<Vec<_>>()
            .join("\n");
        let (schedule_comment, schedule_xml) = match &item.definition.schedule {
            TimerSchedule::Interval { every_seconds, .. } => (
                "<!-- X-Nession-Schedule-Kind: interval -->\n".to_string(),
                format!("  <key>StartInterval</key>\n  <integer>{every_seconds}</integer>\n"),
            ),
            TimerSchedule::Cron { expression, .. } => {
                let dicts = cron_to_launchd_calendar_intervals(expression)?;
                let mut xml = String::from("  <key>StartCalendarInterval</key>\n  <array>\n");
                for dict in dicts {
                    xml.push_str("    <dict>\n");
                    for (k, v) in dict {
                        xml.push_str(&format!("      <key>{k}</key><integer>{v}</integer>\n"));
                    }
                    xml.push_str("    </dict>\n");
                }
                xml.push_str("  </array>\n");
                ("<!-- X-Nession-Schedule-Kind: cron -->\n".to_string(), xml)
            }
            TimerSchedule::Once { run_at_ms } => {
                use chrono::{Datelike, TimeZone, Timelike};
                let secs = run_at_ms / 1000;
                let dt_utc =
                    chrono::DateTime::<chrono::Utc>::from_timestamp(secs, 0).ok_or_else(|| {
                        SchedulerError::new(
                            SchedulerErrorKind::UnsupportedSchedule,
                            format!("invalid once timestamp {run_at_ms}"),
                        )
                    })?;
                let local_dt = local_offset.from_utc_datetime(&dt_utc.naive_utc());
                (
                    format!(
                        "<!-- X-Nession-Schedule-Kind: once -->\n<!-- X-Nession-Once-Run-At-Ms: {run_at_ms} -->\n"
                    ),
                    format!(
                        "  <key>StartCalendarInterval</key>\n  <dict>\n    <key>Month</key><integer>{}</integer>\n    <key>Day</key><integer>{}</integer>\n    <key>Hour</key><integer>{}</integer>\n    <key>Minute</key><integer>{}</integer>\n  </dict>\n",
                        local_dt.month(),
                        local_dt.day(),
                        local_dt.hour(),
                        local_dt.minute()
                    ),
                )
            }
        };
        Ok(format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <!-- {LAUNCHD_OWNERSHIP_MARKER} -->\n\
             <!-- X-Nession-Timer-Id: {} -->\n\
             <!-- X-Nession-Timer-Epoch: {} -->\n\
             <!-- X-Nession-Timer-Revision: {} -->\n\
             <!-- X-Nession-Agent-Id: {} -->\n\
             {schedule_comment}\
             <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
             <plist version=\"1.0\">\n\
             <dict>\n\
               <key>Label</key>\n\
               <string>{}</string>\n\
               <key>ProgramArguments</key>\n\
               <array>\n\
             {args_xml}\n\
               </array>\n\
             {schedule_xml}  <key>RunAtLoad</key>\n\
               <false/>\n\
             </dict>\n\
             </plist>\n",
            item.definition.timer_id,
            item.epoch,
            item.definition.revision,
            self.agent_id,
            escape_xml(&label),
        ))
    }

    fn base_info(
        availability: TimerProviderAvailability,
        reason: Option<String>,
        user_manager_active: bool,
        domain: Option<String>,
    ) -> TimerSchedulerProviderInfo {
        TimerSchedulerProviderInfo {
            provider_kind: "launchd".to_string(),
            availability,
            reason,
            supported_schedules: vec!["once".into(), "interval".into(), "cron".into()],
            survives_agent_restart: true,
            survives_reboot: false,
            timezone_dst_semantics:
                "launchd StartCalendarInterval uses host local wall clock; non-local IANA timezones are not natively evaluated".to_string(),
            missed_trigger_semantics:
                "launchd coalesces missed StartCalendarInterval triggers across sleep only while user is logged in; does not match systemd Persistent across reboot or logout".to_string(),
            permissions_required: "user-scope launchd gui/<uid> or user/<uid> domain (~/Library/LaunchAgents)".to_string(),
            user_manager_active,
            linger_enabled: None,
            domain,
        }
    }
}

fn parse_launchd_comment_u64(content: &str, key: &str) -> Option<u64> {
    let needle = format!("<!-- {key}: ");
    content.lines().find_map(|line| {
        line.trim()
            .strip_prefix(&needle)
            .and_then(|rest| rest.strip_suffix(" -->"))
            .and_then(|v| v.trim().parse::<u64>().ok())
    })
}

impl SchedulerProvider for LaunchdUserProvider {
    fn kind(&self) -> &'static str {
        "launchd"
    }

    fn probe(&self) -> TimerSchedulerProviderInfo {
        if !self.agents_dir.is_absolute() {
            return Self::base_info(
                TimerProviderAvailability::Denied,
                Some(format!(
                    "agents_dir must be an absolute path: {}",
                    self.agents_dir.display()
                )),
                false,
                None,
            );
        }
        match self.detect_domain() {
            Ok(domain) => Self::base_info(
                TimerProviderAvailability::Available,
                None,
                true,
                Some(domain),
            ),
            Err(info) => info,
        }
    }

    fn install_or_update(
        &self,
        item: &TimerDesiredItem,
    ) -> Result<SchedulerRealization, SchedulerError> {
        let timer_id = &item.definition.timer_id;
        validate_timer_id(timer_id)
            .map_err(|e| SchedulerError::new(SchedulerErrorKind::InvalidConfig, e.message))?;
        let domain = self.detect_domain().map_err(|info| {
            let kind = match info.availability {
                TimerProviderAvailability::Denied => SchedulerErrorKind::PermissionDenied,
                _ => SchedulerErrorKind::ManagerUnavailable,
            };
            SchedulerError::new(
                kind,
                info.reason.unwrap_or_else(|| "launchd unavailable".into()),
            )
        })?;
        let plist_path = self.plist_path(timer_id);
        let _ = self.ensure_owned_or_absent(&plist_path)?;
        let plist_body = self.render_plist(item)?;
        atomic_write_0600(&plist_path, &plist_body)?;

        let label = Self::label(timer_id);
        let service_target = format!("{domain}/{label}");
        // Ignore not-loaded errors when refreshing an existing label.
        let _ = self
            .runner
            .run("launchctl", &["bootout", &service_target], &[]);
        if item.definition.enabled {
            let boot = self
                .runner
                .run(
                    "launchctl",
                    &["bootstrap", &domain, &plist_path.to_string_lossy()],
                    &[],
                )
                .map_err(|e| classify_io_err("launchctl bootstrap", e))?;
            if boot.status != 0 {
                return Err(SchedulerError::new(
                    SchedulerErrorKind::CommandFailed,
                    format!("launchctl bootstrap failed: {}", boot.stderr.trim()),
                ));
            }
        }
        let now_ms = chrono::Utc::now().timestamp_millis();
        Ok(SchedulerRealization {
            timer_id: timer_id.clone(),
            epoch: item.epoch,
            revision: item.definition.revision,
            enabled: item.definition.enabled,
            provider_kind: "launchd".to_string(),
            unit_name: label,
            unit_path: Some(plist_path),
            active: item.definition.enabled,
            next_due_at_ms: compute_next_due_ms(&item.definition.schedule, now_ms),
        })
    }

    fn remove(&self, timer_id: &str) -> Result<(), SchedulerError> {
        validate_timer_id(timer_id)
            .map_err(|e| SchedulerError::new(SchedulerErrorKind::InvalidConfig, e.message))?;
        let plist_path = self.plist_path(timer_id);
        if self.ensure_owned_or_absent(&plist_path)?.is_none() {
            return Ok(());
        }
        if let Ok(domain) = self.detect_domain() {
            let target = format!("{domain}/{}", Self::label(timer_id));
            let _ = self.runner.run("launchctl", &["bootout", &target], &[]);
        }
        let _ = std::fs::remove_file(&plist_path);
        Ok(())
    }

    fn inspect(&self, timer_id: &str) -> Result<Option<SchedulerRealization>, SchedulerError> {
        let plist_path = self.plist_path(timer_id);
        let Some(content) = self.ensure_owned_or_absent(&plist_path)? else {
            return Ok(None);
        };
        Ok(Some(SchedulerRealization {
            timer_id: timer_id.to_string(),
            epoch: parse_launchd_comment_u64(&content, "X-Nession-Timer-Epoch").unwrap_or(0),
            revision: parse_launchd_comment_u64(&content, "X-Nession-Timer-Revision").unwrap_or(0),
            enabled: true,
            provider_kind: "launchd".to_string(),
            unit_name: Self::label(timer_id),
            unit_path: Some(plist_path),
            active: true,
            next_due_at_ms: None,
        }))
    }

    fn list_owned(&self) -> Result<Vec<SchedulerRealization>, SchedulerError> {
        if !self.agents_dir.exists() {
            return Ok(Vec::new());
        }
        let mut owned = Vec::new();
        let entries = std::fs::read_dir(&self.agents_dir).map_err(|e| {
            SchedulerError::new(
                SchedulerErrorKind::PermissionDenied,
                format!("cannot read {}: {e}", self.agents_dir.display()),
            )
        })?;
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(file_name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let Some(rest) = file_name.strip_prefix("com.nession.timer.") else {
                continue;
            };
            let Some(timer_id) = rest.strip_suffix(".plist") else {
                continue;
            };
            let Ok(content) = std::fs::read_to_string(&path) else {
                continue;
            };
            if !content.contains(LAUNCHD_OWNERSHIP_MARKER) {
                continue;
            }
            owned.push(SchedulerRealization {
                timer_id: timer_id.to_string(),
                epoch: parse_launchd_comment_u64(&content, "X-Nession-Timer-Epoch").unwrap_or(0),
                revision: parse_launchd_comment_u64(&content, "X-Nession-Timer-Revision")
                    .unwrap_or(0),
                enabled: true,
                provider_kind: "launchd".to_string(),
                unit_name: Self::label(timer_id),
                unit_path: Some(path),
                active: true,
                next_due_at_ms: None,
            });
        }
        owned.sort_by(|a, b| a.timer_id.cmp(&b.timer_id));
        Ok(owned)
    }
}

// ── Bounded In-Process Fallback Provider ────────────────────────────────

struct InternalEntry {
    item: TimerDesiredItem,
    next_due_at_ms: Option<i64>,
}

/// Bounded in-process fallback provider. Explicitly reports
/// `survives_agent_restart = false` and never pretends to match OS persistence.
pub struct InternalSchedulerProvider {
    agent_id: String,
    queue: Option<DurableTriggerQueue>,
    entries: Mutex<BTreeMap<String, InternalEntry>>,
}

impl InternalSchedulerProvider {
    pub fn new(agent_id: String, queue: Option<DurableTriggerQueue>) -> Self {
        Self {
            agent_id,
            queue,
            entries: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn in_memory() -> Self {
        Self::new("local".to_string(), None)
    }

    /// Fire any due enabled entries into the durable trigger queue.
    pub fn fire_due(&self, now_ms: i64) -> Vec<TimerTriggerRecord> {
        let mut emitted = Vec::new();
        let Ok(mut guard) = self.entries.lock() else {
            return emitted;
        };
        for entry in guard.values_mut() {
            if !entry.item.definition.enabled {
                continue;
            }
            let Some(due) = entry.next_due_at_ms else {
                continue;
            };
            if due > now_ms {
                continue;
            }
            let rec = TimerTriggerRecord {
                trigger_id: format!("trig-{}", uuid::Uuid::new_v4().simple()),
                agent_id: self.agent_id.clone(),
                timer_id: entry.item.definition.timer_id.clone(),
                epoch: entry.item.epoch,
                revision: entry.item.definition.revision,
                planned_slot_ms: due,
                enqueued_at_ms: now_ms,
                provider_kind: "internal".to_string(),
            };
            if let Some(queue) = &self.queue {
                let _ = queue.enqueue(&rec);
            }
            entry.next_due_at_ms = match &entry.item.definition.schedule {
                TimerSchedule::Once { .. } => None,
                other => compute_next_due_ms(other, now_ms),
            };
            emitted.push(rec);
        }
        emitted
    }
}

impl SchedulerProvider for InternalSchedulerProvider {
    fn kind(&self) -> &'static str {
        "internal"
    }

    fn probe(&self) -> TimerSchedulerProviderInfo {
        TimerSchedulerProviderInfo {
            provider_kind: "internal".to_string(),
            availability: TimerProviderAvailability::Available,
            reason: None,
            supported_schedules: vec!["once".into(), "interval".into(), "cron".into()],
            survives_agent_restart: false,
            survives_reboot: false,
            timezone_dst_semantics: "in-process fallback; cron evaluation requires reconcile"
                .to_string(),
            missed_trigger_semantics: "in-process bounded fallback; does not survive agent restart"
                .to_string(),
            permissions_required: "none (Agent process memory)".to_string(),
            user_manager_active: true,
            linger_enabled: None,
            domain: Some("process".to_string()),
        }
    }

    fn install_or_update(
        &self,
        item: &TimerDesiredItem,
    ) -> Result<SchedulerRealization, SchedulerError> {
        validate_timer_id(&item.definition.timer_id)
            .map_err(|e| SchedulerError::new(SchedulerErrorKind::InvalidConfig, e.message))?;
        let mut guard = self.entries.lock().map_err(|_| {
            SchedulerError::new(
                SchedulerErrorKind::CommandFailed,
                "internal scheduler lock poisoned",
            )
        })?;
        if !guard.contains_key(&item.definition.timer_id)
            && guard.len() >= TIMER_RECONCILE_MAX_ENTRIES
        {
            return Err(SchedulerError::new(
                SchedulerErrorKind::InvalidConfig,
                format!("internal scheduler cap ({TIMER_RECONCILE_MAX_ENTRIES}) reached"),
            ));
        }
        let now_ms = chrono::Utc::now().timestamp_millis();
        let next_due = if item.definition.enabled {
            compute_next_due_ms(&item.definition.schedule, now_ms)
        } else {
            None
        };
        guard.insert(
            item.definition.timer_id.clone(),
            InternalEntry {
                item: item.clone(),
                next_due_at_ms: next_due,
            },
        );
        Ok(SchedulerRealization {
            timer_id: item.definition.timer_id.clone(),
            epoch: item.epoch,
            revision: item.definition.revision,
            enabled: item.definition.enabled,
            provider_kind: "internal".to_string(),
            unit_name: format!("internal:{}", item.definition.timer_id),
            unit_path: None,
            active: item.definition.enabled,
            next_due_at_ms: next_due,
        })
    }

    fn remove(&self, timer_id: &str) -> Result<(), SchedulerError> {
        if let Ok(mut guard) = self.entries.lock() {
            guard.remove(timer_id);
        }
        Ok(())
    }

    fn inspect(&self, timer_id: &str) -> Result<Option<SchedulerRealization>, SchedulerError> {
        let Ok(guard) = self.entries.lock() else {
            return Ok(None);
        };
        Ok(guard.get(timer_id).map(|e| SchedulerRealization {
            timer_id: timer_id.to_string(),
            epoch: e.item.epoch,
            revision: e.item.definition.revision,
            enabled: e.item.definition.enabled,
            provider_kind: "internal".to_string(),
            unit_name: format!("internal:{timer_id}"),
            unit_path: None,
            active: e.item.definition.enabled,
            next_due_at_ms: e.next_due_at_ms,
        }))
    }

    fn list_owned(&self) -> Result<Vec<SchedulerRealization>, SchedulerError> {
        let Ok(guard) = self.entries.lock() else {
            return Ok(Vec::new());
        };
        Ok(guard
            .iter()
            .map(|(id, e)| SchedulerRealization {
                timer_id: id.clone(),
                epoch: e.item.epoch,
                revision: e.item.definition.revision,
                enabled: e.item.definition.enabled,
                provider_kind: "internal".to_string(),
                unit_name: format!("internal:{id}"),
                unit_path: None,
                active: e.item.definition.enabled,
                next_due_at_ms: e.next_due_at_ms,
            })
            .collect())
    }

    fn fire_due_if_internal(&self, now_ms: i64) -> Vec<TimerTriggerRecord> {
        self.fire_due(now_ms)
    }
}

// ── Scheduler Registry ──────────────────────────────────────────────────

/// Composes probed local `SchedulerProvider`s. An explicitly requested
/// provider that is unknown or unavailable fails closed — zero silent fallback.
pub struct SchedulerRegistry {
    providers: Vec<Arc<dyn SchedulerProvider>>,
    requested_provider: Option<String>,
}

impl SchedulerRegistry {
    pub fn new(
        providers: Vec<Arc<dyn SchedulerProvider>>,
        requested_provider: Option<String>,
    ) -> Self {
        Self {
            providers,
            requested_provider,
        }
    }

    pub fn in_memory() -> Self {
        Self::new(vec![Arc::new(InternalSchedulerProvider::in_memory())], None)
    }

    pub fn discover_default(
        agent_id: String,
        trigger_dir: PathBuf,
        dispatcher_bin: PathBuf,
        requested_provider: Option<String>,
    ) -> Self {
        let runner: Arc<dyn CommandRunner> = Arc::new(OsCommandRunner);
        let mut providers: Vec<Arc<dyn SchedulerProvider>> = Vec::new();
        #[cfg(target_os = "linux")]
        {
            let mut env = Vec::new();
            for key in ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"] {
                if let Ok(val) = std::env::var(key) {
                    env.push((key.to_string(), val));
                }
            }
            providers.push(Arc::new(SystemdUserProvider::new(
                agent_id.clone(),
                SystemdUserProvider::default_unit_dir(),
                trigger_dir.clone(),
                dispatcher_bin.clone(),
                env,
                Arc::clone(&runner),
            )));
        }
        #[cfg(target_os = "macos")]
        {
            let uid = unsafe { libc::geteuid() };
            providers.push(Arc::new(LaunchdUserProvider::new(
                agent_id.clone(),
                LaunchdUserProvider::default_agents_dir(),
                trigger_dir.clone(),
                dispatcher_bin.clone(),
                uid,
                Arc::clone(&runner),
            )));
        }
        let _ = (runner, &dispatcher_bin);
        providers.push(Arc::new(InternalSchedulerProvider::new(
            agent_id,
            Some(DurableTriggerQueue::new(trigger_dir)),
        )));
        Self::new(providers, requested_provider)
    }

    pub fn probe_all(&self) -> Vec<TimerSchedulerProviderInfo> {
        self.providers.iter().map(|p| p.probe()).collect()
    }

    /// Fire due entries ONLY when the active provider is the bounded
    /// in-process `internal` fallback (#5771).
    pub fn fire_internal_due(&self, now_ms: i64) -> Vec<TimerTriggerRecord> {
        match self.select_active() {
            Ok(provider) if provider.kind() == "internal" => provider.fire_due_if_internal(now_ms),
            _ => Vec::new(),
        }
    }

    /// Resolve the active provider using probed health evidence.
    ///
    /// - If `requested_provider` is set, returns it only when present and
    ///   `Available`; otherwise fails closed without silent replacement.
    /// - Otherwise prefers OS-native providers in order, falling back to
    ///   `internal` only when no native provider is available.
    pub fn select_active(&self) -> Result<Arc<dyn SchedulerProvider>, SchedulerError> {
        if let Some(req) = self.requested_provider.as_deref() {
            let Some(provider) = self.providers.iter().find(|p| p.kind() == req) else {
                return Err(SchedulerError::new(
                    SchedulerErrorKind::InvalidConfig,
                    format!("requested scheduler provider `{req}` is not registered"),
                ));
            };
            let info = provider.probe();
            if info.availability != TimerProviderAvailability::Available {
                let kind = match info.availability {
                    TimerProviderAvailability::Denied => SchedulerErrorKind::PermissionDenied,
                    _ => SchedulerErrorKind::ManagerUnavailable,
                };
                return Err(SchedulerError::new(
                    kind,
                    format!(
                        "requested scheduler provider `{req}` is {:?}: {}",
                        info.availability,
                        info.reason.unwrap_or_default()
                    ),
                ));
            }
            return Ok(Arc::clone(provider));
        }
        for provider in &self.providers {
            if provider.probe().availability == TimerProviderAvailability::Available {
                return Ok(Arc::clone(provider));
            }
        }
        Err(SchedulerError::new(
            SchedulerErrorKind::ManagerUnavailable,
            "no scheduler provider is available on this Agent",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nession_protocol::contracts::timer::v1::{
        TimerDefinition, TimerExecutionPolicy, TimerExecutorBinding, TimerOwner,
        TimerPlacementPolicy,
    };
    use serde_json::json;
    use std::sync::Mutex as StdMutex;

    type MockResponder = Box<dyn Fn(&str, &[&str]) -> std::io::Result<CommandOutput> + Send + Sync>;

    struct MockRunner {
        calls: StdMutex<Vec<(String, Vec<String>)>>,
        responder: MockResponder,
    }

    impl MockRunner {
        fn new(
            f: impl Fn(&str, &[&str]) -> std::io::Result<CommandOutput> + Send + Sync + 'static,
        ) -> Self {
            Self {
                calls: StdMutex::new(Vec::new()),
                responder: Box::new(f),
            }
        }

        fn calls(&self) -> Vec<(String, Vec<String>)> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl CommandRunner for MockRunner {
        fn run(
            &self,
            program: &str,
            args: &[&str],
            _env: &[(&str, &str)],
        ) -> std::io::Result<CommandOutput> {
            self.calls.lock().unwrap().push((
                program.to_string(),
                args.iter().map(std::string::ToString::to_string).collect(),
            ));
            (self.responder)(program, args)
        }
    }

    fn ok_out(stdout: &str) -> std::io::Result<CommandOutput> {
        Ok(CommandOutput {
            status: 0,
            stdout: stdout.into(),
            stderr: String::new(),
        })
    }

    fn err_out(status: i32, stderr: &str) -> std::io::Result<CommandOutput> {
        Ok(CommandOutput {
            status,
            stdout: String::new(),
            stderr: stderr.into(),
        })
    }

    fn sample_item(timer_id: &str, epoch: u64, revision: u64, enabled: bool) -> TimerDesiredItem {
        TimerDesiredItem {
            definition: TimerDefinition {
                timer_id: timer_id.into(),
                owner: TimerOwner::User {
                    owner_id: "u1".into(),
                },
                name: "Sample".into(),
                description: None,
                schedule: TimerSchedule::Interval {
                    every_seconds: 60,
                    start_at_ms: None,
                },
                executor: TimerExecutorBinding {
                    executor_type: "session".into(),
                    executor_version: 1,
                    config_revision: 1,
                    config: json!({ "prompt": "secret-should-not-reach-unit" }),
                },
                placement_policy: TimerPlacementPolicy::Agent {
                    agent_id: "agent-a".into(),
                },
                execution_policy: TimerExecutionPolicy::default(),
                enabled,
                revision,
                deleted_at_ms: None,
                created_at_ms: 1,
                updated_at_ms: revision as i64,
            },
            agent_id: "agent-a".into(),
            epoch,
            lease: None,
            materialized: None,
        }
    }

    #[test]
    fn cron_translators_handle_valid_and_reject_invalid() {
        assert_eq!(
            cron_to_systemd_calendar("*/15 9-17 * * 1-5", "UTC").unwrap(),
            "Mon..Fri *-*-* 9-17:*/15:00 UTC"
        );
        assert_eq!(
            cron_to_systemd_calendar("0 8 1 1 0", "Asia/Shanghai").unwrap(),
            "Sun *-1-1 08:00:00 Asia/Shanghai"
        );
        assert!(cron_to_systemd_calendar("0 8 * *", "UTC").is_err());
        assert!(cron_to_systemd_calendar("99 * * * *", "UTC").is_err());
        assert!(cron_to_systemd_calendar("0 * * * 9", "UTC").is_err());
        assert!(cron_to_systemd_calendar("0 * * * *", "bad tz").is_err());

        let dicts = cron_to_launchd_calendar_intervals("0,30 9 * * 1").unwrap();
        assert_eq!(dicts.len(), 2);
        assert_eq!(dicts[0].get("Hour"), Some(&9));
        assert_eq!(dicts[0].get("Weekday"), Some(&1));
        assert!(cron_to_launchd_calendar_intervals("* * * * *").is_ok());
        assert!(cron_to_launchd_calendar_intervals("*/1 */1 * * *").is_err());
        assert!(cron_to_launchd_calendar_intervals("bad").is_err());
    }

    #[test]
    fn systemd_probe_reports_available_denied_unsupported_and_degraded() {
        let dir = tempfile::tempdir().unwrap();
        let avail_runner = Arc::new(MockRunner::new(|prog, args| {
            if prog == "systemctl" && args.contains(&"show-environment") {
                ok_out("PATH=/usr/bin\n")
            } else if prog == "loginctl" {
                ok_out("Linger=yes\n")
            } else {
                ok_out("")
            }
        }));
        let p = SystemdUserProvider::new(
            "agent-a".into(),
            dir.path().join("units"),
            dir.path().join("triggers"),
            PathBuf::from("/usr/local/bin/nession-agent"),
            vec![],
            avail_runner,
        );
        let info = p.probe();
        assert_eq!(info.availability, TimerProviderAvailability::Available);
        assert!(info.survives_agent_restart);
        assert!(info.user_manager_active);

        let denied = SystemdUserProvider::new(
            "agent-a".into(),
            dir.path().join("units"),
            dir.path().join("triggers"),
            PathBuf::from("/usr/local/bin/nession-agent"),
            vec![],
            Arc::new(MockRunner::new(|_, _| err_out(1, "Permission denied"))),
        );
        assert_eq!(
            denied.probe().availability,
            TimerProviderAvailability::Denied
        );

        let missing = SystemdUserProvider::new(
            "agent-a".into(),
            dir.path().join("units"),
            dir.path().join("triggers"),
            PathBuf::from("/usr/local/bin/nession-agent"),
            vec![],
            Arc::new(MockRunner::new(|_, _| {
                Err(std::io::Error::from(std::io::ErrorKind::NotFound))
            })),
        );
        assert_eq!(
            missing.probe().availability,
            TimerProviderAvailability::Unsupported
        );

        let bad_dir = SystemdUserProvider::new(
            "agent-a".into(),
            PathBuf::from("relative/units"),
            dir.path().join("triggers"),
            PathBuf::from("/usr/local/bin/nession-agent"),
            vec![],
            Arc::new(MockRunner::new(|_, _| ok_out(""))),
        );
        assert_eq!(
            bad_dir.probe().availability,
            TimerProviderAvailability::Denied
        );
    }

    #[test]
    fn systemd_install_remove_and_foreign_unit_protection() {
        let dir = tempfile::tempdir().unwrap();
        let unit_dir = dir.path().join("systemd-user");
        std::fs::create_dir_all(&unit_dir).unwrap();
        let foreign = unit_dir.join("nession-timer-foreign.timer");
        std::fs::write(&foreign, "[Timer]\nOnBootSec=5s\n").unwrap();
        let unrelated = unit_dir.join("user-backup.timer");
        std::fs::write(&unrelated, "[Timer]\nOnCalendar=daily\n").unwrap();

        let runner = Arc::new(MockRunner::new(|_, _| ok_out("")));
        let runner_dyn: Arc<dyn CommandRunner> = runner.clone();
        let p = SystemdUserProvider::new(
            "agent-a".into(),
            unit_dir.clone(),
            dir.path().join("triggers"),
            PathBuf::from("/usr/local/bin/nession-agent"),
            vec![],
            runner_dyn,
        );

        // Foreign unit sharing prefix must fail closed and remain untouched.
        let err = p
            .install_or_update(&sample_item("foreign", 1, 1, true))
            .unwrap_err();
        assert_eq!(err.kind, SchedulerErrorKind::OwnershipViolation);
        assert!(p.remove("foreign").is_err());
        assert_eq!(
            std::fs::read_to_string(&foreign).unwrap(),
            "[Timer]\nOnBootSec=5s\n"
        );

        // Nession-owned timer installs opaque ExecStart with no secret/prompt.
        let mut item = sample_item("daily", 2, 3, true);
        item.definition.execution_policy.missed_slot = TimerMissedSlotPolicy::BoundedCatchUp;
        let real = p.install_or_update(&item).unwrap();
        assert_eq!(real.provider_kind, "systemd");
        assert!(real.active);
        let svc_body =
            std::fs::read_to_string(unit_dir.join("nession-timer-daily.service")).unwrap();
        assert!(svc_body.contains("--timer-dispatch"));
        assert!(!svc_body.contains("secret-should-not-reach-unit"));
        let tmr_body = std::fs::read_to_string(unit_dir.join("nession-timer-daily.timer")).unwrap();
        assert!(tmr_body.contains("Persistent=true"));

        // Cron and once schedules render cleanly.
        let mut cron_item = sample_item("cron-t", 1, 1, false);
        cron_item.definition.schedule = TimerSchedule::Cron {
            expression: "0 9 * * 1".into(),
            timezone: "UTC".into(),
        };
        assert!(p
            .render_timer(&cron_item)
            .unwrap()
            .contains("OnCalendar=Mon *-*-* 09:00:00 UTC"));
        let mut once_item = sample_item("once-t", 1, 1, true);
        once_item.definition.schedule = TimerSchedule::Once {
            run_at_ms: 1_800_000_000_000,
        };
        assert!(p.render_timer(&once_item).unwrap().contains("OnCalendar="));

        // list_owned returns ONLY Nession-owned unit, ignoring foreign and unrelated.
        let owned = p.list_owned().unwrap();
        assert_eq!(owned.len(), 1);
        assert_eq!(owned[0].timer_id, "daily");
        assert_eq!(owned[0].epoch, 2);
        assert_eq!(owned[0].revision, 3);
        assert!(p.inspect("daily").unwrap().is_some());

        // Remove deletes only Nession-owned files.
        p.remove("daily").unwrap();
        assert!(!unit_dir.join("nession-timer-daily.timer").exists());
        assert!(!unit_dir.join("nession-timer-daily.service").exists());
        assert!(foreign.exists());
        assert!(unrelated.exists());
        assert!(runner
            .calls()
            .iter()
            .any(|(prog, args)| prog == "systemctl" && args.iter().any(|a| a == "daemon-reload")));
    }

    #[test]
    fn launchd_probe_install_remove_and_foreign_plist_protection() {
        let dir = tempfile::tempdir().unwrap();
        let agents_dir = dir.path().join("LaunchAgents");
        std::fs::create_dir_all(&agents_dir).unwrap();
        let foreign = agents_dir.join("com.nession.timer.foreign.plist");
        std::fs::write(&foreign, "<plist><dict/></plist>").unwrap();

        let runner = Arc::new(MockRunner::new(|prog, args| {
            if prog == "launchctl"
                && args.first() == Some(&"print")
                && args.get(1) == Some(&"gui/501")
            {
                ok_out("gui/501 = {\n}")
            } else {
                ok_out("")
            }
        }));
        let p = LaunchdUserProvider::new(
            "agent-mac".into(),
            agents_dir.clone(),
            dir.path().join("triggers"),
            PathBuf::from("/usr/local/bin/nession-agent"),
            501,
            runner,
        );
        let info = p.probe();
        assert_eq!(info.availability, TimerProviderAvailability::Available);
        assert!(info.survives_agent_restart);
        assert!(!info.survives_reboot);
        assert!(info
            .missed_trigger_semantics
            .contains("does not match systemd Persistent"));
        assert_eq!(info.domain.as_deref(), Some("gui/501"));

        assert_eq!(
            p.install_or_update(&sample_item("foreign", 1, 1, true))
                .unwrap_err()
                .kind,
            SchedulerErrorKind::OwnershipViolation
        );
        assert!(p.remove("foreign").is_err());

        let mut item = sample_item("mac-job", 4, 2, true);
        item.definition.schedule = TimerSchedule::Cron {
            expression: "15 10 * * 1".into(),
            timezone: "America/Los_Angeles".into(),
        };
        let real = p.install_or_update(&item).unwrap();
        assert_eq!(real.provider_kind, "launchd");
        let body =
            std::fs::read_to_string(agents_dir.join("com.nession.timer.mac-job.plist")).unwrap();
        assert!(body.contains("--timer-dispatch"));
        assert!(body.contains("StartCalendarInterval"));
        assert!(!body.contains("secret-should-not-reach-unit"));

        let owned = p.list_owned().unwrap();
        assert_eq!(owned.len(), 1);
        assert_eq!(owned[0].timer_id, "mac-job");
        assert_eq!(owned[0].epoch, 4);
        assert_eq!(owned[0].revision, 2);
        assert!(p.inspect("mac-job").unwrap().is_some());

        p.remove("mac-job").unwrap();
        assert!(!agents_dir.join("com.nession.timer.mac-job.plist").exists());
        assert!(foreign.exists());

        let denied = LaunchdUserProvider::new(
            "agent-mac".into(),
            agents_dir,
            dir.path().join("triggers"),
            PathBuf::from("/usr/local/bin/nession-agent"),
            501,
            Arc::new(MockRunner::new(|_, _| err_out(1, "Permission denied"))),
        );
        assert_eq!(
            denied.probe().availability,
            TimerProviderAvailability::Denied
        );
    }

    #[test]
    fn registry_fails_closed_on_invalid_or_unavailable_requested_provider() {
        let dir = tempfile::tempdir().unwrap();
        let denied_systemd = Arc::new(SystemdUserProvider::new(
            "agent-a".into(),
            dir.path().join("units"),
            dir.path().join("triggers"),
            PathBuf::from("/usr/local/bin/nession-agent"),
            vec![],
            Arc::new(MockRunner::new(|_, _| err_out(1, "Permission denied"))),
        ));
        let internal = Arc::new(InternalSchedulerProvider::new(
            "agent-a".into(),
            Some(DurableTriggerQueue::new(dir.path().join("triggers"))),
        ));

        // Explicit unavailable provider never falls back to internal.
        let strict = SchedulerRegistry::new(
            vec![denied_systemd.clone(), internal.clone()],
            Some("systemd".into()),
        );
        assert_eq!(
            strict.select_active().err().unwrap().kind,
            SchedulerErrorKind::PermissionDenied
        );

        // Explicit unknown provider fails closed.
        let unknown = SchedulerRegistry::new(vec![internal.clone()], Some("cron-magic".into()));
        assert_eq!(
            unknown.select_active().err().unwrap().kind,
            SchedulerErrorKind::InvalidConfig
        );

        // Unspecified selects internal honestly reporting survives_agent_restart=false.
        let auto = SchedulerRegistry::new(vec![denied_systemd, internal.clone()], None);
        let picked = auto.select_active().unwrap();
        assert_eq!(picked.kind(), "internal");
        assert!(!picked.probe().survives_agent_restart);

        // Internal fire_due enqueues opaque trigger record.
        let item = sample_item("int-1", 1, 1, true);
        internal.install_or_update(&item).unwrap();
        let fired = internal.fire_due(chrono::Utc::now().timestamp_millis() + 120_000);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].timer_id, "int-1");
        assert_eq!(
            DurableTriggerQueue::new(dir.path().join("triggers"))
                .list_pending()
                .unwrap()
                .len(),
            1
        );
        internal.remove("int-1").unwrap();
        assert!(internal.inspect("int-1").unwrap().is_none());
    }

    #[test]
    fn scheduler_edge_paths_cover_once_fallback_and_degraded_probes() {
        assert_eq!(
            compute_next_due_ms(&TimerSchedule::Once { run_at_ms: 5000 }, 1000),
            Some(5000)
        );
        assert_eq!(
            compute_next_due_ms(
                &TimerSchedule::Interval {
                    every_seconds: 10,
                    start_at_ms: Some(25_000),
                },
                1000
            ),
            Some(25_000)
        );
        assert_eq!(
            compute_next_due_ms(
                &TimerSchedule::Interval {
                    every_seconds: 10,
                    start_at_ms: Some(1000),
                },
                15_000
            ),
            Some(21_000)
        );
        assert_eq!(
            compute_next_due_ms(
                &TimerSchedule::Interval {
                    every_seconds: 10,
                    start_at_ms: None,
                },
                1000
            ),
            Some(11_000)
        );
        assert_eq!(
            compute_next_due_ms(
                &TimerSchedule::Cron {
                    expression: "0 * * * *".into(),
                    timezone: "UTC".into(),
                },
                1000
            ),
            Some(3_600_000)
        );

        let dir = tempfile::tempdir().unwrap();
        let degraded_sd = SystemdUserProvider::new(
            "agent-a".into(),
            dir.path().join("units"),
            dir.path().join("triggers"),
            PathBuf::from("/usr/local/bin/nession-agent"),
            vec![],
            Arc::new(MockRunner::new(|_, _| err_out(1, "no bus"))),
        );
        assert_eq!(
            degraded_sd.probe().availability,
            TimerProviderAvailability::Degraded
        );
        assert!(degraded_sd.remove("nonexistent").is_ok());
        assert!(degraded_sd.inspect("nonexistent").unwrap().is_none());

        let fallback_ld = LaunchdUserProvider::new(
            "agent-mac".into(),
            dir.path().join("LaunchAgents"),
            dir.path().join("triggers"),
            PathBuf::from("/usr/local/bin/nession-agent"),
            501,
            Arc::new(MockRunner::new(|_, args| {
                if args.get(1) == Some(&"gui/501") {
                    err_out(1, "no gui domain")
                } else {
                    ok_out("user/501 = {}")
                }
            })),
        );
        let fb_info = fallback_ld.probe();
        assert_eq!(fb_info.availability, TimerProviderAvailability::Available);
        assert_eq!(fb_info.domain.as_deref(), Some("user/501"));
        assert!(fallback_ld.remove("nonexistent").is_ok());
        assert!(fallback_ld.inspect("nonexistent").unwrap().is_none());

        let mut once_item = sample_item("once-mac", 1, 1, true);
        once_item.definition.schedule = TimerSchedule::Once {
            run_at_ms: 1_800_000_000_000,
        };
        assert!(fallback_ld
            .render_plist(&once_item)
            .unwrap()
            .contains("StartCalendarInterval"));
        let int_item = sample_item("int-mac", 1, 1, true);
        assert!(fallback_ld
            .render_plist(&int_item)
            .unwrap()
            .contains("StartInterval"));

        let missing_ld = LaunchdUserProvider::new(
            "agent-mac".into(),
            dir.path().join("LaunchAgents"),
            dir.path().join("triggers"),
            PathBuf::from("/usr/local/bin/nession-agent"),
            501,
            Arc::new(MockRunner::new(|_, _| {
                Err(std::io::Error::from(std::io::ErrorKind::NotFound))
            })),
        );
        assert_eq!(
            missing_ld.probe().availability,
            TimerProviderAvailability::Unsupported
        );

        let internal = InternalSchedulerProvider::in_memory();
        internal.install_or_update(&int_item).unwrap();
        assert_eq!(internal.list_owned().unwrap().len(), 1);
    }

    #[test]
    fn launchd_once_uses_local_timezone_and_internal_registry_fires_due_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let runner = Arc::new(MockRunner::new(|_, _| ok_out("")));
        let provider = Arc::new(LaunchdUserProvider::new(
            "agent-a".into(),
            dir.path().to_path_buf(),
            dir.path().join("triggers"),
            PathBuf::from("/usr/local/bin/nession-agent"),
            501,
            runner,
        ));
        // 2026-12-30T01:30:00Z -> UTC+08:00 is 2026-12-30 09:30 local time!
        let run_at_ms = chrono::DateTime::parse_from_rfc3339("2026-12-30T01:30:00Z")
            .unwrap()
            .timestamp_millis();
        let mut once_item = sample_item("once-local", 1, 1, true);
        once_item.definition.schedule = TimerSchedule::Once { run_at_ms };
        let offset = chrono::FixedOffset::east_opt(8 * 3600).unwrap();
        let plist = provider
            .render_plist_with_offset(&once_item, offset)
            .unwrap();
        assert!(plist.contains("<key>Hour</key><integer>9</integer>"));
        assert!(plist.contains("<key>Minute</key><integer>30</integer>"));
        assert!(plist.contains("X-Nession-Schedule-Kind: once"));
        assert!(plist.contains(&format!("X-Nession-Once-Run-At-Ms: {run_at_ms}")));
        assert!(plist.contains("--planned-slot"));

        // Install & cleanup_consumed_once removes plist with matching marker.
        provider.install_or_update(&once_item).unwrap();
        let plist_path = dir.path().join("com.nession.timer.once-local.plist");
        assert!(plist_path.exists());
        let reg = Arc::new(SchedulerRegistry::new(vec![provider], None));
        let store = crate::timer::AgentTimerStore::with_scheduler(reg);
        store.apply(
            nession_protocol::contracts::timer::v1::AgentTimerApplyPayload {
                desired: Some(once_item),
                tombstone: None,
            },
        );
        assert!(store.cleanup_consumed_once("once-local", 1, 1));
        assert!(!plist_path.exists());

        // SchedulerRegistry::fire_internal_due fires when internal is active.
        let int_provider = Arc::new(InternalSchedulerProvider::new("agent-a".into(), None));
        let int_reg = Arc::new(SchedulerRegistry::new(vec![int_provider], None));
        let mut due_item = sample_item("int-due", 1, 1, true);
        due_item.definition.schedule = TimerSchedule::Once { run_at_ms: 5_000 };
        int_reg
            .select_active()
            .unwrap()
            .install_or_update(&due_item)
            .unwrap();
        assert!(int_reg.fire_internal_due(4_999).is_empty());
        let fired = int_reg.fire_internal_due(5_000);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].timer_id, "int-due");
        assert!(int_reg.fire_internal_due(6_000).is_empty());

        // Cron next-due calculation produces a deterministic future UTC timestamp.
        let base_ms = chrono::DateTime::parse_from_rfc3339("2026-12-30T08:00:00Z")
            .unwrap()
            .timestamp_millis();
        let next = compute_next_due_ms(
            &TimerSchedule::Cron {
                expression: "30 9 * * *".into(),
                timezone: "UTC".into(),
            },
            base_ms,
        )
        .unwrap();
        let expected = chrono::DateTime::parse_from_rfc3339("2026-12-30T09:30:00Z")
            .unwrap()
            .timestamp_millis();
        assert_eq!(next, expected);
    }
}
