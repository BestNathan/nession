//! The agent-side extension: the erased dispatcher boundary for this provider
//! (`#678`, `#750`).
//!
//! ## Typed at the contract boundary; erased only here
//!
//! `AgentExtension::handle_command(&str, Value) -> Value` stays, because a
//! registry has to dispatch without knowing every provider's types. What
//! changed is what happens immediately after: each operation is an inner
//! function returning its **typed** success value or a [`GitFailure`], so
//! `Value` never travels through the provider as the contract. A missing
//! required field is a decode failure at the boundary rather than a
//! `payload.get("…").ok_or_else` repeated in six handlers, and the six
//! `handle_*` methods are one-line mappers.
//!
//! ## The working directory is resolved here, not sent by the client
//!
//! #750 C2 requires that git only ever runs inside the Session's working
//! directory, and that the client cannot name an arbitrary path. A tmux session
//! is a shell the user can `cd` in at any moment, so the directory is a
//! property of the session *now*, not something the client knows or should be
//! trusted to assert.
//!
//! That resolution needs tmux, and tmux has its own chokepoint in
//! `nession-agent`. Rather than give this crate a dependency on tmux — which
//! would either duplicate the `-S` socket discipline or invert the layering —
//! the agent injects a resolver at construction. This module never learns how
//! the directory is discovered, and the agent never learns how git is invoked.
//!
//! A client-supplied `cwd` is deliberately **ignored** rather than rejected: a
//! payload carrying one is not an error worth failing on, and accepting it
//! would be the vulnerability.
//!
//! ## Reads are coalesced and budgeted; mutations only ordered (#4456)
//!
//! Every read first resolves the target (execution + explicit environment),
//! then joins an in-flight group keyed by that resolved generation, the unit,
//! its version and the normalized parameters. Identical concurrent reads share
//! one execution; different contexts never share. The shared execution holds
//! one [`GitOperation`] — its absolute deadline covers queueing and every
//! subprocess — and `GitCmd` acquires the Agent's bounded process slots for
//! each child. Before the shared answer is published the execution is
//! revalidated, so a result admitted for a predecessor is refused rather than
//! returned for its successor (#4457).
//!
//! Mutations are never coalesced and never replayed as reads. They keep their
//! repository lock and snapshot preconditions; the operation deadline only
//! decides how long the attempt may take, and a deadline during the command is
//! reported as an **unconfirmed** attempt, never as "nothing changed".

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};

use async_trait::async_trait;
use nession_common::extension::{AgentExtension, ExtensionUnitPolicy};
use nession_protocol::{IdentityError, ProtocolDescriptor};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tracing::debug;

use crate::execution::{ContextUnavailable, ExecutionContextResolver, SessionExecution};
use crate::protocol::branches::{BranchesOkV1, BranchesRequestV1};
use crate::protocol::commit::{CommitOkV1, CommitRequestV1};
use crate::protocol::create_commit::v1::{
    CreateCommitOkV1, CreateCommitRequestV1, CreateCommitResponseV1,
};
use crate::protocol::diff::v2::{DiffOkV2, DiffRequestV2, DiffSourceV2};
use crate::protocol::diff::v3::{DiffOkV3, DiffRequestV3};
use crate::protocol::diff::{DiffOkV1, DiffRequestV1};
use crate::protocol::log::{LogOkV1, LogRequestV1};
use crate::protocol::preview::v1::PreviewWantV1;
use crate::protocol::preview::{PreviewOkV1, PreviewRequestV1};
use crate::protocol::root::{RootOkV1, RootRequestV1};
use crate::protocol::stage::v1::{StageRequestV1, StageResponseV1};
use crate::protocol::status::v2::{StatusOkV2, StatusRequestV2};
use crate::protocol::status::{StatusOkV1, StatusRequestV1};
use crate::protocol::unstage::v1::{UnstageRequestV1, UnstageResponseV1};
use crate::protocol::worktrees::{WorktreesOkV1, WorktreesRequestV1};
use crate::protocol::{self, GitFailure, GitMutationResponseV1, GitResponseV1};
use crate::runtime::availability::GitAvailabilityCache;
use crate::runtime::branches;
use crate::runtime::cmd::GitCmd;
use crate::runtime::coalesce::{canonical_json, ReadCoalescer};
use crate::runtime::commit;
use crate::runtime::context::{self, RepositoryDirectories};
use crate::runtime::diff;
use crate::runtime::execution::{GitExecutionManager, GitOperation, GitOperationKind};
use crate::runtime::log;
use crate::runtime::mutate;
use crate::runtime::precondition;
use crate::runtime::preview as preview_runtime;
use crate::runtime::security::MAX_STATUS_BYTES;
use crate::runtime::snapshot;
use crate::runtime::status;
use crate::runtime::worktrees;
use crate::telemetry::{
    GitOperation as TelemetryOperation, GitOutcome, GitTelemetry, NoopTelemetry, OperationGuard,
};

/// The one place a `Value` becomes a contract.
///
/// A decode failure is a value to answer with, not a propagated error: a
/// malformed payload from a peer is something to reply to, and replying keeps
/// the caller's correlation id alive instead of leaving it waiting for a
/// response that will never come — which the UI reads as a hang, not an error.
fn decode<T: DeserializeOwned>(payload: Value) -> Result<T, GitFailure> {
    serde_json::from_value(payload).map_err(|e| GitFailure::Error {
        message: format!("malformed request: {e}"),
    })
}

/// The contract generation a request names.
///
/// Absent means v1 — the rule the protocol model states for a message that
/// predates versions. The registry has already refused a named version this
/// unit does not offer, so this only has to choose between served generations.
fn named_version(payload: &Value) -> u64 {
    payload
        .get("contract_version")
        .and_then(Value::as_u64)
        .unwrap_or(1)
}

/// Wrap an operation's typed outcome into the erased boundary's shape.
///
/// The single mapper the provider tests go through, so the operations cannot
/// come to disagree about what a failure looks like on the wire. Production
/// reads use [`encoded_outcome`] because their answer is shared; this is the
/// direct, typed form.
#[cfg(test)]
fn respond_with<T: Serialize>(outcome: Result<T, GitFailure>) -> anyhow::Result<Value> {
    let response = match outcome {
        Ok(data) => GitResponseV1::Ok { data },
        Err(failure) => failure.into_response(),
    };
    Ok(serde_json::to_value(response)?)
}

/// Encode a typed failure without letting serialization failure escape the
/// erased boundary. A failure the client cannot read is still an answer.
fn encoded_failure(failure: GitFailure) -> Value {
    serde_json::to_value(failure.into_response::<Value>()).unwrap_or_else(|error| {
        serde_json::json!({
            "state": "error",
            "message": format!("could not encode the git failure: {error}"),
        })
    })
}

/// Encode a pre-dispatch failure in the mutation vocabulary, where `Refused`
/// is the honest answer for a request that never reached the repository.
fn encoded_mutation_failure(failure: GitFailure) -> Value {
    serde_json::to_value(GitMutationResponseV1::<Value>::from_failure(failure)).unwrap_or_else(
        |error| {
            serde_json::json!({
                "state": "failed",
                "message": format!("could not encode the git failure: {error}"),
            })
        },
    )
}

/// The typed-response counterpart used inside a coalesced read: success is
/// serialized once and shared, failure becomes the provider's wire failure.
fn encoded_outcome<T: Serialize>(outcome: Result<T, GitFailure>) -> Result<Value, GitFailure> {
    match outcome {
        Ok(data) => {
            serde_json::to_value(GitResponseV1::Ok { data }).map_err(|error| GitFailure::Error {
                message: format!("could not encode the git answer: {error}"),
            })
        }
        Err(failure) => Ok(encoded_failure(failure)),
    }
}

