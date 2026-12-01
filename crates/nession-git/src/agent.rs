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
//! Every read first resolves the target (workdir + explicit environment), then
//! joins an in-flight group keyed by that resolved context, the unit, its
//! version and the normalized parameters. Identical concurrent reads share one
//! execution; different contexts never share. The shared execution holds one
//! [`GitOperation`](crate::runtime::execution::GitOperation) — its absolute
//! deadline covers queueing and every subprocess — and `GitCmd` acquires the
//! Agent's bounded process slots for each child.
//!
//! Mutations are never coalesced and never replayed. They keep their repository
//! lock and snapshot preconditions; the operation deadline only decides how long
//! the attempt may take, and a deadline during the command is reported as an
//! **unconfirmed** attempt, never as "nothing changed".

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use async_trait::async_trait;
use nession_common::extension::{AgentExtension, ExtensionUnitPolicy};
use nession_common::session_env::SessionEnvironment;
use nession_protocol::{IdentityError, ProtocolDescriptor};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use tracing::debug;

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
use crate::runtime::availability::{environment_fingerprint, GitAvailabilityCache};
use crate::runtime::branches;
use crate::runtime::cmd::GitCmd;
use crate::runtime::coalesce::{canonical_json, ReadCoalescer};
use crate::runtime::commit;
use crate::runtime::diff;
use crate::runtime::execution::{GitExecutionManager, GitOperation, GitOperationKind};
use crate::runtime::log;
use crate::runtime::mutate;
use crate::runtime::preview as preview_runtime;
use crate::runtime::security::MAX_STATUS_BYTES;
use crate::runtime::snapshot;
use crate::runtime::status;
use crate::runtime::worktrees;
use crate::telemetry::{
    GitOperation as TelemetryOperation, GitOutcome, GitTelemetry, NoopTelemetry, OperationGuard,
};
/// Resolves a Session identifier to its current working directory, or `None`
/// when the session is unknown. Injected by the agent.
///
/// Async because the real implementation asks tmux, and the tmux chokepoint is
/// async. Keeping it a trait rather than a closure means this crate states the
/// contract — "given a session, where is its shell?" — without knowing that the
/// answer involves a socket.
#[async_trait]
pub trait WorkdirResolver: Send + Sync {
    async fn resolve(&self, session: &str) -> Option<PathBuf>;
}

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
/// The single mapper every `handle_*` goes through, so the operations cannot
/// come to disagree about what a failure looks like on the wire. `T` is pinned
/// by the `Ok` arm, which is why the failure arm needs no annotation.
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
    resolve_workdir: Arc<dyn WorkdirResolver>,
    /// One async mutex per resolved repository root.
    ///
    /// The keyed execution lane serializes mutations of one Session; the same
    /// repository can be reachable from two Sessions, and Git's index lock is a
    /// process-global failure waiting to happen rather than an ordering policy.
    /// This is the provider-owned part of #845's concurrency rule; the lane is
    /// the runtime-owned part.
    repo_locks: Mutex<HashMap<PathBuf, Weak<tokio::sync::Mutex<()>>>>,
    /// Bounded replay of commit outcomes by `(repository, request id)`.
    ///
    /// A response lost after a successful commit must not turn a transport
    /// retry into a second commit (#845 SC-09). The snapshot check alone makes
    /// a retry fail rather than duplicate; replaying the original answer makes
    /// it truthful as well.
    commit_results: Mutex<CommitResults>,
    /// How this host resolves a Session's explicit environment overrides
    /// (#4080). Every child this provider launches is Session-addressed, so
    /// its explicit values are applied on top of the inherited Agent
    /// environment.
    session_env: Arc<dyn SessionEnvironment>,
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

#[derive(Default)]
struct CommitResults {
    entries: HashMap<(String, String), Value>,
    order: VecDeque<(String, String)>,
}

impl CommitResults {
    fn get(&self, key: &(String, String)) -> Option<Value> {
        self.entries.get(key).cloned()
    }

    fn insert(&mut self, key: (String, String), value: Value) {
        while self.order.len() >= MAX_REMEMBERED_COMMITS {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, value);
    }
}

