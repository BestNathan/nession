//! Durable opaque Timer trigger queue and trusted dispatcher entrypoint (#3808).
//!
//! Native OS schedulers (`systemd` user timers and `launchd` LaunchAgents)
//! never store raw shell commands, prompts, or secrets. They invoke
//! `nession-agent --timer-dispatch` with opaque identity flags only; this
//! module validates those flags and atomically appends a `0600` trigger record
//! into `<trigger_dir>/pending/`.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use nession_protocol::contracts::timer::v1::validate_timer_id;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const TIMER_DISPATCH_FLAG: &str = "--timer-dispatch";

/// One durable trigger emitted by a native OS scheduler or the bounded
/// in-process fallback provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerTriggerRecord {
    pub trigger_id: String,
    pub agent_id: String,
    pub timer_id: String,
    pub epoch: u64,
    pub revision: u64,
    pub planned_slot_ms: i64,
    pub enqueued_at_ms: i64,
    pub provider_kind: String,
}

/// Crash-safe `0600` directory-backed queue of pending Timer triggers.
#[derive(Debug, Clone)]
pub struct DurableTriggerQueue {
    root: PathBuf,
}

impl DurableTriggerQueue {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn pending_dir(&self) -> PathBuf {
        self.root.join("pending")
    }

    /// Atomically persist one trigger record under `<root>/pending/<trigger_id>.json`.
    pub fn enqueue(&self, record: &TimerTriggerRecord) -> Result<PathBuf> {
        validate_trigger_id(&record.trigger_id)?;
        let pending = self.pending_dir();
        std::fs::create_dir_all(&pending)
            .with_context(|| format!("failed to create trigger dir {}", pending.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&pending, std::fs::Permissions::from_mode(0o700));
        }

        let target = pending.join(format!("{}.json", record.trigger_id));
        let tmp = pending.join(format!(".{}.json.tmp", record.trigger_id));
        let bytes =
            serde_json::to_vec_pretty(record).context("failed to serialize trigger record")?;
        std::fs::write(&tmp, &bytes)
            .with_context(|| format!("failed to write temp trigger file {}", tmp.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))
                .with_context(|| format!("failed to chmod trigger file {}", tmp.display()))?;
        }
        std::fs::rename(&tmp, &target).with_context(|| {
            format!(
                "failed to commit trigger file {} -> {}",
                tmp.display(),
                target.display()
            )
        })?;
        Ok(target)
    }

    /// Read all pending triggers sorted deterministically by `(enqueued_at_ms, trigger_id)`.
    pub fn list_pending(&self) -> Result<Vec<TimerTriggerRecord>> {
        let pending = self.pending_dir();
        if !pending.exists() {
            return Ok(Vec::new());
        }
        let mut records = Vec::new();
        for entry in std::fs::read_dir(&pending)
            .with_context(|| format!("failed to read trigger dir {}", pending.display()))?
        {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            if entry
                .file_name()
                .to_str()
                .is_some_and(|n| n.starts_with('.'))
            {
                continue;
            }
            let bytes = std::fs::read(&path)
                .with_context(|| format!("failed to read trigger {}", path.display()))?;
            let record: TimerTriggerRecord = serde_json::from_slice(&bytes)
                .with_context(|| format!("failed to parse trigger {}", path.display()))?;
            records.push(record);
        }
        records.sort_by(|a, b| {
            (a.enqueued_at_ms, &a.trigger_id).cmp(&(b.enqueued_at_ms, &b.trigger_id))
        });
        Ok(records)
    }

    /// Remove one acknowledged trigger record; returns `true` if removed.
    pub fn ack_remove(&self, trigger_id: &str) -> Result<bool> {
        validate_trigger_id(trigger_id)?;
        let target = self.pending_dir().join(format!("{trigger_id}.json"));
        match std::fs::remove_file(&target) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e).with_context(|| format!("failed to remove {}", target.display())),
        }
    }
}

fn validate_trigger_id(trigger_id: &str) -> Result<()> {
    if trigger_id.is_empty()
        || trigger_id.len() > 128
        || !trigger_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        bail!("invalid trigger_id");
    }
    Ok(())
}

/// Returns `true` when `args` selects the opaque Timer dispatcher entrypoint.
pub fn is_timer_dispatch_invocation(args: &[String]) -> bool {
    args.get(1).map(String::as_str) == Some(TIMER_DISPATCH_FLAG)
}