pub struct GitAgentExtension {
    bin: String,
    /// The Agent-owned authority that resolves a Session to its admitted
    /// execution (#4457). Every command is bound to it, so a request cannot
    /// address a different Session/Pane/backend than the one admitted.
    resolve_execution: Arc<dyn ExecutionContextResolver>,
    /// One async mutex per actual mutation resource key.
    ///
    /// A key names the physical worktree/index or the shared common directory,
    /// scoped by the execution authority — never a bare root path, so two
    /// executions cannot collide merely because their roots spell the same
    /// string (#4458 SC-03). The keyed execution lane serializes one Session;
    /// this provider lock serializes the *resource*, which two Sessions can
    /// share.
    repo_locks: Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>,
    /// Bounded replay of commit outcomes by authority + repository instance +
    /// request id, with the normalized request fingerprint beside each entry.
    ///
    /// A response lost after a successful commit must not turn a transport
    /// retry into a second commit (#845 SC-09). Reusing an id for a *different*
    /// request is refused rather than replayed or repeated (#4458 SC-03).
    commit_results: Mutex<CommitResults>,
    /// The Agent-wide execution budget this provider acquires from (#4456).
    execution: Arc<GitExecutionManager>,
    /// `git --version`, cached per execution context (#4456).
    availability: Arc<GitAvailabilityCache>,
    /// In-flight identical reads (#4456). Never a result cache.
    reads: ReadCoalescer,
    /// Business/child observation hook (#4459). The default is the no-op.
    telemetry: Arc<dyn GitTelemetry>,
}

/// How long a commit outcome is remembered, by request id.
const MAX_REMEMBERED_COMMITS: usize = 128;

/// The longest request id accepted. An id is an opaque client token, not a
/// document; an unbounded string would become an unbounded map key.
const MAX_REQUEST_ID_BYTES: usize = 256;

/// The replay identity of one commit intent.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CommitReplayKey {
    /// The authority that asked: one Session cannot replay another's intent.
    session: String,
    /// The repository/worktree instance the request addressed.
    worktree: String,
    request_id: String,
}

/// A remembered answer plus the request fingerprint it belongs to.
#[derive(Debug, Clone)]
struct CommitReplayEntry {
    fingerprint: String,
    response: Value,
}

#[derive(Default)]
struct CommitResults {
    entries: HashMap<CommitReplayKey, CommitReplayEntry>,
    order: VecDeque<CommitReplayKey>,
}

impl CommitResults {
    fn get(&self, key: &CommitReplayKey) -> Option<CommitReplayEntry> {
        self.entries.get(key).cloned()
    }

    fn insert(&mut self, key: CommitReplayKey, entry: CommitReplayEntry) {
        while self.order.len() >= MAX_REMEMBERED_COMMITS {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            }
        }
        // A re-insert of the same key (after an eviction-retained order entry
        // cannot happen, but an explicit overwrite can) must not leave a
        // duplicate order slot.
        if self.entries.insert(key.clone(), entry).is_none() {
            self.order.push_back(key);
        }
    }
}

/// Why a mutation could not obtain a verified target.
///
/// `StalePrecondition` is typed rather than a generic failure because it is a
/// precondition conflict the telemetry owner classifies as
/// `stale_precondition` (#4459); the wire answer is still `refused`.
enum MutationReadyError {
    Failure(GitFailure),
    StalePrecondition(String),
}

impl From<GitFailure> for MutationReadyError {
    fn from(failure: GitFailure) -> Self {
        Self::Failure(failure)
    }
}

/// A resolved mutation target: the command bound to the canonical work-tree
/// root, the admitted execution and the physical repository it names.
struct MutationTarget {
    cmd: GitCmd,
    root: PathBuf,
    execution: SessionExecution,
    directories: RepositoryDirectories,
}

/// The repository/worktree instance a replay entry belongs to.
///
/// The execution authority and the physical resource identity both participate:
/// a reused request id in a different execution or a rebuilt checkout is a
/// different intent (#4457, #4458).
fn resource_instance(target: &MutationTarget) -> String {
    format!(
        "{}|{}",
        target.execution.identity().key(),
        target.directories.resource.lock_key()
    )
}

/// The lock key for the shared ref/object store of an admitted execution.
///
/// A commit updates references in the common directory. Two linked worktrees
/// have different worktree/git-dir identities, so their commits would not
/// otherwise serialize on the shared store; this physical key adds that
/// ordering while the per-worktree resource key keeps their independent index
/// edits parallel. It deliberately carries no execution generation: two
/// Sessions that name the same physical store must order together, and the
/// authority is revalidated separately.
fn common_lock_key(target: &MutationTarget) -> String {
    format!(
        "git-common:{}",
        target.directories.resource.common_git_dir.path
    )
}

