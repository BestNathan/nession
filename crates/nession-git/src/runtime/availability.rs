//! Git availability, cached per execution context and toolchain generation
//! (#4456).
//!
//! `git --version` answers whether this host can run Git at all. The answer is
//! stable for a given executable, environment and working context, but it used
//! to be re-asked on every request — one child process per status/diff/log
//! call just to learn something that had not changed. This module remembers the
//! successful probe for as long as the thing it proves is unchanged:
//!
//! - the git binary (path, and its metadata when it is a path);
//! - the resolved working context;
//! - the Session's explicit environment fingerprint (a credential or PATH
//!   change can change whether git is reachable, so it is part of the key, not
//!   a value we ever store).
//!
//! A failed probe is **never** cached and evicts any previous success, so a
//! removed or broken git becomes visible on the next request. There is no
//! persistent state: the cache lives with the Agent process.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};

use crate::runtime::cmd::GitCmd;
use crate::runtime::execution::GitExecutionError;

/// How many execution contexts this cache remembers before evicting.
const MAX_ENTRIES: usize = 64;

/// A filesystem identity for a git binary that was named by path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct BinarySignature {
    length: u64,
    modified: Option<u128>,
}

impl BinarySignature {
    fn of(bin: &str) -> Option<Self> {
        // A bare name such as `git` is resolved through PATH, which is covered
        // by the environment fingerprint. Only an explicit path has a stable
        // filesystem identity to watch.
        if !bin.contains(std::path::MAIN_SEPARATOR) {
            return None;
        }
        let metadata = std::fs::metadata(bin).ok()?;
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_nanos());
        Some(Self {
            length: metadata.len(),
            modified,
        })
    }
}

/// The identity of one availability answer.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct AvailabilityKey {
    bin: String,
    workdir: PathBuf,
    environment: String,
    binary: Option<BinarySignature>,
}

impl AvailabilityKey {
    /// Whether two keys describe the same binary/context, regardless of the
    /// binary's current filesystem signature. A failed probe evicts this whole
    /// context, because the signature may be exactly what changed.
    fn same_context(&self, other: &Self) -> bool {
        self.bin == other.bin
            && self.workdir == other.workdir
            && self.environment == other.environment
    }

    pub(crate) fn new(bin: &str, workdir: &Path, environment: &BTreeMap<String, String>) -> Self {
        Self {
            bin: bin.to_string(),
            workdir: workdir.to_path_buf(),
            environment: environment_fingerprint(environment),
            binary: BinarySignature::of(bin),
        }
    }
}

/// A value-free SHA-256 fingerprint of a Session's explicit overrides.
///
/// The fingerprint is the cache/coalescing identity; the values themselves
/// (which may include credentials) are never stored or logged.
pub fn environment_fingerprint(environment: &BTreeMap<String, String>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"nession-git/env/v1");
    for (key, value) in environment {
        for field in [key.as_bytes(), value.as_bytes()] {
            hasher.update((field.len() as u64).to_le_bytes());
            hasher.update(field);
        }
    }
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[derive(Debug, Default)]
struct CacheState {
    entries: HashMap<AvailabilityKey, ()>,
    order: VecDeque<AvailabilityKey>,
}

/// Bounded, in-process availability cache owned by one Agent composition.
#[derive(Debug, Default)]
pub struct GitAvailabilityCache {
    state: Mutex<CacheState>,
}