/// A read's resolved target: everything that makes two reads shareable (or
/// not), captured once before the in-flight registry is consulted.
struct PreparedTarget {
    bin: String,
    workdir: PathBuf,
    environment: BTreeMap<String, String>,
    fingerprint: String,
    execution: Arc<GitExecutionManager>,
    availability: Arc<GitAvailabilityCache>,
    telemetry: Arc<dyn GitTelemetry>,
}

impl PreparedTarget {
    fn command(&self, operation: Arc<GitOperation>) -> GitCmd {
        GitCmd::new(self.bin.clone(), self.workdir.clone())
            .with_environment(self.environment.clone())
            .with_operation(operation)
            .with_availability(Arc::clone(&self.availability))
            .with_telemetry(Arc::clone(&self.telemetry))
    }

    /// Admit one operation and bind it to a command.
    ///
    /// Admission is the point where an overloaded Agent answers `busy`; it
    /// happens per real execution, not per duplicate that joins an in-flight
    /// read.
    fn begin(&self, kind: GitOperationKind) -> Result<GitCmd, GitFailure> {
        let operation = self.execution.begin(kind).map_err(GitFailure::from)?;
        Ok(self.command(Arc::new(operation)))
    }

    fn coalescing_key(&self, unit: &str, version: u64, payload: &Value) -> String {
        format!(
            "{}\u{0}{}\u{0}{}\u{0}{}\u{0}{}",
            self.fingerprint,
            self.workdir.to_string_lossy(),
            unit,
            version,
            canonical_json(payload)
        )
    }
}

impl GitAgentExtension {
    pub fn new(
        bin: impl Into<String>,
        resolve_workdir: Arc<dyn WorkdirResolver>,
        session_env: Arc<dyn SessionEnvironment>,
    ) -> Self {
        Self::with_execution(
            bin,
            resolve_workdir,
            session_env,
            GitExecutionManager::new(Default::default()),
        )
    }

    /// Compose with the Agent's configured execution budget (#4456).
    pub fn with_execution(
        bin: impl Into<String>,
        resolve_workdir: Arc<dyn WorkdirResolver>,
        session_env: Arc<dyn SessionEnvironment>,
        execution: Arc<GitExecutionManager>,
    ) -> Self {
        Self {
            bin: bin.into(),
            resolve_workdir,
            repo_locks: Mutex::new(HashMap::new()),
            commit_results: Mutex::new(CommitResults::default()),
            session_env,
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

    /// Report a mutation refusal that is a precondition conflict rather than a
    /// generic error. Only the typed variant is interpreted; messages are
    /// never parsed, so no repository text can reach a label.
    fn record_mutation_failure(&self, failure: &mutate::MutationFailure) {
        if let mutate::MutationFailure::RepositoryChanged(_) = failure {
            self.telemetry
                .mutation_conflict(crate::telemetry::GitReason::RepositoryChanged);
        }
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

    /// The per-repository lock, created on first use and forgotten once no
    /// mutation holds it.
    fn repository_lock(&self, root: &Path) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .repo_locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = locks.get(root).and_then(Weak::upgrade) {
            return existing;
        }
        if locks.len() >= 64 {
            locks.retain(|_, weak| weak.strong_count() > 0);
        }
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        locks.insert(root.to_path_buf(), Arc::downgrade(&lock));
        lock
    }

    fn remembered_commit(&self, key: &(String, String)) -> Option<Value> {
        self.commit_results
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(key)
    }

    fn remember_commit(&self, key: (String, String), value: Value) {
        self.commit_results
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key, value);
    }

    /// Resolve the session's directory and explicit environment once.
    ///
    /// The `Err` case is a failure every operation maps in one place, and it
    /// differs by reason: an unknown Session is not an empty environment, and an
    /// unverifiable binding is not "no overrides" (#4080).
    async fn prepare(&self, session: &str) -> Result<PreparedTarget, GitFailure> {
        let workdir =
            self.resolve_workdir
                .resolve(session)
                .await
                .ok_or_else(|| GitFailure::Unavailable {
                    reason: "session_workdir_unknown".to_string(),
                    message: "Could not resolve this Session's working directory.".to_string(),
                })?;

        let environment = self
            .session_env
            .session_overrides(session, None)
            .await
            .map_err(|error| GitFailure::Unavailable {
                reason: "session_environment_unavailable".to_string(),
                message: format!(
                    "Could not resolve this Session's environment: {}",
                    error.message()
                ),
            })?;
        let fingerprint = environment_fingerprint(&environment);

        Ok(PreparedTarget {
            bin: self.bin.clone(),
            workdir,
            environment,
            fingerprint,
            execution: Arc::clone(&self.execution),
            availability: Arc::clone(&self.availability),
            telemetry: Arc::clone(&self.telemetry),
        })
    }

    /// Run one authorized read, sharing the execution with identical readers.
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
        let value = self
            .reads
            .coalesce(key, move || async move {
                let outcome = match prepared.begin(GitOperationKind::Read) {
                    Ok(cmd) => run(cmd).await,
                    Err(failure) => Err(failure),
                };
                match outcome {
                    Ok(value) => value,
                    Err(failure) => encoded_failure(failure),
                }
            })
            .await;
        Ok(value)
    }