/// A normalized fingerprint of the request a replay entry answers.
fn request_fingerprint(message: &str, expected_snapshot: &str) -> String {
    let mut hasher = Sha256::new();
    precondition::feed(&mut hasher, "message", message.as_bytes());
    precondition::feed(
        &mut hasher,
        "expected-snapshot",
        expected_snapshot.as_bytes(),
    );
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A request id is an opaque client token, bounded and free of control bytes.
fn validate_request_id(request_id: &str) -> Result<(), String> {
    if request_id.is_empty() {
        return Err("A commit needs a non-empty request id.".to_string());
    }
    if request_id.len() > MAX_REQUEST_ID_BYTES {
        return Err(format!(
            "The commit request id is longer than the {MAX_REQUEST_ID_BYTES}-byte limit."
        ));
    }
    if request_id.chars().any(char::is_control) {
        return Err("The commit request id must not contain control characters.".to_string());
    }
    Ok(())
}

fn commit_refused(message: String) -> Value {
    serde_json::to_value(GitMutationResponseV1::<CreateCommitOkV1>::Refused { message })
        .unwrap_or_default()
}

/// Replay a remembered answer only for the same normalized request.
fn replay_or_conflict(previous: CommitReplayEntry, fingerprint: &str) -> Value {
    if previous.fingerprint == fingerprint {
        previous.response
    } else {
        commit_refused(
            "This commit request id was already used for a different commit request. Nothing \
             was applied; use a new request id."
                .to_string(),
        )
    }
}

/// A read's resolved target: everything that makes two reads shareable (or
/// not), captured once before the in-flight registry is consulted.
struct PreparedTarget {
    bin: String,
    execution: SessionExecution,
    resolver: Arc<dyn ExecutionContextResolver>,
    manager: Arc<GitExecutionManager>,
    availability: Arc<GitAvailabilityCache>,
    telemetry: Arc<dyn GitTelemetry>,
}

impl PreparedTarget {
    /// Bind the admitted operation to this execution's one command.
    fn command(&self, operation: Arc<GitOperation>) -> Result<GitCmd, GitFailure> {
        Ok(GitCmd::bind(self.execution.clone(), self.bin.clone())?
            .with_operation(operation)
            .with_availability(Arc::clone(&self.availability))
            .with_telemetry(Arc::clone(&self.telemetry)))
    }

    /// The in-flight identity: the execution generation covers the Session
    /// instance, Pane, backend, working directory, environment fingerprint and
    /// toolchain, so two reads share only when everything the child observes is
    /// identical (#4457). The unit, its contract version and the canonical
    /// parameters complete the key, so v2 and v3 or two files never collide.
    fn coalescing_key(&self, unit: &str, version: u64, payload: &Value) -> String {
        format!(
            "{}\u{0}{}\u{0}{}\u{0}{}",
            self.execution.generation(),
            unit,
            version,
            canonical_json(payload)
        )
    }
}

/// A mutation deadline reached before any command ran: an honest refusal.
///
/// The message must never claim an outcome: no mutating command was spawned.
fn mutation_deadline_failure() -> GitFailure {
    GitFailure::Unavailable {
        reason: "timeout".to_string(),
        message: "The git mutation deadline expired while waiting for its repository \
                  resources; nothing was applied."
            .to_string(),
    }
}

/// Await one resolver/ownership step no later than the admitted deadline.
///
/// The mutation deadline covers queueing, not only subprocesses (#4456).
/// Awaiting the resolver without it would let an admitted operation outlive
/// its budget while still holding an outstanding-operation permit.
async fn before_mutation_deadline<T>(
    deadline: tokio::time::Instant,
    future: impl Future<Output = Result<T, GitFailure>>,
) -> Result<T, GitFailure> {
    match tokio::time::timeout_at(deadline, future).await {
        Ok(outcome) => outcome,
        Err(_) => Err(mutation_deadline_failure()),
    }
}

/// Acquire one repository lock no later than the admitted deadline.
///
/// The lock is contended only by mutations, and the waiter may have been
/// admitted after the holder; waiting for it past the waiter's own deadline
/// would keep an outstanding-operation slot busy after its request was due.
async fn lock_before(
    lock: Arc<tokio::sync::Mutex<()>>,
    deadline: tokio::time::Instant,
) -> Result<tokio::sync::OwnedMutexGuard<()>, MutationReadyError> {
    match tokio::time::timeout_at(deadline, lock.lock_owned()).await {
        Ok(guard) => Ok(guard),
        Err(_) => Err(MutationReadyError::Failure(mutation_deadline_failure())),
    }
}

/// Refuse to publish a result whose admitted execution is no longer current.
///
/// One revalidation per coalesced flight covers every caller that joined it:
/// they joined under the same generation, so the same authority check answers
/// for all of them.
async fn revalidate(
    resolver: &Arc<dyn ExecutionContextResolver>,
    admitted: &SessionExecution,
) -> Result<(), GitFailure> {
    let current =
        resolver
            .resolve(admitted.session_id())
            .await
            .map_err(|error: ContextUnavailable| GitFailure::Unavailable {
                reason: error.reason().to_string(),
                message: error.message().to_string(),
            })?;
    if current.same_authority(admitted) {
        Ok(())
    } else {
        Err(GitFailure::Unavailable {
            reason: "execution_context_changed".to_string(),
            message: "This Session's execution changed while the request was in flight; retry \
                      against the current Session."
                .to_string(),
        })
    }
}

impl GitAgentExtension {
    pub fn new(
        bin: impl Into<String>,
        resolve_execution: Arc<dyn ExecutionContextResolver>,
    ) -> Self {
        Self::with_execution(
            bin,
            resolve_execution,
            GitExecutionManager::new(Default::default()),
        )
    }

    /// Compose with the Agent's configured execution budget (#4456).
    ///
    /// One manager is shared by every provider that spawns Git, so the local
    /// capability and the GitHub hosting context account against the same
    /// process bound.
    pub fn with_execution(
        bin: impl Into<String>,
        resolve_execution: Arc<dyn ExecutionContextResolver>,
        execution: Arc<GitExecutionManager>,
    ) -> Self {
        Self {
            bin: bin.into(),
            resolve_execution,
            repo_locks: Mutex::new(HashMap::new()),
            commit_results: Mutex::new(CommitResults::default()),
            execution,
            availability: Arc::new(GitAvailabilityCache::new()),
            reads: ReadCoalescer::new(),
            telemetry: Arc::new(NoopTelemetry),
        }
    }

    /// Attach the Agent's metric adapter (#4459). Optional: without one the
    /// provider behaves exactly as before.
    pub fn with_telemetry(mut self, telemetry: Arc<dyn GitTelemetry>) -> Self {
        self.telemetry = Arc::clone(&telemetry);
        self.execution.set_telemetry(Arc::clone(&telemetry));
        self.reads.set_telemetry(telemetry);
        self
    }

    /// The execution budget this provider is bound to, for telemetry (#4459).
    pub fn execution_stats(&self) -> crate::runtime::execution::GitExecutionStats {
        self.execution.stats()
    }

    /// How many identical reads have shared an execution instead of starting
    /// one of their own. Observability for budget tests and telemetry (#4459).
    pub fn coalesced_reads(&self) -> u64 {
        self.reads.joined()
    }

    /// Report a mutation refusal that is a precondition conflict rather than a
    /// generic error. Only the typed variant is interpreted; messages are
    /// never parsed, so no repository text can reach a label.
    fn record_mutation_failure(&self, failure: &mutate::MutationFailure) {
        use crate::telemetry::GitReason;
        let reason = match failure {
            mutate::MutationFailure::RepositoryChanged(_) => Some(GitReason::RepositoryChanged),
            mutate::MutationFailure::StalePrecondition(_) => Some(GitReason::StalePrecondition),
            mutate::MutationFailure::ExternalChange { .. } => Some(GitReason::ExternalChange),
            mutate::MutationFailure::MissingIdentity(_) => Some(GitReason::MissingIdentity),
            mutate::MutationFailure::Unsupported(_) => Some(GitReason::Unsupported),
            mutate::MutationFailure::Refused(_)
            | mutate::MutationFailure::Failed { .. }
            | mutate::MutationFailure::Unconfirmed { .. } => None,
        };
        if let Some(reason) = reason {
            self.telemetry.mutation_conflict(reason);
        }
    }

    /// The lock for one actual resource key, created on first use and
    /// forgotten once no mutation holds it.
    fn repository_lock(&self, key: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .repo_locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = locks.get(key).and_then(Weak::upgrade) {
            return existing;
        }
        if locks.len() >= 64 {
            locks.retain(|_, weak| weak.strong_count() > 0);
        }
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        locks.insert(key.to_string(), Arc::downgrade(&lock));
        lock
    }

    fn remembered_commit(&self, key: &CommitReplayKey) -> Option<CommitReplayEntry> {
        self.commit_results
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(key)
    }

    fn remember_commit(&self, key: CommitReplayKey, entry: CommitReplayEntry) {
        self.commit_results
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key, entry);
    }

    /// Resolve a Session's execution or map the typed refusal.
    async fn resolve_execution(&self, session: &str) -> Result<SessionExecution, GitFailure> {
        self.resolve_execution
            .resolve(session)
            .await
            .map_err(|error: ContextUnavailable| GitFailure::Unavailable {
                reason: error.reason().to_string(),
                message: error.message().to_string(),
            })
    }

    /// Admit one mutation before anything else is resolved.
    ///
    /// The one absolute deadline therefore includes environment resolution,
    /// repository probing and any wait behind the repository lock (#4456). A
    /// deadline reached before the mutating command runs is reported as a
    /// refusal — nothing was applied.
    fn admit_mutation(&self) -> Result<Arc<GitOperation>, GitFailure> {
        self.execution
            .begin(GitOperationKind::Mutation)
            .map(Arc::new)
            .map_err(GitFailure::from)
    }

    /// Resolve the session's execution and explicit environment once.
    ///
    /// The admission itself happens per real execution inside
    /// [`Self::coalesced_read`], so a duplicate that joins an in-flight read
    /// does not consume a second operation slot.
    async fn prepare(&self, session: &str) -> Result<PreparedTarget, GitFailure> {
        let execution = self.resolve_execution(session).await?;
        Ok(PreparedTarget {
            bin: self.bin.clone(),
            execution,
            resolver: Arc::clone(&self.resolve_execution),
            manager: Arc::clone(&self.execution),
            availability: Arc::clone(&self.availability),
            telemetry: Arc::clone(&self.telemetry),
        })
    }

    /// Run one authorized read, sharing the execution with identical readers.
    ///
    /// Every failure — unresolved context, admission overload, a command error,
    /// or a stale execution fence — is encoded as this provider's wire failure,
    /// so a joiner receives the same answer the producer would have.
    async fn coalesced_read<F, Fut>(
        &self,
        session: &str,
        unit: &str,
        version: u64,
        payload: &Value,
        run: F,
    ) -> anyhow::Result<Value>
    where
        F: FnOnce(GitCmd) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Value, GitFailure>> + Send + 'static,
    {
        let prepared = match self.prepare(session).await {
            Ok(prepared) => prepared,
            Err(failure) => return Ok(encoded_failure(failure)),
        };
        let key = prepared.coalescing_key(unit, version, payload);
        Ok(self
            .reads
            .coalesce(key, move || async move {
                let admitted = prepared.execution.clone();
                let resolver = Arc::clone(&prepared.resolver);
                match prepared.manager.begin(GitOperationKind::Read) {
                    Ok(operation) => match prepared.command(Arc::new(operation)) {
                        Ok(cmd) => match run(cmd).await {
                            Ok(value) => match revalidate(&resolver, &admitted).await {
                                Ok(()) => value,
                                Err(failure) => encoded_failure(failure),
                            },
                            Err(failure) => encoded_failure(failure),
                        },
                        Err(failure) => encoded_failure(failure),
                    },
                    Err(error) => encoded_failure(GitFailure::from(error)),
                }
            })
            .await)
    }

    // ── Mutations (#845, #4458) ──────────────────────────────────────────

    /// Resolve the Session's repository and its actual mutation resources.
    ///
    /// The command is rebound to the resolved work-tree root: Git reports
    /// status paths root-relative but resolves path arguments relative to the
    /// process cwd, so a Session sitting in a subdirectory must not mutate
    /// through the subdirectory (#4458 SC-01). The physical identity comes from
    /// the #4457 execution-bound probe, not from the visible path.
    async fn mutation_target(
        &self,
        session: &str,
        operation: Arc<GitOperation>,
    ) -> Result<MutationTarget, GitFailure> {
        // Resolving the execution is part of the mutation's one absolute
        // deadline, not work before it: admission already happened (#4456).
        let execution =
            before_mutation_deadline(operation.deadline(), self.resolve_execution(session)).await?;
        let cmd = GitCmd::bind(execution.clone(), self.bin.clone())?
            .with_operation(operation)
            .with_availability(Arc::clone(&self.availability))
            .with_telemetry(Arc::clone(&self.telemetry));
        let (cmd, root) = ready(cmd).await?;
        let directories = context::probe_directories(&cmd)
            .await
            .map_err(|err| GitFailure::Error {
                message: format!("Could not resolve the repository's mutation resources: {err}"),
            })?
            .ok_or_else(|| GitFailure::NotARepository {
                message: "This Session's working directory is not a git repository.".to_string(),
            })?;
        Ok(MutationTarget {
            cmd,
            root,
            execution,
            directories,
        })
    }

    /// Acquire the actual resources in a fixed order, then prove the target is
    /// still the one the lock was taken for.
    ///
    /// Lock order is shared **common dir** before this worktree's **index**;
    /// stage/unstage take only the index. Two worktrees of one repository
    /// therefore serialize their commits without serializing their independent
    /// index edits, and no acquisition order can form a cycle.
    ///
    /// Revalidation is deliberately *after* acquisition: the Session may have
    /// been recreated, or the checkout replaced, while this request waited.
    /// The admitted execution generation and the physical resource identity
    /// are both compared, so a successor cannot inherit this write (#4457).
    async fn lock_and_revalidate(
        &self,
        session: &str,
        target: &MutationTarget,
        operation: &Arc<GitOperation>,
        needs_common_dir: bool,
    ) -> Result<Vec<tokio::sync::OwnedMutexGuard<()>>, MutationReadyError> {
        let deadline = operation.deadline();
        let mut guards = Vec::new();
        if needs_common_dir {
            let lock = self.repository_lock(&common_lock_key(target));
            guards.push(lock_before(lock, deadline).await?);
        }
        let lock = self.repository_lock(&target.directories.resource.lock_key());
        guards.push(lock_before(lock, deadline).await?);

        // The post-lock revalidation is inside the same deadline. A resolver
        // that stalls while the guards are held must not keep a waiter past
        // its own budget (nor this request past its own).
        let current = before_mutation_deadline(deadline, self.resolve_execution(session)).await?;
        if !current.same_authority(&target.execution) {
            // The execution contract (#4457) owns this answer: a successor
            // instance/Pane is a typed unavailable, not a repository change.
            // Nothing has been applied at this point.
            return Err(MutationReadyError::Failure(GitFailure::Unavailable {
                reason: "execution_context_changed".to_string(),
                message: "This Session's execution changed while the write waited for its \
                          turn; nothing was applied. Refresh Git Changes and try again."
                    .to_string(),
            }));
        }
        // Re-resolve from the Session's *current* directory, not the admitted
        // root: a repository that appeared or disappeared between the cwd and
        // the admitted work tree changes what the Session now addresses, and
        // the write must not be applied against the older target. The probe
        // shares the mutation's one absolute deadline (#4456).
        let fresh = GitCmd::bind(current, self.bin.clone())?
            .with_operation(Arc::clone(operation))
            .with_availability(Arc::clone(&self.availability))
            .with_telemetry(Arc::clone(&self.telemetry));
        let (fresh_cmd, fresh_root) = ready(fresh).await.map_err(MutationReadyError::Failure)?;
        if fresh_root != target.root {
            return Err(MutationReadyError::StalePrecondition(
                "The Session's repository changed while this write waited for its turn; \
                 nothing was applied. Refresh Git Changes and try again."
                    .to_string(),
            ));
        }
        let directories = context::probe_directories(&fresh_cmd)
            .await
            .map_err(|err| {
                MutationReadyError::Failure(GitFailure::Error {
                    message: format!(
                        "Could not re-resolve the repository's mutation resources: {err}"
                    ),
                })
            })?;
        match directories {
            Some(directories)
                if directories.resource.lock_key() == target.directories.resource.lock_key() => {}
            _ => {
                return Err(MutationReadyError::StalePrecondition(
                    "The Session's repository changed while this write waited for its turn; \
                     nothing was applied. Refresh Git Changes and try again."
                        .to_string(),
                ))
            }
        }
        Ok(guards)
    }

    async fn stage_operation(&self, request: StageRequestV1) -> StageResponseV1 {
        let operation = match self.admit_mutation() {
            Ok(operation) => operation,
            Err(failure) => return GitMutationResponseV1::from_failure(failure),
        };
        let target = match self
            .mutation_target(&request.target.session, Arc::clone(&operation))
            .await
        {
            Ok(target) => target,
            Err(failure) => return GitMutationResponseV1::from_failure(failure),
        };
        let _guards = match self
            .lock_and_revalidate(&request.target.session, &target, &operation, false)
            .await
        {
            Ok(ready) => ready,
            Err(MutationReadyError::Failure(failure)) => {
                return GitMutationResponseV1::from_failure(failure)
            }
            Err(MutationReadyError::StalePrecondition(message)) => {
                let failure = mutate::MutationFailure::StalePrecondition(message);
                self.record_mutation_failure(&failure);
                return failure.into_response();
            }
        };
        match mutate::stage(
            &target.cmd,
            &target.root,
            &request.path,
            &request.expected_snapshot,
        )
        .await
        {
            Ok(state) => GitMutationResponseV1::Ok { data: state.into() },
            Err(failure) => {
                self.record_mutation_failure(&failure);
                failure.into_response()
            }
        }
    }

    async fn unstage_operation(&self, request: UnstageRequestV1) -> UnstageResponseV1 {
        let operation = match self.admit_mutation() {
            Ok(operation) => operation,
            Err(failure) => return GitMutationResponseV1::from_failure(failure),
        };
        let target = match self
            .mutation_target(&request.target.session, Arc::clone(&operation))
            .await
        {
            Ok(target) => target,
            Err(failure) => return GitMutationResponseV1::from_failure(failure),
        };
        let _guards = match self
            .lock_and_revalidate(&request.target.session, &target, &operation, false)
            .await
        {
            Ok(ready) => ready,
            Err(MutationReadyError::Failure(failure)) => {
                return GitMutationResponseV1::from_failure(failure)
            }
            Err(MutationReadyError::StalePrecondition(message)) => {
                let failure = mutate::MutationFailure::StalePrecondition(message);
                self.record_mutation_failure(&failure);
                return failure.into_response();
            }
        };
        match mutate::unstage(
            &target.cmd,
            &target.root,
            &request.path,
            &request.expected_snapshot,
        )
        .await
        {
            Ok(state) => GitMutationResponseV1::Ok { data: state.into() },
            Err(failure) => {
                self.record_mutation_failure(&failure);
                failure.into_response()
            }
        }
    }

    /// Create a commit, replaying a repeated request identity instead of
    /// repeating the commit.
    ///
    /// The replay identity is `(authority, repository/worktree instance,
    /// request id)`, and the stored answer is bound to a fingerprint of the
    /// normalized request. The same id with a different message or reviewed
    /// snapshot is refused rather than replayed or executed. Entries are
    /// in-memory and bounded; eviction or a restart leaves the stale-snapshot
    /// check in `mutate::create_commit` as the guard, which cannot create a
    /// second commit blindly.
    async fn create_commit_operation(&self, request: CreateCommitRequestV1) -> Value {
        if let Err(message) = validate_request_id(&request.request_id) {
            return commit_refused(message);
        }

        let operation = match self.admit_mutation() {
            Ok(operation) => operation,
            Err(failure) => {
                return serde_json::to_value(
                    GitMutationResponseV1::<CreateCommitOkV1>::from_failure(failure),
                )
                .unwrap_or_default()
            }
        };
        let target = match self
            .mutation_target(&request.target.session, Arc::clone(&operation))
            .await
        {
            Ok(target) => target,
            Err(failure) => {
                return serde_json::to_value(
                    GitMutationResponseV1::<CreateCommitOkV1>::from_failure(failure),
                )
                .unwrap_or_default()
            }
        };

        let key = CommitReplayKey {
            session: request.target.session.clone(),
            worktree: resource_instance(&target),
            request_id: request.request_id.clone(),
        };
        let fingerprint = request_fingerprint(&request.message, &request.expected_snapshot);
        if let Some(previous) = self.remembered_commit(&key) {
            return replay_or_conflict(previous, &fingerprint);
        }

        let _guards = match self
            .lock_and_revalidate(&request.target.session, &target, &operation, true)
            .await
        {
            Ok(ready) => ready,
            Err(MutationReadyError::Failure(failure)) => {
                return serde_json::to_value(
                    GitMutationResponseV1::<CreateCommitOkV1>::from_failure(failure),
                )
                .unwrap_or_default()
            }
            Err(MutationReadyError::StalePrecondition(message)) => {
                let failure = mutate::MutationFailure::StalePrecondition(message);
                self.record_mutation_failure(&failure);
                let response: CreateCommitResponseV1 = failure.into_response();
                return serde_json::to_value(response).unwrap_or_default();
            }
        };

        // The first attempt may have finished between the lookup above and this
        // lock; replaying it here closes that window.
        if let Some(previous) = self.remembered_commit(&key) {
            return replay_or_conflict(previous, &fingerprint);
        }

        let outcome = mutate::create_commit(
            &target.cmd,
            &target.root,
            &request.message,
            &request.expected_snapshot,
        )
        .await;
        if let Err(failure) = &outcome {
            self.record_mutation_failure(failure);
        }
        // A refusal before Git ran is not an outcome to replay: the caller may
        // legitimately fix its state and retry with the same id. An attempt
        // that reached Git is, because a lost response must not repeat it —
        // except a deadline-truncated attempt, whose outcome is unknown (see
        // `MutationFailure::Unconfirmed`).
        let replayable = match &outcome {
            Ok(_) => true,
            Err(failure) => failure.should_replay(),
        };

        let response: CreateCommitResponseV1 = match outcome {
            Ok(applied) => GitMutationResponseV1::Ok {
                data: CreateCommitOkV1 {
                    commit: applied.commit,
                    state: applied.state.into(),
                },
            },
            Err(failure) => failure.into_response(),
        };

        let value = match serde_json::to_value(&response) {
            Ok(value) => value,
            Err(err) => {
                return serde_json::json!({ "state": "failed", "message": err.to_string() });
            }
        };
        if replayable {
            self.remember_commit(
                key,
                CommitReplayEntry {
                    fingerprint,
                    response: value.clone(),
                },
            );
        }
        value
    }

    // ── The erased boundary ──────────────────────────────────────────────

    async fn handle_status(&self, payload: Value) -> anyhow::Result<Value> {
        if named_version(&payload) >= 2 {
            let request: StatusRequestV2 = match decode(payload.clone()) {
                Ok(request) => request,
                Err(failure) => return Ok(encoded_failure(failure)),
            };
            let session = request.target.session.clone();
            self.coalesced_read(
                &session,
                protocol::status::ID,
                2,
                &payload,
                move |cmd| async move { encoded_outcome(read_status_v2(cmd, request).await) },
            )
            .await
        } else {
            let request: StatusRequestV1 = match decode(payload.clone()) {
                Ok(request) => request,
                Err(failure) => return Ok(encoded_failure(failure)),
            };
            let session = request.target.session.clone();
            self.coalesced_read(
                &session,
                protocol::status::ID,
                1,
                &payload,
                move |cmd| async move { encoded_outcome(read_status(cmd, request).await) },
            )
            .await
        }
    }

    async fn handle_diff(&self, payload: Value) -> anyhow::Result<Value> {
        let version = named_version(&payload);
        if version >= 3 {
            let request: DiffRequestV3 = match decode(payload.clone()) {
                Ok(request) => request,
                Err(failure) => return Ok(encoded_failure(failure)),
            };
            let session = request.target.session.clone();
            self.coalesced_read(
                &session,
                protocol::diff::ID,
                3,
                &payload,
                move |cmd| async move { encoded_outcome(read_diff_v3(cmd, request).await) },
            )
            .await
        } else if version >= 2 {
            let request: DiffRequestV2 = match decode(payload.clone()) {
                Ok(request) => request,
                Err(failure) => return Ok(encoded_failure(failure)),
            };
            let session = request.target.session.clone();
            self.coalesced_read(
                &session,
                protocol::diff::ID,
                2,
                &payload,
                move |cmd| async move { encoded_outcome(read_diff_v2(cmd, request).await) },
            )
            .await
        } else {
            let request: DiffRequestV1 = match decode(payload.clone()) {
                Ok(request) => request,
                Err(failure) => return Ok(encoded_failure(failure)),
            };
            let session = request.target.session.clone();
            self.coalesced_read(
                &session,
                protocol::diff::ID,
                1,
                &payload,
                move |cmd| async move { encoded_outcome(read_diff(cmd, request).await) },
            )
            .await
        }
    }

    async fn handle_stage(&self, payload: Value) -> anyhow::Result<Value> {
        let request: StageRequestV1 = match decode(payload) {
            Ok(request) => request,
            Err(failure) => return Ok(encoded_mutation_failure(failure)),
        };
        Ok(serde_json::to_value(self.stage_operation(request).await)?)
    }

    async fn handle_unstage(&self, payload: Value) -> anyhow::Result<Value> {
        let request: UnstageRequestV1 = match decode(payload) {
            Ok(request) => request,
            Err(failure) => return Ok(encoded_mutation_failure(failure)),
        };
        Ok(serde_json::to_value(self.unstage_operation(request).await)?)
    }

    async fn handle_create_commit(&self, payload: Value) -> anyhow::Result<Value> {
        let request: CreateCommitRequestV1 = match decode(payload) {
            Ok(request) => request,
            Err(failure) => return Ok(encoded_mutation_failure(failure)),
        };
        Ok(self.create_commit_operation(request).await)
    }

    async fn handle_preview(&self, payload: Value) -> anyhow::Result<Value> {
        let request: PreviewRequestV1 = match decode(payload.clone()) {
            Ok(request) => request,
            Err(failure) => return Ok(encoded_failure(failure)),
        };
        let session = request.target.session.clone();
        self.coalesced_read(
            &session,
            protocol::preview::ID,
            1,
            &payload,
            move |cmd| async move { encoded_outcome(read_preview(cmd, request).await) },
        )
        .await
    }

    async fn handle_log(&self, payload: Value) -> anyhow::Result<Value> {
        let request: LogRequestV1 = match decode(payload.clone()) {
            Ok(request) => request,
            Err(failure) => return Ok(encoded_failure(failure)),
        };
        let session = request.target.session.clone();
        self.coalesced_read(
            &session,
            protocol::log::ID,
            1,
            &payload,
            move |cmd| async move { encoded_outcome(read_log(cmd, request).await) },
        )
        .await
    }

    async fn handle_commit(&self, payload: Value) -> anyhow::Result<Value> {
        let request: CommitRequestV1 = match decode(payload.clone()) {
            Ok(request) => request,
            Err(failure) => return Ok(encoded_failure(failure)),
        };
        let session = request.target.session.clone();
        self.coalesced_read(
            &session,
            protocol::commit::ID,
            1,
            &payload,
            move |cmd| async move { encoded_outcome(read_commit(cmd, request).await) },
        )
        .await
    }

    async fn handle_branches(&self, payload: Value) -> anyhow::Result<Value> {
        let request: BranchesRequestV1 = match decode(payload.clone()) {
            Ok(request) => request,
            Err(failure) => return Ok(encoded_failure(failure)),
        };
        let session = request.target.session.clone();
        self.coalesced_read(
            &session,
            protocol::branches::ID,
            1,
            &payload,
            move |cmd| async move { encoded_outcome(read_branches(cmd, request).await) },
        )
        .await
    }

    async fn handle_worktrees(&self, payload: Value) -> anyhow::Result<Value> {
        let request: WorktreesRequestV1 = match decode(payload.clone()) {
            Ok(request) => request,
            Err(failure) => return Ok(encoded_failure(failure)),
        };
        let session = request.target.session.clone();
        self.coalesced_read(
            &session,
            protocol::worktrees::ID,
            1,
            &payload,
            move |cmd| async move { encoded_outcome(read_worktrees(cmd, request).await) },
        )
        .await
    }

    async fn handle_root(&self, payload: Value) -> anyhow::Result<Value> {
        let request: RootRequestV1 = match decode(payload.clone()) {
            Ok(request) => request,
            Err(failure) => return Ok(encoded_failure(failure)),
        };
        let session = request.target.session.clone();
        self.coalesced_read(
            &session,
            protocol::root::ID,
            1,
            &payload,
            move |cmd| async move { encoded_outcome(read_root(cmd, request).await) },
        )
        .await
    }
}