impl GitAvailabilityCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether git runs for this command's execution context.
    ///
    /// `Ok(true)` is a cached or freshly proven availability; `Ok(false)` is a
    /// proven absence (missing binary, spawn failure). An execution-budget
    /// failure — the probe itself timed out or was refused — is returned as an
    /// error, because "we didn't get to ask" is not "git is missing".
    pub async fn ensure_available(&self, cmd: &GitCmd) -> Result<bool, anyhow::Error> {
        let key = cmd.availability_key();
        if self.contains(&key) {
            return Ok(true);
        }
        match cmd.probe_available().await {
            Ok(()) => {
                self.remember(key);
                Ok(true)
            }
            Err(error) => {
                if error.downcast_ref::<GitExecutionError>().is_some() {
                    Err(error)
                } else {
                    // The binary signature can be the thing that changed, so
                    // the failed key need not equal the previously cached one.
                    // Evict the whole binary/context, not just this spelling.
                    self.forget_context(&key);
                    Ok(false)
                }
            }
        }
    }

    fn contains(&self, key: &AvailabilityKey) -> bool {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.entries.contains_key(key)
    }

    fn remember(&self, key: AvailabilityKey) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.entries.contains_key(&key) {
            return;
        }
        while state.entries.len() >= MAX_ENTRIES {
            if let Some(oldest) = state.order.pop_front() {
                state.entries.remove(&oldest);
            } else {
                break;
            }
        }
        state.entries.insert(key.clone(), ());
        state.order.push_back(key);
    }

    fn forget_context(&self, key: &AvailabilityKey) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state
            .entries
            .retain(|candidate, ()| !candidate.same_context(key));
        state.order.retain(|candidate| !candidate.same_context(key));
    }

    #[cfg(test)]
    fn cached_entries(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries
            .len()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    use crate::runtime::testing::install_via_a_child;

    /// A fake git that appends one line per invocation to `log`.
    fn counting_git(dir: &Path, log: &Path) -> PathBuf {
        let path = dir.join("git-count");
        install_via_a_child(
            &path,
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nfor arg in \"$@\"; do if [ \"$arg\" = \"--version\" ]; then printf 'git version 9.9.9\\n'; exit 0; fi; done\nexit 64\n",
                log.display()
            ),
        )
        .unwrap_or_else(|error| panic!("install fake git: {error}"));
        path
    }

    fn probe_count(log: &Path) -> usize {
        std::fs::read_to_string(log)
            .map(|text| {
                text.lines()
                    .filter(|line| line.split_whitespace().any(|arg| arg == "--version"))
                    .count()
            })
            .unwrap_or(0)
    }

    #[tokio::test]
    async fn an_unchanged_context_does_not_repeat_the_version_probe() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("invocations.log");
        let bin = counting_git(dir.path(), &log);
        let cache = GitAvailabilityCache::new();
        let mut environment = BTreeMap::new();
        environment.insert("PATH".to_string(), "/usr/bin".to_string());
        let cmd = GitCmd::new(bin.to_string_lossy(), dir.path()).with_environment(environment);

        assert!(cache.ensure_available(&cmd).await.unwrap());
        assert!(cache.ensure_available(&cmd).await.unwrap());
        assert!(cache.ensure_available(&cmd).await.unwrap());
        assert_eq!(probe_count(&log), 1, "one probe for one unchanged context");
    }

    #[tokio::test]
    async fn an_environment_change_is_a_new_context() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("invocations.log");
        let bin = counting_git(dir.path(), &log);
        let cache = GitAvailabilityCache::new();
        let first = GitCmd::new(bin.to_string_lossy(), dir.path());
        assert!(cache.ensure_available(&first).await.unwrap());

        let mut environment = BTreeMap::new();
        environment.insert("PATH".to_string(), "/session/bin".to_string());
        let second = GitCmd::new(bin.to_string_lossy(), dir.path()).with_environment(environment);
        assert!(cache.ensure_available(&second).await.unwrap());
        assert_eq!(probe_count(&log), 2);
    }

    #[tokio::test]
    async fn a_failure_is_not_cached_and_evicts_the_previous_success() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("invocations.log");
        let bin = counting_git(dir.path(), &log);
        let cache = GitAvailabilityCache::new();
        let cmd = GitCmd::new(bin.to_string_lossy(), dir.path());
        assert!(cache.ensure_available(&cmd).await.unwrap());

        assert_eq!(cache.cached_entries(), 1);
        // The binary disappears; the next probe must plan for failure instead
        // of answering from a success it can no longer prove.
        std::fs::remove_file(&bin).unwrap();
        assert!(!cache.ensure_available(&cmd).await.unwrap());
        // The signature changed (Some -> None), so the old success's key no
        // longer matches; the failure must still evict that context.
        assert_eq!(cache.cached_entries(), 0);
        // A missing executable cannot append to the log, so the count stays at
        // one; the important assertion is that the cache answered `false`.
        assert_eq!(probe_count(&log), 1);
    }

    #[test]
    fn the_fingerprint_covers_keys_and_values_without_exposing_them() {
        let mut first = BTreeMap::new();
        first.insert("PATH".to_string(), "/bin".to_string());
        first.insert("GITHUB_TOKEN".to_string(), "secret-a".to_string());
        let mut second = first.clone();
        assert_eq!(
            environment_fingerprint(&first),
            environment_fingerprint(&second)
        );
        second.insert("GITHUB_TOKEN".to_string(), "secret-b".to_string());
        assert_ne!(
            environment_fingerprint(&first),
            environment_fingerprint(&second)
        );
        let fingerprint = environment_fingerprint(&first);
        assert!(!fingerprint.contains("secret"));
        assert_eq!(fingerprint.len(), 64);
    }
}