/// Parse and validate `--timer-dispatch` arguments, enqueue one durable trigger
/// record, and return it. Rejects unknown flags, invalid identities, zero
/// epoch/revision, or unwritable directories without running any external command.
pub fn run_timer_dispatch_args(args: &[String]) -> Result<TimerTriggerRecord> {
    if !is_timer_dispatch_invocation(args) {
        bail!("expected {TIMER_DISPATCH_FLAG} as first argument");
    }
    let mut trigger_dir: Option<PathBuf> = None;
    let mut agent_id: Option<String> = None;
    let mut timer_id: Option<String> = None;
    let mut epoch: Option<u64> = None;
    let mut revision: Option<u64> = None;
    let mut provider: String = "unknown".to_string();
    let mut planned_slot_ms: Option<i64> = None;

    let mut idx = 2;
    while idx < args.len() {
        let flag = args.get(idx).map(String::as_str).unwrap_or_default();
        let value = args
            .get(idx + 1)
            .ok_or_else(|| anyhow::anyhow!("missing value for flag `{flag}`"))?;
        match flag {
            "--trigger-dir" => trigger_dir = Some(PathBuf::from(value)),
            "--agent-id" => agent_id = Some(value.clone()),
            "--timer-id" => timer_id = Some(value.clone()),
            "--epoch" => {
                epoch = Some(
                    value
                        .parse::<u64>()
                        .with_context(|| format!("invalid --epoch `{value}`"))?,
                );
            }
            "--revision" => {
                revision = Some(
                    value
                        .parse::<u64>()
                        .with_context(|| format!("invalid --revision `{value}`"))?,
                );
            }
            "--provider" => provider = value.clone(),
            "--planned-slot" => {
                planned_slot_ms = Some(
                    value
                        .parse::<i64>()
                        .with_context(|| format!("invalid --planned-slot `{value}`"))?,
                );
            }
            other => bail!("unknown flag `{other}`"),
        }
        idx += 2;
    }

    let trigger_dir =
        trigger_dir.ok_or_else(|| anyhow::anyhow!("missing required --trigger-dir"))?;
    if trigger_dir.as_os_str().is_empty() || !trigger_dir.is_absolute() {
        bail!("--trigger-dir must be an absolute path");
    }
    let agent_id = agent_id
        .filter(|s| !s.trim().is_empty() && s.len() <= 128)
        .ok_or_else(|| anyhow::anyhow!("missing or invalid --agent-id"))?;
    let timer_id = timer_id.ok_or_else(|| anyhow::anyhow!("missing required --timer-id"))?;
    validate_timer_id(&timer_id)
        .map_err(|e| anyhow::anyhow!("invalid --timer-id: {}", e.message))?;
    let epoch = epoch.ok_or_else(|| anyhow::anyhow!("missing required --epoch"))?;
    if epoch < 1 {
        bail!("--epoch must be >= 1");
    }
    let revision = revision.ok_or_else(|| anyhow::anyhow!("missing required --revision"))?;
    if revision < 1 {
        bail!("--revision must be >= 1");
    }
    if provider.trim().is_empty()
        || !provider
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        bail!("invalid --provider `{provider}`");
    }

    let now_ms = chrono::Utc::now().timestamp_millis();
    let record = TimerTriggerRecord {
        trigger_id: format!("trig-{}", Uuid::new_v4().simple()),
        agent_id,
        timer_id,
        epoch,
        revision,
        planned_slot_ms: planned_slot_ms.unwrap_or(now_ms),
        enqueued_at_ms: now_ms,
        provider_kind: provider,
    };
    let queue = DurableTriggerQueue::new(trigger_dir);
    let _path = queue.enqueue(&record)?;
    Ok(record)
}

/// CLI exit wrapper used by `main.rs` so the binary stays thin and covered.
pub fn run_timer_dispatch_from_args(args: &[String]) -> i32 {
    match run_timer_dispatch_args(args) {
        Ok(record) => {
            if let Ok(line) = serde_json::to_string(&record) {
                println!("{line}");
            }
            0
        }
        Err(err) => {
            eprintln!("timer-dispatch error: {err:#}");
            1
        }
    }
}