// ── Read bodies ─────────────────────────────────────────────────────────
//
// Free functions so a coalesced flight can own its command and run detached
// from the extension borrow. They use no provider state beyond the command.

/// The readiness probe every operation shares: is git here at all, and is this
/// directory a repository? #750 requires these be reported separately — "no
/// git installed" and "not a repository" are different problems with different
/// fixes.
///
/// The answer is cached per execution context (#4456), and the command is
/// rebound to the real work tree, so from here on the per-worktree read slots
/// are shared by every Session inside this repository rather than by each raw
/// cwd string. Rebinding to the root also keeps a Session sitting in a
/// subdirectory from addressing root-relative paths through the subdirectory
/// (#4458 SC-01).
async fn ready(cmd: GitCmd) -> Result<(GitCmd, PathBuf), GitFailure> {
    match cmd.ensure_available().await {
        Ok(true) => {}
        Ok(false) => {
            return Err(GitFailure::Unavailable {
                reason: "git_not_installed".to_string(),
                message: "git is not available on this host.".to_string(),
            })
        }
        Err(error) => return Err(GitFailure::from(error)),
    }
    match cmd.resolve_root().await {
        Ok(Some(root)) => Ok((
            cmd.with_worktree_root(root.clone()).with_workdir(&root),
            root,
        )),
        Ok(None) => Err(GitFailure::NotARepository {
            message: "This Session's working directory is not a git repository.".to_string(),
        }),
        Err(err) => Err(GitFailure::from(err)),
    }
}