    // ── The operations ───────────────────────────────────────────────────
    //
    // Each returns its typed success value or a typed failure, so `?` reads as
    // what it is and the erased mapping happens once, in the `handle_*` line
    // beneath each one.

    // ── Mutations (#845) ─────────────────────────────────────────────────

    /// The checks and the repository lock every mutation shares.
    ///
    /// The operation is admitted **before** the target is resolved, so the one
    /// absolute deadline includes environment resolution, repository probing
    /// and any wait behind the repository lock (#4456). A deadline reached
    /// before the mutating command runs is reported as a refusal — nothing was
    /// applied.
    async fn mutation_ready(
        &self,
        session: &str,
    ) -> Result<(GitCmd, PathBuf, tokio::sync::OwnedMutexGuard<()>), GitFailure> {
        let operation = self
            .execution
            .begin(GitOperationKind::Mutation)
            .map_err(GitFailure::from)?;
        let prepared = self.prepare(session).await?;
        let cmd = prepared.command(Arc::new(operation));
        let (cmd, root) = ready(cmd).await?;
        let lock = self.repository_lock(&root);
        let guard = lock.lock_owned().await;
        Ok((cmd, root, guard))
    }

    async fn stage_operation(&self, request: StageRequestV1) -> StageResponseV1 {
        let (cmd, root, _guard) = match self.mutation_ready(&request.target.session).await {
            Ok(ready) => ready,
            Err(failure) => return GitMutationResponseV1::from_failure(failure),
        };
        match mutate::stage(&cmd, &root, &request.path, &request.expected_snapshot).await {
            Ok(state) => GitMutationResponseV1::Ok { data: state.into() },
            Err(failure) => {
                self.record_mutation_failure(&failure);
                failure.into_response()
            }
        }
    }

    async fn unstage_operation(&self, request: UnstageRequestV1) -> UnstageResponseV1 {
        let (cmd, root, _guard) = match self.mutation_ready(&request.target.session).await {
            Ok(ready) => ready,
            Err(failure) => return GitMutationResponseV1::from_failure(failure),
        };
        match mutate::unstage(&cmd, &root, &request.path, &request.expected_snapshot).await {
            Ok(state) => GitMutationResponseV1::Ok { data: state.into() },
            Err(failure) => {
                self.record_mutation_failure(&failure);
                failure.into_response()
            }
        }
    }