/// Helper to build the opaque argv passed into native systemd/launchd units.
pub fn build_opaque_dispatch_argv(
    dispatcher_bin: &Path,
    trigger_dir: &Path,
    agent_id: &str,
    timer_id: &str,
    epoch: u64,
    revision: u64,
    provider_kind: &str,
) -> Vec<String> {
    vec![
        dispatcher_bin.to_string_lossy().into_owned(),
        TIMER_DISPATCH_FLAG.to_string(),
        "--trigger-dir".to_string(),
        trigger_dir.to_string_lossy().into_owned(),
        "--agent-id".to_string(),
        agent_id.to_string(),
        "--timer-id".to_string(),
        timer_id.to_string(),
        "--epoch".to_string(),
        epoch.to_string(),
        "--revision".to_string(),
        revision.to_string(),
        "--provider".to_string(),
        provider_kind.to_string(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_args(pairs: &[(&str, &str)]) -> Vec<String> {
        let mut v = vec!["nession-agent".to_string(), TIMER_DISPATCH_FLAG.to_string()];
        for (k, val) in pairs {
            v.push((*k).to_string());
            v.push((*val).to_string());
        }
        v
    }

    #[test]
    fn dispatch_enqueues_durable_0600_record_and_lists_and_acks() {
        let dir = tempfile::tempdir().unwrap();
        let trigger_dir = dir.path().join("triggers");
        let args = mk_args(&[
            ("--trigger-dir", trigger_dir.to_str().unwrap()),
            ("--agent-id", "agent-a"),
            ("--timer-id", "daily-check"),
            ("--epoch", "2"),
            ("--revision", "5"),
            ("--provider", "systemd"),
            ("--planned-slot", "1700000000000"),
        ]);
        assert!(is_timer_dispatch_invocation(&args));
        let rec = run_timer_dispatch_args(&args).unwrap();
        assert_eq!(rec.agent_id, "agent-a");
        assert_eq!(rec.timer_id, "daily-check");
        assert_eq!(rec.epoch, 2);
        assert_eq!(rec.revision, 5);
        assert_eq!(rec.provider_kind, "systemd");
        assert_eq!(rec.planned_slot_ms, 1700000000000);

        let queue = DurableTriggerQueue::new(trigger_dir);
        let pending = queue.list_pending().unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].trigger_id, rec.trigger_id);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file = queue.pending_dir().join(format!("{}.json", rec.trigger_id));
            let mode = std::fs::metadata(file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        assert!(queue.ack_remove(&rec.trigger_id).unwrap());
        assert!(!queue.ack_remove(&rec.trigger_id).unwrap());
        assert!(queue.list_pending().unwrap().is_empty());
    }

    #[test]
    fn dispatch_rejects_invalid_args_and_unknown_flags_and_relative_dir() {
        let dir = tempfile::tempdir().unwrap();
        let tdir = dir.path().to_str().unwrap();

        assert!(!is_timer_dispatch_invocation(&["nession-agent".into()]));
        assert!(run_timer_dispatch_args(&["nession-agent".into()]).is_err());
        assert_eq!(run_timer_dispatch_from_args(&["nession-agent".into()]), 1);

        let cases = [
            vec![
                ("--trigger-dir", "relative/dir"),
                ("--agent-id", "a"),
                ("--timer-id", "t1"),
                ("--epoch", "1"),
                ("--revision", "1"),
            ],
            vec![
                ("--trigger-dir", tdir),
                ("--agent-id", "a"),
                ("--timer-id", "BAD_ID"),
                ("--epoch", "1"),
                ("--revision", "1"),
            ],
            vec![
                ("--trigger-dir", tdir),
                ("--agent-id", "a"),
                ("--timer-id", "t1"),
                ("--epoch", "0"),
                ("--revision", "1"),
            ],
            vec![
                ("--trigger-dir", tdir),
                ("--agent-id", "a"),
                ("--timer-id", "t1"),
                ("--epoch", "1"),
                ("--revision", "0"),
            ],
            vec![
                ("--trigger-dir", tdir),
                ("--agent-id", "a"),
                ("--timer-id", "t1"),
                ("--epoch", "1"),
                ("--revision", "1"),
                ("--cmd", "rm -rf /"),
            ],
            vec![
                ("--trigger-dir", tdir),
                ("--agent-id", "a"),
                ("--timer-id", "t1"),
                ("--epoch", "1"),
                ("--revision", "1"),
                ("--provider", "BAD PROVIDER"),
            ],
        ];
        for pairs in cases {
            let args = mk_args(&pairs);
            assert!(
                run_timer_dispatch_args(&args).is_err(),
                "expected error for {pairs:?}"
            );
        }

        let missing_val = vec![
            "nession-agent".to_string(),
            TIMER_DISPATCH_FLAG.to_string(),
            "--timer-id".to_string(),
        ];
        assert!(run_timer_dispatch_args(&missing_val).is_err());
        assert!(validate_trigger_id("../escape").is_err());
    }

    #[test]
    fn build_opaque_argv_contains_only_identity_flags() {
        let argv = build_opaque_dispatch_argv(
            Path::new("/usr/local/bin/nession-agent"),
            Path::new("/var/lib/nession/triggers"),
            "agent-1",
            "t-1",
            3,
            7,
            "launchd",
        );
        assert_eq!(argv[1], TIMER_DISPATCH_FLAG);
        assert!(!argv
            .iter()
            .any(|a| a.contains("sh") || a.contains("secret")));
    }

    #[test]
    fn from_args_returns_zero_on_valid_dispatch() {
        let dir = tempfile::tempdir().unwrap();
        let args = mk_args(&[
            ("--trigger-dir", dir.path().to_str().unwrap()),
            ("--agent-id", "agent-z"),
            ("--timer-id", "timer-z"),
            ("--epoch", "1"),
            ("--revision", "1"),
        ]);
        assert_eq!(run_timer_dispatch_from_args(&args), 0);
    }
}