async fn read_status(cmd: GitCmd, _request: StatusRequestV1) -> Result<StatusOkV1, GitFailure> {
    let (cmd, root) = ready(cmd).await?;
    let out = cmd
        .run(
            &["status", "--porcelain=v2", "--branch", "-z"],
            MAX_STATUS_BYTES,
        )
        .await?;
    let parsed = status::parse_with_truncation(&out.stdout, out.truncated())?;

    debug!(
        branch = parsed.branch.as_deref().unwrap_or("(detached)"),
        changed = parsed.changed_count(),
        "git status"
    );

    Ok(StatusOkV1 {
        status: parsed,
        // The work tree this status describes. Terminal Signal identity needs
        // it (`capability-emergence.md` names the worktree), and the Workspace
        // header shows it, so it rides along rather than costing a second
        // request.
        root: root.to_string_lossy().to_string(),
        // So a partial listing is never presented as a whole one.
        truncated: out.truncated(),
        truncated_bytes: out.truncated_bytes,
    })
}

/// v2: the listing plus the snapshot it describes, from one observation.
async fn read_status_v2(cmd: GitCmd, _request: StatusRequestV2) -> Result<StatusOkV2, GitFailure> {
    let (cmd, root) = ready(cmd).await?;
    let state = snapshot::read(&cmd, &root).await?;
    Ok(StatusOkV2 {
        status: state.status,
        root: root.to_string_lossy().to_string(),
        snapshot: state.snapshot,
        truncated: state.truncated,
        truncated_bytes: state.truncated_bytes,
    })
}