    /// Create a commit, replaying a repeated `request_id` instead of repeating
    /// the commit.
    ///
    /// A retry refused by admission (`busy`) has not run anything and does not
    /// consume the id: the same id may be submitted again once capacity
    /// returns.
    async fn create_commit_operation(&self, request: CreateCommitRequestV1) -> Value {
        let operation = match self.execution.begin(GitOperationKind::Mutation) {
            Ok(operation) => Arc::new(operation),
            Err(error) => {
                return serde_json::to_value(
                    GitMutationResponseV1::<CreateCommitOkV1>::from_failure(GitFailure::from(
                        error,
                    )),
                )
                .unwrap_or_default()
            }
        };
        let prepared = match self.prepare(&request.target.session).await {
            Ok(prepared) => prepared,
            Err(failure) => {
                return serde_json::to_value(
                    GitMutationResponseV1::<CreateCommitOkV1>::from_failure(failure),
                )
                .unwrap_or_default()
            }
        };
        let cmd = prepared.command(operation);
        let (cmd, root) = match ready(cmd).await {
            Ok(ready) => ready,
            Err(failure) => {
                return serde_json::to_value(
                    GitMutationResponseV1::<CreateCommitOkV1>::from_failure(failure),
                )
                .unwrap_or_default()
            }
        };

        let key = (
            root.to_string_lossy().to_string(),
            request.request_id.clone(),
        );
        if let Some(previous) = self.remembered_commit(&key) {
            return previous;
        }

        let lock = self.repository_lock(&root);
        let _guard = lock.lock_owned().await;

        // The first attempt may have finished between the lookup above and this
        // lock; replaying it here closes that window.
        if let Some(previous) = self.remembered_commit(&key) {
            return previous;
        }

        let outcome =
            mutate::create_commit(&cmd, &root, &request.message, &request.expected_snapshot).await;
        if let Err(failure) = &outcome {
            self.record_mutation_failure(failure);
        }
        // A refusal before Git ran is not an outcome to replay: the caller may
        // legitimately fix its state and retry with the same id. An attempt that
        // reached Git is, because a lost response must not repeat it — except a
        // deadline-truncated attempt, whose outcome is unknown (see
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
            self.remember_commit(key, value.clone());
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

/// The readiness probe every operation shares.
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
        // Rebind the command to the real work tree: from here on the
        // per-worktree read slots are shared by every Session inside this
        // repository, not by each raw cwd string (#4456 review).
        Ok(Some(root)) => Ok((cmd.with_worktree_root(root.clone()), root)),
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
    let parsed = status::parse(&out.stdout)?;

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

/// v2: the patch plus the state it was read from.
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

/// The request-metric identity of one routed command (#4459).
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

#[cfg(test)]
mod tests {
    use super::*;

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
        GitAgentExtension::new("git", Arc::new(NoResolver), Arc::new(NoEnvironment))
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

    #[test]
    fn a_coalescing_key_separates_contexts_and_parameters() {
        let target = |workdir: &str, fingerprint: &str| PreparedTarget {
            bin: "git".to_string(),
            workdir: PathBuf::from(workdir),
            environment: BTreeMap::new(),
            fingerprint: fingerprint.to_string(),
            execution: GitExecutionManager::new(Default::default()),
            availability: Arc::new(GitAvailabilityCache::new()),
            telemetry: Arc::new(NoopTelemetry),
        };
        let payload = serde_json::json!({"session": "s", "path": "a.txt"});
        let first = target("/repo/a", "env-a").coalescing_key("git.diff", 3, &payload);
        assert_eq!(
            first,
            target("/repo/a", "env-a").coalescing_key("git.diff", 3, &payload),
            "identical context and parameters coalesce"
        );
        assert_ne!(
            first,
            target("/repo/b", "env-a").coalescing_key("git.diff", 3, &payload),
            "different worktrees never share"
        );
        assert_ne!(
            first,
            target("/repo/a", "env-b").coalescing_key("git.diff", 3, &payload),
            "different credential/environment scopes never share"
        );
        assert_ne!(
            first,
            target("/repo/a", "env-a").coalescing_key("git.diff", 2, &payload),
            "different contract generations never share"
        );
    }

    /// A resolver that knows no session, so the tests above can build the
    /// extension without tmux.
    struct NoResolver;

    #[async_trait]
    impl WorkdirResolver for NoResolver {
        async fn resolve(&self, _session: &str) -> Option<PathBuf> {
            None
        }
    }

    /// A host environment with no explicit Session overrides and no Agent
    /// values — sufficient for the contract-routing tests above.
    struct NoEnvironment;

    #[async_trait]
    impl SessionEnvironment for NoEnvironment {
        async fn session_overrides(
            &self,
            _session: &str,
            _keys: Option<&[&str]>,
        ) -> Result<BTreeMap<String, String>, nession_common::session_env::SessionEnvironmentError>
        {
            Ok(BTreeMap::new())
        }

        fn agent_variable(&self, _key: &str) -> Option<String> {
            None
        }
    }
}