async fn read_diff(cmd: GitCmd, request: DiffRequestV1) -> Result<DiffOkV1, GitFailure> {
    let (cmd, _root) = ready(cmd).await?;
    Ok(DiffOkV1 {
        diff: diff::file_diff(&cmd, &request.path, request.commit.as_deref()).await?,
    })
}

/// v2: the patch plus the state it was read from, from a typed source.
///
/// The snapshot is read **before** the patch, so the token can only be older
/// than the bytes the client sees. The reverse order would let a token describe
/// a state newer than the reviewed patch.
async fn read_diff_v2(cmd: GitCmd, request: DiffRequestV2) -> Result<DiffOkV2, GitFailure> {
    let (cmd, root) = ready(cmd).await?;
    let state = snapshot::read(&cmd, &root).await?;
    Ok(DiffOkV2 {
        diff: diff::file_diff_scoped(&cmd, &request.path, &request.source).await?,
        snapshot: state.snapshot,
    })
}

/// v3: the same patch, with the snapshot only where a mutation needs it.
///
/// An immutable `commit` source describes bytes that cannot change, so it does
/// not scan the working tree and carries no snapshot token. The three mutable
/// sources keep the v2 precondition: the snapshot is read before the patch.
async fn read_diff_v3(cmd: GitCmd, request: DiffRequestV3) -> Result<DiffOkV3, GitFailure> {
    let (cmd, root) = ready(cmd).await?;
    if matches!(request.source, DiffSourceV2::Commit { .. }) {
        return Ok(DiffOkV3 {
            diff: diff::file_diff_scoped(&cmd, &request.path, &request.source).await?,
            snapshot: None,
        });
    }
    let state = snapshot::read(&cmd, &root).await?;
    Ok(DiffOkV3 {
        diff: diff::file_diff_scoped(&cmd, &request.path, &request.source).await?,
        snapshot: Some(state.snapshot),
    })
}

/// Current worktree bytes for an untracked or unmerged row (#2838).
///
/// This is not a diff and not a filesystem browser: the path is checked
/// against the selected status kind before and after the read, and the
/// runtime opens it component-by-component without following links.
async fn read_preview(cmd: GitCmd, request: PreviewRequestV1) -> Result<PreviewOkV1, GitFailure> {
    let (cmd, root) = ready(cmd).await?;
    let preview = match request.want.unwrap_or_default() {
        PreviewWantV1::Text => {
            preview_runtime::file_preview(&cmd, &root, &request.path, request.expected).await?
        }
        PreviewWantV1::Media => {
            preview_runtime::file_media(&cmd, &root, &request.path, request.expected).await?
        }
    };
    Ok(PreviewOkV1 { preview })
}

/// Recent commits on the current branch (#826 §4: History).
///
/// `try_from` rather than `as`: the client picks this number, and a cast
/// would wrap a value that does not fit — turning "give me everything" into
/// "give me four". An unusable number is treated as absent, which falls back
/// to the default.
async fn read_log(cmd: GitCmd, request: LogRequestV1) -> Result<LogOkV1, GitFailure> {
    let (cmd, _root) = ready(cmd).await?;
    let limit = request.limit.and_then(|n| usize::try_from(n).ok());
    Ok(LogOkV1 {
        history: log::history(&cmd, limit, request.before.as_deref()).await?,
    })
}

async fn read_commit(cmd: GitCmd, request: CommitRequestV1) -> Result<CommitOkV1, GitFailure> {
    let (cmd, _root) = ready(cmd).await?;
    Ok(CommitOkV1 {
        commit: commit::commit_detail(&cmd, &request.oid).await?,
    })
}

/// Local branches and their tracking state (#846).
async fn read_branches(
    cmd: GitCmd,
    request: BranchesRequestV1,
) -> Result<BranchesOkV1, GitFailure> {
    let (cmd, _root) = ready(cmd).await?;
    let limit = request.limit.and_then(|n| usize::try_from(n).ok());
    Ok(BranchesOkV1 {
        branches: branches::branches(&cmd, limit).await?,
    })
}

/// The repository's worktrees, with the Session's own marked (#846).
async fn read_worktrees(
    cmd: GitCmd,
    _request: WorktreesRequestV1,
) -> Result<WorktreesOkV1, GitFailure> {
    let (cmd, root) = ready(cmd).await?;
    Ok(WorktreesOkV1 {
        worktrees: worktrees::worktrees(&cmd, &root).await?,
    })
}

/// The work tree root on its own, for a caller that wants the address and
/// not the listing (#826: entering the Workspace from a Peek preserves
/// repo/worktree context without re-fetching the status).
async fn read_root(cmd: GitCmd, _request: RootRequestV1) -> Result<RootOkV1, GitFailure> {
    let (_, root) = ready(cmd).await?;
    Ok(RootOkV1 {
        root: root.to_string_lossy().to_string(),
    })
}

#[async_trait]
impl AgentExtension for GitAgentExtension {
    fn name(&self) -> &'static str {
        "git"
    }

    /// The contracts this provider offers, from the module that owns them.
    ///
    /// The registry derives its routing table from these, so there is no second
    /// list to drift: the advertised set and the routed set are the same set.
    fn descriptors(&self) -> Result<Vec<ProtocolDescriptor>, IdentityError> {
        crate::protocol::descriptors()
    }

    /// Scheduling is provider-owned and separate from the manifest (#974).
    ///
    /// The three mutations are serialized per Session by the runtime's keyed
    /// lane; the extension adds a per-repository lock because two Sessions can
    /// address one repository. Every read unit keeps the default query policy,
    /// so their existing concurrency is unchanged; the Git-specific process
    /// budget is acquired at the `GitCmd` owner (#4456), not by this lane.
    fn execution_policies(&self) -> Vec<(&'static str, ExtensionUnitPolicy)> {
        vec![
            (
                protocol::stage::v1::WIRE,
                ExtensionUnitPolicy::SessionMutation,
            ),
            (
                protocol::unstage::v1::WIRE,
                ExtensionUnitPolicy::SessionMutation,
            ),
            (
                protocol::create_commit::v1::WIRE,
                ExtensionUnitPolicy::SessionMutation,
            ),
        ]
    }

    async fn handle_command(&self, command: &str, payload: Value) -> anyhow::Result<Value> {
        // Matching on the contracts' ids rather than re-spelled strings: the
        // registry hands the wire over verbatim and the wire *is* the
        // ProtocolId, which is the relation asserted by the test module below.
        //
        // The request metric is emitted around this one dispatch point, so a
        // new arm cannot forget it (#4459). A dropped/cancelled future reports
        // `cancelled` from the guard; a typed failure is `error`.
        let Some(operation) = operation_for(command) else {
            anyhow::bail!("unknown git command: {command}");
        };
        let mut telemetry = OperationGuard::new(Arc::clone(&self.telemetry), operation);
        let result = match command {
            protocol::status::ID => self.handle_status(payload).await,
            protocol::diff::ID => self.handle_diff(payload).await,
            protocol::preview::ID => self.handle_preview(payload).await,
            protocol::root::ID => self.handle_root(payload).await,
            protocol::log::ID => self.handle_log(payload).await,
            protocol::commit::ID => self.handle_commit(payload).await,
            protocol::branches::ID => self.handle_branches(payload).await,
            protocol::worktrees::ID => self.handle_worktrees(payload).await,
            protocol::stage::ID => self.handle_stage(payload).await,
            protocol::unstage::ID => self.handle_unstage(payload).await,
            protocol::create_commit::ID => self.handle_create_commit(payload).await,
            other => anyhow::bail!("unknown git command: {other}"),
        };
        let outcome = match &result {
            Ok(value) if value.get("state").and_then(Value::as_str) == Some("ok") => {
                GitOutcome::Success
            }
            _ => GitOutcome::Error,
        };
        telemetry.finish(outcome);
        result
    }
}

/// The bounded operation a wire name serves (#4459).
///
/// The set is the provider's own Protocol Units; the request metric can only
/// name one of them. An unknown command is refused before any metric or child.
fn operation_for(command: &str) -> Option<TelemetryOperation> {
    match command {
        protocol::status::ID => Some(TelemetryOperation::Status),
        protocol::diff::ID => Some(TelemetryOperation::Diff),
        protocol::preview::ID => Some(TelemetryOperation::Preview),
        protocol::root::ID => Some(TelemetryOperation::Root),
        protocol::log::ID => Some(TelemetryOperation::Log),
        protocol::commit::ID => Some(TelemetryOperation::Commit),
        protocol::branches::ID => Some(TelemetryOperation::Branches),
        protocol::worktrees::ID => Some(TelemetryOperation::Worktrees),
        protocol::stage::ID => Some(TelemetryOperation::Stage),
        protocol::unstage::ID => Some(TelemetryOperation::Unstage),
        protocol::create_commit::ID => Some(TelemetryOperation::CreateCommit),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #4456 review: waiting for the repository lock is inside the mutation's
    /// one absolute deadline, not an unbounded await holding an admitted
    /// operation slot.
    #[tokio::test]
    async fn a_repository_lock_wait_is_bounded_by_the_mutation_deadline() {
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        let held = Arc::clone(&lock).lock_owned().await;
        let started = std::time::Instant::now();

        let outcome = lock_before(
            Arc::clone(&lock),
            tokio::time::Instant::now() + std::time::Duration::from_millis(50),
        )
        .await;

        match outcome {
            Err(MutationReadyError::Failure(GitFailure::Unavailable { reason, message })) => {
                assert_eq!(reason, "timeout");
                assert!(message.contains("nothing was applied"), "{message}");
            }
            _ => panic!("a held lock must produce the typed deadline refusal"),
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "the lock wait must stop at its deadline, took {:?}",
            started.elapsed()
        );
        drop(held);
    }

    /// #4456 review: a stalled resolver is inside the same deadline, so it
    /// cannot outlive the admitted operation while holding its permit.
    #[tokio::test]
    async fn a_stalled_resolver_is_bounded_by_the_mutation_deadline() {
        let started = std::time::Instant::now();
        let outcome = before_mutation_deadline(
            tokio::time::Instant::now() + std::time::Duration::from_millis(50),
            async {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                Ok::<(), GitFailure>(())
            },
        )
        .await;

        match outcome {
            Err(GitFailure::Unavailable { reason, message }) => {
                assert_eq!(reason, "timeout");
                assert!(message.contains("nothing was applied"), "{message}");
            }
            _ => panic!("a stalled resolver must produce the typed deadline failure"),
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "the resolver wait must stop at its deadline, took {:?}",
            started.elapsed()
        );
    }

    /// Every contract's wire type, with the id it is supposed to strip to.
    fn contracts() -> Vec<(&'static str, &'static str)> {
        vec![
            (crate::protocol::status::v1::WIRE, protocol::status::ID),
            (crate::protocol::diff::v1::WIRE, protocol::diff::ID),
            (crate::protocol::preview::v1::WIRE, protocol::preview::ID),
            (crate::protocol::root::v1::WIRE, protocol::root::ID),
            (crate::protocol::log::v1::WIRE, protocol::log::ID),
            (crate::protocol::commit::v1::WIRE, protocol::commit::ID),
            (crate::protocol::branches::v1::WIRE, protocol::branches::ID),
            (
                crate::protocol::worktrees::v1::WIRE,
                protocol::worktrees::ID,
            ),
            (crate::protocol::stage::v1::WIRE, protocol::stage::ID),
            (crate::protocol::unstage::v1::WIRE, protocol::unstage::ID),
            (
                crate::protocol::create_commit::v1::WIRE,
                protocol::create_commit::ID,
            ),
        ]
    }

    fn extension() -> GitAgentExtension {
        GitAgentExtension::new("git", Arc::new(NoExecution))
    }

    #[test]
    fn the_wire_is_the_id_that_handle_command_matches_on() {
        // This asserted that the wire stripped to the id — the registry used to
        // do `strip_prefix("extension.")` and hand the remainder to
        // `handle_command`, which matches on the ids above.
        //
        // There is no strip now. The wire *is* the id, and `handle_command`
        // receives exactly what the contract declared, so this asserts the
        // equality the strip used to produce rather than the strip.
        for (wire, id) in contracts() {
            assert_eq!(
                wire, id,
                "`handle_command` matches on `{id}`, so the wire must be it"
            );
        }
    }

    #[test]
    fn the_advertised_wire_types_are_the_contracts_own() {
        // The registry routes on these and the manifest is built from them, so
        // "advertised" and "routed" are one set. A unit that answers several
        // versions advertises its one wire once per version; the test compares
        // the wire names as a set, because that is what the registry indexes.
        let advertised: std::collections::BTreeSet<String> = extension()
            .descriptors()
            .unwrap()
            .into_iter()
            .flat_map(|d| d.contracts.into_iter().flat_map(|c| c.wire))
            .collect();
        let expected: std::collections::BTreeSet<String> = contracts()
            .into_iter()
            .map(|(wire, _)| wire.to_string())
            .collect();
        assert_eq!(advertised, expected);
    }

    #[test]
    fn every_advertised_type_dispatches_to_something() {
        // The other half: a wire type advertised but not matched falls through
        // to `unknown git command`, which the registry would only discover when
        // someone called it.
        let extension = extension();
        for (wire, _) in contracts() {
            // No strip here: the wire *is* the command `handle_command` matches
            // on, so `is_known_command` is asked about the advertised name
            // itself rather than about a namespace-stripped copy of it.
            assert!(
                is_known_command(wire),
                "`{wire}` is advertised but no match arm handles it"
            );
        }
        assert!(!is_known_command("git.nonexistent"));
        assert!(extension.name() == "git");
    }

    /// #4459: every advertised unit has a bounded operation label, so the
    /// request metric cannot silently lose an arm.
    #[test]
    fn every_advertised_type_has_a_telemetry_operation() {
        for (wire, _) in contracts() {
            assert!(
                operation_for(wire).is_some(),
                "`{wire}` has no operation label"
            );
        }
        assert!(operation_for("git.nonexistent").is_none());
    }

    /// The set `handle_command` matches, spelled once for the test above.
    ///
    /// A `match` cannot be introspected, so the arms are mirrored here — the
    /// test fails if the two lists drift, which is the failure it exists for.
    fn is_known_command(command: &str) -> bool {
        [
            protocol::status::ID,
            protocol::diff::ID,
            protocol::preview::ID,
            protocol::root::ID,
            protocol::log::ID,
            protocol::commit::ID,
            protocol::branches::ID,
            protocol::worktrees::ID,
            protocol::stage::ID,
            protocol::unstage::ID,
            protocol::create_commit::ID,
        ]
        .contains(&command)
    }

    #[test]
    fn a_decode_failure_answers_rather_than_propagating() {
        // A malformed payload from a peer is something to answer: propagating
        // would leave the caller's correlation id waiting for a reply that never
        // comes, which reads to the UI as a hang rather than an error.
        let failure = decode::<StatusRequestV1>(serde_json::json!({})).unwrap_err();
        let value = respond_with::<StatusOkV1>(Err(failure)).unwrap();
        assert_eq!(value["state"], "error");
        assert!(
            value["message"].as_str().unwrap_or("").contains("session"),
            "the message should name the missing field, got {value}"
        );
    }

    #[test]
    fn a_client_supplied_working_directory_is_still_ignored() {
        // #750 C2, restated at the boundary: the typed request has nowhere to
        // put a `cwd`, so accepting one is no longer expressible.
        let request: StatusRequestV1 =
            serde_json::from_value(serde_json::json!({"session": "s", "cwd": "/etc"})).unwrap();
        assert_eq!(request.target.session, "s");
    }

    /// #4456: two reads share a flight only when the admitted execution — its
    /// generation covers Session instance, Pane, backend, working directory,
    /// environment and toolchain — and the unit/version/parameters are equal.
    #[test]
    fn a_coalescing_key_separates_executions_and_parameters() {
        use crate::execution::{ExecutionBackend, ExecutionToolchain, ToolchainSource};
        use std::collections::BTreeMap;

        fn target(workdir: &str, environment: &str) -> PreparedTarget {
            PreparedTarget {
                bin: "git".to_string(),
                execution: SessionExecution::new(
                    "agent1:dev",
                    "instance-1",
                    "%1",
                    Some(1234),
                    ExecutionBackend::Native,
                    workdir,
                    BTreeMap::from([("GIT_AUTHOR_NAME".to_string(), environment.to_string())]),
                    ExecutionToolchain {
                        identity: "native-host".to_string(),
                        source: ToolchainSource::NativeHost,
                    },
                ),
                resolver: Arc::new(NoExecution),
                manager: GitExecutionManager::new(Default::default()),
                availability: Arc::new(GitAvailabilityCache::new()),
                telemetry: Arc::new(NoopTelemetry),
            }
        }

        let payload = serde_json::json!({"session": "s", "path": "a.txt"});
        let first = target("/repo/a", "author-a").coalescing_key(protocol::diff::ID, 3, &payload);
        assert_eq!(
            first,
            target("/repo/a", "author-a").coalescing_key(protocol::diff::ID, 3, &payload),
            "identical context, unit, version and parameters coalesce"
        );
        assert_ne!(
            first,
            target("/repo/b", "author-a").coalescing_key(protocol::diff::ID, 3, &payload),
            "different worktrees never share"
        );
        assert_ne!(
            first,
            target("/repo/a", "author-b").coalescing_key(protocol::diff::ID, 3, &payload),
            "different credential/environment scopes never share"
        );
        assert_ne!(
            first,
            target("/repo/a", "author-a").coalescing_key(protocol::diff::ID, 2, &payload),
            "different contract generations never share"
        );
        assert_ne!(
            first,
            target("/repo/a", "author-a").coalescing_key(protocol::status::ID, 3, &payload),
            "different units never share"
        );
        assert_ne!(
            first,
            target("/repo/a", "author-a").coalescing_key(
                protocol::diff::ID,
                3,
                &serde_json::json!({"session": "s", "path": "b.txt"})
            ),
            "different parameters never share"
        );
    }

    /// A resolver that knows no session, so the tests above can build the
    /// extension without tmux.
    struct NoExecution;

    #[async_trait]
    impl ExecutionContextResolver for NoExecution {
        async fn resolve(&self, _session: &str) -> Result<SessionExecution, ContextUnavailable> {
            Err(ContextUnavailable::new(
                "session_not_found",
                "No live Session matches this request.",
            ))
        }
    }
}
