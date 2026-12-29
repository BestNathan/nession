//! The Agent-side extension that serves the six `github.*` units.
//!
//! Every request re-resolves the Session's live execution and its Git remotes
//! (#4457). The client accepts only the resolved identity; it never accepts a
//! host, owner, repo or path from the Web. A Sandbox execution is explicitly
//! unavailable: GitHub reads must not use the Agent host's Git or host network
//! when the Session is isolated, and there is no approved in-Sandbox executor
//! yet.

use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use nession_common::extension::AgentExtension;
use nession_common::session_env::SessionEnvironment;
use nession_git::telemetry::{GitOutcome, GitTelemetry, NoopTelemetry};
use nession_git::{
    ExecutionBackend, ExecutionContextResolver, GitCmd, GitExecutionError, GitExecutionManager,
    GitOperationKind, SessionExecution,
};
use nession_protocol::{IdentityError, ProtocolDescriptor};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::protocol::issue_detail::IssueDetailRequestV1;
use crate::protocol::issues::IssuesRequestV1;
use crate::protocol::pull_request_detail::PullRequestDetailRequestV1;
use crate::protocol::pull_requests::PullRequestsRequestV1;
use crate::protocol::repository::{RepositoryOkV1, RepositoryRequestV1, RepositoryStateV1};
use crate::protocol::workflows::WorkflowsRequestV1;
use crate::protocol::{GithubErrorCodeV1, GithubResponseV1, SessionTargetV1};
use crate::runtime::cache::GithubCache;
use crate::runtime::client::{GithubClient, GithubError};
use crate::runtime::credentials::effective_token;
use crate::runtime::remote::{choices, select_remote, GithubRemote, Selection};
use crate::runtime::repository_context::read_repository_context;
use crate::telemetry::{
    outcome_for_error, ApiGuard, GithubOperation, GithubTelemetry, NoopGithubTelemetry,
    RequestGuard,
};

/// Why a resolved execution cannot serve a GitHub read.
///
/// Sandbox is not "unsupported by GitHub"; it is unsupported for *this read*
/// because the Agent cannot execute Git or HTTP inside the isolated execution
/// yet. Saying so explicitly is the contract: there is no host fallback.
fn sandbox_unavailable(execution: &SessionExecution) -> GithubError {
    let execution_id = match execution.backend() {
        ExecutionBackend::Sandbox(sandbox) => sandbox.execution_id.as_str(),
        ExecutionBackend::Native => "",
    };
    GithubError::new(
        GithubErrorCodeV1::ClientUnavailable,
        format!(
            "GitHub reads are unavailable inside Sandbox execution {execution_id}: \
             this Agent has no approved in-Sandbox Git or network executor and will \
             not use host Git or the host network."
        ),
    )
}

/// A Git execution-budget failure, in this provider's vocabulary.
///
/// Overload is an unavailable host; a deadline is a timeout. The message says
/// which Git operation was refused, and never contains repository content.
fn execution_error(error: GitExecutionError) -> GithubError {
    let code = match error {
        GitExecutionError::Overloaded { .. } => GithubErrorCodeV1::ClientUnavailable,
        GitExecutionError::QueueDeadline | GitExecutionError::CommandDeadline { .. } => {
            GithubErrorCodeV1::Timeout
        }
    };
    GithubError::new(code, error.to_string())
}

pub struct GithubAgentExtension {
    bin: String,
    resolve_execution: Arc<dyn ExecutionContextResolver>,
    /// The API origin and HTTP pool. The credential is attached per request
    /// (#4080) — freezing the Agent's process environment here would give
    /// every Session the Agent's identity.
    transport: Arc<GithubClient>,
    /// The Agent's inherited environment, the fallback for a credential a
    /// Session does not override. Explicit Session values arrive in the
    /// resolved execution context (#4457).
    session_env: Arc<dyn SessionEnvironment>,
    /// The Agent-wide Git execution budget shared with the local provider
    /// (#4456). The GitHub context resolves through `GitCmd`, so its children
    /// count against the same bound.
    execution: Arc<GitExecutionManager>,
    cache: GithubCache,
    /// Business/API/cache observations (#4459); no-op unless the Agent
    /// injects its adapter.
    telemetry: Arc<dyn GithubTelemetry>,
    /// Git child observations for the repository-context read this provider
    /// performs through `GitCmd`. Same no-op default.
    git_telemetry: Arc<dyn GitTelemetry>,
}

impl GithubAgentExtension {
    pub fn new(
        bin: impl Into<String>,
        resolve_execution: Arc<dyn ExecutionContextResolver>,
        transport: Arc<GithubClient>,
        session_env: Arc<dyn SessionEnvironment>,
    ) -> Self {
        Self::with_execution(
            bin,
            resolve_execution,
            transport,
            session_env,
            GitExecutionManager::new(Default::default()),
        )
    }

    /// Compose with the Agent's configured execution budget (#4456).
    ///
    /// The local Git provider and this hosting context share one manager, so
    /// the two providers cannot each spawn up to the configured bound.
    pub fn with_execution(
        bin: impl Into<String>,
        resolve_execution: Arc<dyn ExecutionContextResolver>,
        transport: Arc<GithubClient>,
        session_env: Arc<dyn SessionEnvironment>,
        execution: Arc<GitExecutionManager>,
    ) -> Self {
        Self {
            bin: bin.into(),
            resolve_execution,
            transport,
            session_env,
            execution,
            cache: GithubCache::new(),
            telemetry: Arc::new(NoopGithubTelemetry),
            git_telemetry: Arc::new(NoopTelemetry),
        }
    }

    /// Attach the Agent's metric adapters (#4459). Both are optional; without
    /// them the provider behaves exactly as before.
    pub fn with_telemetry(
        mut self,
        git_telemetry: Arc<dyn GitTelemetry>,
        telemetry: Arc<dyn GithubTelemetry>,
    ) -> Self {
        self.execution.set_telemetry(Arc::clone(&git_telemetry));
        self.git_telemetry = git_telemetry;
        self.telemetry = Arc::clone(&telemetry);
        self.cache.set_telemetry(telemetry);
        self
    }

    async fn resolve(&self, target: &SessionTargetV1) -> Result<Resolved, GithubError> {
        let execution = self
            .resolve_execution
            .resolve(&target.session)
            .await
            .map_err(|error| {
                GithubError::new(
                    GithubErrorCodeV1::ClientUnavailable,
                    format!(
                        "this Session's execution could not be verified: {}",
                        error.message()
                    ),
                )
            })?;
        if !execution.backend().is_native() {
            return Err(sandbox_unavailable(&execution));
        }
        // Admission covers the bounded Git-native identity read below (#4456).
        // The HTTP client is not part of this budget. The same manager is
        // shared with the local provider, so one Agent-wide bound holds.
        let operation = self
            .execution
            .begin(GitOperationKind::Read)
            .map_err(execution_error)?;
        let cmd = GitCmd::bind(execution.clone(), self.bin.clone())
            .map_err(|failure| {
                // Native binding is the only branch that reaches here; a refusal
                // is still reported rather than retried another way.
                GithubError::new(
                    GithubErrorCodeV1::ClientUnavailable,
                    format!("this Session's Git execution is unavailable: {failure:?}"),
                )
            })?
            .with_operation(Arc::new(operation))
            .with_telemetry(Arc::clone(&self.git_telemetry));
        let context = read_repository_context(&cmd).await.map_err(|error| {
            error
                .downcast_ref::<GitExecutionError>()
                .cloned()
                .map(execution_error)
                .unwrap_or_else(|| {
                    GithubError::new(
                        GithubErrorCodeV1::ClientUnavailable,
                        "the Session repository could not be read",
                    )
                })
        })?;
        let Some(context) = context else {
            return Err(GithubError::new(
                GithubErrorCodeV1::NotARepository,
                "this Session is not in a Git repository",
            ));
        };
        // The Session's explicit overrides, materialized by the resolver in the
        // same snapshot as the execution. A binding that cannot be verified is
        // never "no overrides": the resolver refuses the context instead.
        let overrides = execution.environment().clone();
        let selection = select_remote(&context, target.remote_name.as_deref());
        let remotes = crate::runtime::remote::discover(&context);
        // Scope precedence precedes alias precedence over the *explicit*
        // Session values; the Agent environment is only the inherited
        // fallback (#4080).
        let client = self
            .transport
            .with_token(effective_token(&overrides, self.session_env.as_ref()));
        Ok(Resolved {
            execution,
            context,
            selection,
            remotes,
            client,
        })
    }

    /// Refuse to publish a result whose execution is no longer current.
    ///
    /// A GitHub read can take up to the HTTP ceiling. The answer was admitted
    /// for one Session instance/Pane/execution; if that execution was replaced
    /// while the fetch ran, the result belongs to a predecessor and must not be
    /// returned for the successor that reuses the Session id (#4457). The cache
    /// is generation-scoped, so a refused result is never served to the new
    /// execution either.
    async fn fence(&self, admitted: &SessionExecution) -> Result<(), GithubError> {
        let current = self
            .resolve_execution
            .resolve(admitted.session_id())
            .await
            .map_err(|error| {
                GithubError::new(
                    GithubErrorCodeV1::ClientUnavailable,
                    format!(
                        "this Session's execution could not be verified: {}",
                        error.message()
                    ),
                )
            })?;
        if current.same_authority(admitted) {
            Ok(())
        } else {
            Err(GithubError::new(
                GithubErrorCodeV1::ClientUnavailable,
                "this Session's execution changed while the request was running; \
                 retry against the current Session",
            ))
        }
    }

    fn response<T: serde::Serialize>(outcome: Result<T, GithubError>) -> Value {
        match outcome {
            Ok(data) => serde_json::to_value(GithubResponseV1::Ok { data }).unwrap_or_else(|_| {
                serde_json::json!({"state":"error","code":"api_error","message":"could not encode the answer"})
            }),
            Err(error) => serde_json::to_value(GithubResponseV1::<Value>::Error {
                code: error.code,
                message: error.message,
                retry_after_seconds: error.retry_after_seconds,
            })
            .unwrap_or_else(|_| {
                serde_json::json!({"state":"error","code":"api_error","message":"could not encode the error"})
            }),
        }
    }

    fn repository_answer(&self, resolved: &Resolved) -> RepositoryOkV1 {
        let context = &resolved.context;
        let branch = context.branch.clone();
        match &resolved.selection {
            Selection::Selected(remote) => RepositoryOkV1 {
                resolution: RepositoryStateV1::Resolved,
                repository: Some(remote.identity.reference(&remote.remote_name)),
                branch,
                choices: choices(&resolved.remotes),
                authenticated: resolved.client.authenticated(),
            },
            Selection::NoRemote => RepositoryOkV1 {
                resolution: RepositoryStateV1::NoRemote,
                repository: None,
                branch,
                choices: Vec::new(),
                authenticated: resolved.client.authenticated(),
            },
            Selection::Ambiguous(remotes) => RepositoryOkV1 {
                resolution: RepositoryStateV1::Ambiguous,
                repository: None,
                branch,
                choices: choices(remotes),
                authenticated: resolved.client.authenticated(),
            },
            Selection::HostNotAllowed(remotes) => RepositoryOkV1 {
                resolution: RepositoryStateV1::HostNotAllowed,
                repository: None,
                branch,
                choices: choices(remotes),
                authenticated: resolved.client.authenticated(),
            },
        }
    }
}

struct Resolved {
    /// The authorized execution this request resolved. The cache key carries
    /// its generation so a cached answer can never cross into a successor
    /// Session/Pane/execution (#4457).
    execution: SessionExecution,
    context: nession_git::RepositoryContext,
    selection: Selection,
    remotes: Vec<GithubRemote>,
    /// The client authenticated for *this* Session's effective credential.
    client: GithubClient,
}

fn decode<T: DeserializeOwned>(payload: Value) -> Result<T, GithubError> {
    serde_json::from_value(payload)
        .map_err(|_| GithubError::new(GithubErrorCodeV1::ApiError, "malformed request"))
}

#[async_trait]
impl AgentExtension for GithubAgentExtension {
    fn name(&self) -> &'static str {
        "github"
    }

    fn descriptors(&self) -> Result<Vec<ProtocolDescriptor>, IdentityError> {
        crate::protocol::descriptors()
    }

    async fn handle_command(&self, command: &str, payload: Value) -> Result<Value> {
        let Some(operation) = GithubOperation::for_wire(command) else {
            return Ok(Self::response::<Value>(Err(GithubError::new(
                GithubErrorCodeV1::ApiError,
                format!("unsupported GitHub operation `{command}`"),
            ))));
        };
        // One measurement point for every arm (#4459): a decode failure is an
        // error, a dropped future is `cancelled`, and a typed failure is
        // `error`. No response is returned before the guard is settled.
        let mut telemetry = RequestGuard::new(Arc::clone(&self.telemetry), operation);
        let response = match command {
            "github.repository" => match decode::<RepositoryRequestV1>(payload) {
                Ok(request) => match self.resolve(&request.target).await {
                    Ok(resolved) => match self.fence(&resolved.execution).await {
                        Ok(()) => Self::response(Ok(self.repository_answer(&resolved))),
                        Err(error) => Self::response::<Value>(Err(error)),
                    },
                    Err(error) => Self::response::<Value>(Err(error)),
                },
                Err(error) => Self::response::<Value>(Err(error)),
            },
            "github.issues" => match decode::<IssuesRequestV1>(payload) {
                Ok(request) => Self::response(self.issues(request).await),
                Err(error) => Self::response::<Value>(Err(error)),
            },
            "github.issue-detail" => match decode::<IssueDetailRequestV1>(payload) {
                Ok(request) => Self::response(self.issue_detail(request).await),
                Err(error) => Self::response::<Value>(Err(error)),
            },
            "github.pull-requests" => match decode::<PullRequestsRequestV1>(payload) {
                Ok(request) => Self::response(self.pull_requests(request).await),
                Err(error) => Self::response::<Value>(Err(error)),
            },
            "github.pull-request-detail" => match decode::<PullRequestDetailRequestV1>(payload) {
                Ok(request) => Self::response(self.pull_request_detail(request).await),
                Err(error) => Self::response::<Value>(Err(error)),
            },
            "github.workflows" => match decode::<WorkflowsRequestV1>(payload) {
                Ok(request) => Self::response(self.workflows(request).await),
                Err(error) => Self::response::<Value>(Err(error)),
            },
            other => Self::response::<Value>(Err(GithubError::new(
                GithubErrorCodeV1::ApiError,
                format!("unsupported GitHub operation `{other}`"),
            ))),
        };
        let outcome = match response.get("state").and_then(Value::as_str) {
            Some("ok") => GitOutcome::Success,
            // The GitHub envelope carries a typed `timeout` code; the Git
            // envelope has no code field, so a Git request deadline remains
            // `error` here and is visible as `timeout` on the child metric.
            Some("error") if response.get("code").and_then(Value::as_str) == Some("timeout") => {
                GitOutcome::Timeout
            }
            _ => GitOutcome::Error,
        };
        telemetry.finish(outcome);
        Ok(response)
    }
}

impl GithubAgentExtension {
    /// Measure one real API call. The guard reports `cancelled` if the future
    /// is dropped, and classifies a typed timeout separately from other
    /// failures.
    async fn api<T, F>(&self, operation: GithubOperation, request: F) -> Result<T, GithubError>
    where
        F: std::future::Future<Output = Result<T, GithubError>>,
    {
        let mut guard = ApiGuard::new(Arc::clone(&self.telemetry), operation);
        let outcome = request.await;
        guard.finish(outcome_for_error(outcome.as_ref().err()));
        outcome
    }
    async fn target(
        &self,
        target: &SessionTargetV1,
    ) -> Result<(Resolved, GithubRemote), GithubError> {
        let resolved = self.resolve(target).await?;
        let remote = match &resolved.selection {
            Selection::Selected(remote) => remote.clone(),
            Selection::NoRemote => {
                return Err(GithubError::new(
                    GithubErrorCodeV1::NoGithubRemote,
                    "this repository has no GitHub remote",
                ))
            }
            Selection::Ambiguous(_) => {
                return Err(GithubError::new(
                    GithubErrorCodeV1::AmbiguousRemote,
                    "the GitHub remote is ambiguous; choose a discovered remote",
                ))
            }
            Selection::HostNotAllowed(_) => {
                return Err(GithubError::new(
                    GithubErrorCodeV1::HostNotAllowed,
                    "the repository host is not approved for GitHub reads",
                ))
            }
        };
        if remote.identity.host != "github.com" {
            return Err(GithubError::new(
                GithubErrorCodeV1::HostNotAllowed,
                "the repository host is not approved for GitHub reads",
            ));
        }
        if !resolved.client.authenticated() {
            return Err(GithubError::new(
                GithubErrorCodeV1::NotAuthenticated,
                "this Session has no GitHub credential",
            ));
        }
        Ok((resolved, remote))
    }

    /// The cache key for one resolved execution and repository identity.
    ///
    /// It carries the execution generation and the repository's context cache
    /// identity, so two Sessions on the same repository — or the same Session
    /// after a Pane/execution change — never share an answer. The credential
    /// contributes only its fingerprint. Refresh and request parameters are
    /// the caller's half of the key.
    fn key(
        &self,
        resolved: &Resolved,
        remote: &GithubRemote,
        branch: Option<&str>,
        op: &str,
        params: &str,
    ) -> String {
        format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            resolved.execution.session_id(),
            resolved.execution.generation(),
            resolved.context.cache_identity(),
            remote.remote_name,
            remote.identity.source_url(),
            branch.unwrap_or(""),
            resolved.client.auth_fingerprint(),
            op,
            params
        )
    }

    async fn issues(
        &self,
        request: IssuesRequestV1,
    ) -> Result<crate::protocol::issues::IssuesOkV1, GithubError> {
        let (resolved, remote) = self.target(&request.target).await?;
        let branch = resolved.context.branch.as_deref();
        let key = self.key(
            &resolved,
            &remote,
            branch,
            "issues",
            &serde_json::json!({"state": request.state, "limit": request.limit, "cursor": request.cursor}).to_string(),
        );
        let value = self
            .cache
            .get_or_fetch(&key, request.refresh.unwrap_or(false), || async {
                let mut data = self
                    .api(
                        GithubOperation::Issues,
                        resolved.client.issues(
                            &remote.identity,
                            request.state,
                            request.limit,
                            request.cursor.as_deref(),
                        ),
                    )
                    .await?;
                data.repository = remote.identity.reference(&remote.remote_name);
                serde_json::to_value(data).map_err(|_| {
                    GithubError::new(
                        GithubErrorCodeV1::MalformedResponse,
                        "could not encode GitHub data",
                    )
                })
            })
            .await?;
        self.fence(&resolved.execution).await?;
        serde_json::from_value(value).map_err(|_| {
            GithubError::new(
                GithubErrorCodeV1::MalformedResponse,
                "could not decode cached GitHub data",
            )
        })
    }

    async fn issue_detail(
        &self,
        request: IssueDetailRequestV1,
    ) -> Result<crate::protocol::issue_detail::IssueDetailOkV1, GithubError> {
        let (resolved, remote) = self.target(&request.target).await?;
        let mut data = self
            .api(
                GithubOperation::IssueDetail,
                resolved
                    .client
                    .issue_detail(&remote.identity, request.number),
            )
            .await?;
        self.fence(&resolved.execution).await?;
        data.repository = remote.identity.reference(&remote.remote_name);
        Ok(data)
    }

    async fn pull_requests(
        &self,
        request: PullRequestsRequestV1,
    ) -> Result<crate::protocol::pull_requests::PullRequestsOkV1, GithubError> {
        let (resolved, remote) = self.target(&request.target).await?;
        let branch = resolved.context.branch.as_deref();
        let key = self.key(
            &resolved,
            &remote,
            branch,
            "pull_requests",
            &serde_json::json!({"state": request.state, "limit": request.limit, "cursor": request.cursor}).to_string(),
        );
        let value = self
            .cache
            .get_or_fetch(&key, request.refresh.unwrap_or(false), || async {
                let mut data = self
                    .api(
                        GithubOperation::PullRequests,
                        resolved.client.pull_requests(
                            &remote.identity,
                            request.state,
                            request.limit,
                            request.cursor.as_deref(),
                            branch,
                        ),
                    )
                    .await?;
                data.repository = remote.identity.reference(&remote.remote_name);
                serde_json::to_value(data).map_err(|_| {
                    GithubError::new(
                        GithubErrorCodeV1::MalformedResponse,
                        "could not encode GitHub data",
                    )
                })
            })
            .await?;
        self.fence(&resolved.execution).await?;
        serde_json::from_value(value).map_err(|_| {
            GithubError::new(
                GithubErrorCodeV1::MalformedResponse,
                "could not decode cached GitHub data",
            )
        })
    }

    async fn pull_request_detail(
        &self,
        request: PullRequestDetailRequestV1,
    ) -> Result<crate::protocol::pull_request_detail::PullRequestDetailOkV1, GithubError> {
        let (resolved, remote) = self.target(&request.target).await?;
        let mut data = self
            .api(
                GithubOperation::PullRequestDetail,
                resolved
                    .client
                    .pull_request_detail(&remote.identity, request.number),
            )
            .await?;
        self.fence(&resolved.execution).await?;
        data.repository = remote.identity.reference(&remote.remote_name);
        Ok(data)
    }

    async fn workflows(
        &self,
        request: WorkflowsRequestV1,
    ) -> Result<crate::protocol::workflows::WorkflowsOkV1, GithubError> {
        let (resolved, remote) = self.target(&request.target).await?;
        let branch = resolved.context.branch.as_deref();
        let key = self.key(
            &resolved,
            &remote,
            branch,
            "workflows",
            &serde_json::json!({"scope": request.scope, "limit": request.limit, "cursor": request.cursor}).to_string(),
        );
        let value = self
            .cache
            .get_or_fetch(&key, request.refresh.unwrap_or(false), || async {
                let mut data = self
                    .api(
                        GithubOperation::Workflows,
                        resolved.client.workflows(
                            &remote.identity,
                            request.scope,
                            request.limit,
                            request.cursor.as_deref(),
                            branch,
                        ),
                    )
                    .await?;
                data.repository = remote.identity.reference(&remote.remote_name);
                serde_json::to_value(data).map_err(|_| {
                    GithubError::new(
                        GithubErrorCodeV1::MalformedResponse,
                        "could not encode GitHub data",
                    )
                })
            })
            .await?;
        self.fence(&resolved.execution).await?;
        serde_json::from_value(value).map_err(|_| {
            GithubError::new(
                GithubErrorCodeV1::MalformedResponse,
                "could not decode cached GitHub data",
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{fake_github, FakeResponse};
    use async_trait::async_trait;
    use nession_common::session_env::SessionEnvironmentError;
    use nession_git::ContextUnavailable;
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    /// A Native execution over a real temporary repository. Each Session gets
    /// its own instance generation, so cache isolation across Sessions is
    /// exercised rather than assumed.
    struct StaticExecution {
        dir: PathBuf,
        environment: Arc<FakeSessionEnvironment>,
    }

    #[async_trait]
    impl ExecutionContextResolver for StaticExecution {
        async fn resolve(
            &self,
            session: &str,
        ) -> Result<nession_git::SessionExecution, ContextUnavailable> {
            let environment = self
                .environment
                .session_overrides(session, None)
                .await
                .map_err(|error| {
                    ContextUnavailable::new(
                        "session_environment_unavailable",
                        format!(
                            "this Session's environment could not be verified: {}",
                            error.message()
                        ),
                    )
                })?;
            Ok(nession_git::SessionExecution::new(
                session,
                format!("instance:{session}"),
                "%1",
                Some(1),
                nession_git::ExecutionBackend::Native,
                &self.dir,
                environment,
                nession_git::ExecutionToolchain {
                    identity: "native-host".to_string(),
                    source: nession_git::ToolchainSource::NativeHost,
                },
            ))
        }
    }

    /// A resolver reporting a verified Sandbox execution for every Session.
    struct SandboxExecutionResolver {
        dir: PathBuf,
    }

    #[async_trait]
    impl ExecutionContextResolver for SandboxExecutionResolver {
        async fn resolve(
            &self,
            session: &str,
        ) -> Result<nession_git::SessionExecution, ContextUnavailable> {
            Ok(nession_git::SessionExecution::new(
                session,
                "instance-1",
                "%1",
                Some(1),
                nession_git::ExecutionBackend::Sandbox(nession_git::SandboxExecution {
                    execution_id: "exec-1".to_string(),
                    backend: "bwrap".to_string(),
                    policy_digest: "sha256:abc".to_string(),
                }),
                &self.dir,
                BTreeMap::new(),
                nession_git::ExecutionToolchain {
                    identity: "sandbox:sha256:abc".to_string(),
                    source: nession_git::ToolchainSource::SandboxComposition,
                },
            ))
        }
    }

    /// A resolver that answers with a fixed sequence, repeating the last
    /// entry. GitHub resolves once for admission and once to fence the answer,
    /// so a two-entry sequence models "the execution changed mid request".
    struct SequenceExecution {
        calls: AtomicUsize,
        contexts: Vec<nession_git::SessionExecution>,
    }

    #[async_trait]
    impl ExecutionContextResolver for SequenceExecution {
        async fn resolve(
            &self,
            _session: &str,
        ) -> Result<nession_git::SessionExecution, ContextUnavailable> {
            let index = self
                .calls
                .fetch_add(1, Ordering::SeqCst)
                .min(self.contexts.len().saturating_sub(1));
            self.contexts
                .get(index)
                .cloned()
                .ok_or_else(|| ContextUnavailable::new("test_empty", "no context"))
        }
    }

    /// A resolver whose instance generation is read from an epoch the test
    /// changes between requests. Both resolutions of one request see the same
    /// epoch, so the fence passes while cache scoping can be exercised.
    struct EpochExecution {
        dir: PathBuf,
        epoch: Arc<AtomicUsize>,
        environment: Arc<FakeSessionEnvironment>,
    }

    #[async_trait]
    impl ExecutionContextResolver for EpochExecution {
        async fn resolve(
            &self,
            session: &str,
        ) -> Result<nession_git::SessionExecution, ContextUnavailable> {
            let epoch = self.epoch.load(Ordering::SeqCst);
            let environment = self
                .environment
                .session_overrides(session, None)
                .await
                .map_err(|error| {
                    ContextUnavailable::new(
                        "session_environment_unavailable",
                        error.message().to_string(),
                    )
                })?;
            Ok(test_execution(
                &self.dir,
                session,
                &format!("instance-{epoch}"),
                environment,
            ))
        }
    }

    /// A resolver that maps Session ids to repositories and carries its own
    /// explicit environment, independently of [`FakeSessionEnvironment`].
    struct MappedExecution {
        sessions: BTreeMap<String, PathBuf>,
        overrides: BTreeMap<String, String>,
    }

    #[async_trait]
    impl ExecutionContextResolver for MappedExecution {
        async fn resolve(
            &self,
            session: &str,
        ) -> Result<nession_git::SessionExecution, ContextUnavailable> {
            let dir = self.sessions.get(session).ok_or_else(|| {
                ContextUnavailable::new("session_workdir_unknown", "no repository for this Session")
            })?;
            Ok(test_execution(
                dir,
                session,
                "instance-1",
                self.overrides.clone(),
            ))
        }
    }

    fn test_execution(
        dir: &Path,
        session: &str,
        instance: &str,
        environment: BTreeMap<String, String>,
    ) -> nession_git::SessionExecution {
        nession_git::SessionExecution::new(
            session,
            instance,
            "%1",
            Some(1),
            nession_git::ExecutionBackend::Native,
            dir,
            environment,
            nession_git::ExecutionToolchain {
                identity: "native-host".to_string(),
                source: nession_git::ToolchainSource::NativeHost,
            },
        )
    }

    /// A fake host environment: an Agent baseline plus per-Session explicit
    /// overrides that a test can change between requests.
    #[derive(Default)]
    struct FakeSessionEnvironment {
        agent: BTreeMap<String, String>,
        sessions: Mutex<BTreeMap<String, BTreeMap<String, String>>>,
        failure: Option<String>,
    }

    impl FakeSessionEnvironment {
        fn with_agent_token(token: &str) -> Self {
            let mut environment = Self::default();
            environment
                .agent
                .insert("GITHUB_TOKEN".to_string(), token.to_string());
            environment
        }

        fn with_session_token(session: &str, key: &str, value: &str) -> Self {
            let environment = Self::default();
            environment.set_session_token(session, key, value);
            environment
        }

        fn set_session_token(&self, session: &str, key: &str, value: &str) {
            self.sessions
                .lock()
                .unwrap()
                .entry(session.to_string())
                .or_default()
                .insert(key.to_string(), value.to_string());
        }

        fn clear_session(&self, session: &str) {
            self.sessions.lock().unwrap().remove(session);
        }

        fn failing(message: &str) -> Self {
            Self {
                failure: Some(message.to_string()),
                ..Self::default()
            }
        }
    }

    #[async_trait]
    impl SessionEnvironment for FakeSessionEnvironment {
        async fn session_overrides(
            &self,
            session: &str,
            keys: Option<&[&str]>,
        ) -> Result<BTreeMap<String, String>, SessionEnvironmentError> {
            if let Some(message) = &self.failure {
                return Err(SessionEnvironmentError::unavailable(message.clone()));
            }
            Ok(self
                .sessions
                .lock()
                .unwrap()
                .get(session)
                .map(|values| {
                    values
                        .iter()
                        .filter(|(key, _)| keys.is_none_or(|keys| keys.contains(&key.as_str())))
                        .map(|(key, value)| (key.clone(), value.clone()))
                        .collect()
                })
                .unwrap_or_default())
        }

        fn agent_variable(&self, key: &str) -> Option<String> {
            self.agent.get(key).cloned()
        }
    }

    fn repository(remote: Option<&str>) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(dir.path())
                .output()
                .unwrap();
            assert!(output.status.success(), "git {args:?}: {output:?}");
        };
        run(&["init", "-q"]);
        run(&["checkout", "-q", "-b", "feature/x"]);
        if let Some(remote) = remote {
            run(&["remote", "add", "origin", remote]);
        }
        dir
    }

    fn extension_with(
        dir: &tempfile::TempDir,
        base: reqwest::Url,
        environment: Arc<FakeSessionEnvironment>,
    ) -> GithubAgentExtension {
        GithubAgentExtension::new(
            "git",
            Arc::new(StaticExecution {
                dir: dir.path().to_path_buf(),
                environment: Arc::clone(&environment),
            }),
            Arc::new(GithubClient::new(base, None)),
            environment,
        )
    }

    fn extension(dir: &tempfile::TempDir, token: Option<&str>) -> GithubAgentExtension {
        let environment = Arc::new(match token {
            Some(token) => FakeSessionEnvironment::with_agent_token(token),
            None => FakeSessionEnvironment::default(),
        });
        extension_with(
            dir,
            reqwest::Url::parse("http://127.0.0.1:9/").unwrap(),
            environment,
        )
    }

    #[tokio::test]
    async fn repository_resolves_from_the_session_live_git_remotes() {
        let dir = repository(Some("git@github.com:acme/repo.git"));
        let response = extension(&dir, None)
            .handle_command("github.repository", json!({"session": "a1:dev"}))
            .await
            .unwrap();
        assert_eq!(response["state"], "ok");
        assert_eq!(response["resolution"], "resolved");
        assert_eq!(response["repository"]["owner"], "acme");
        assert_eq!(response["repository"]["repo"], "repo");
        assert_eq!(response["repository"]["remote_name"], "origin");
        assert_eq!(response["branch"], "feature/x");
        assert_eq!(response["authenticated"], false);
    }

    #[tokio::test]
    async fn a_repository_without_a_github_remote_is_an_ok_no_remote_answer() {
        let dir = repository(None);
        let response = extension(&dir, None)
            .handle_command("github.repository", json!({"session": "a1:dev"}))
            .await
            .unwrap();
        assert_eq!(response["state"], "ok");
        assert_eq!(response["resolution"], "no_remote");
        assert_eq!(response["choices"].as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn an_api_read_without_a_credential_is_not_authenticated_and_makes_no_request() {
        let dir = repository(Some("https://github.com/acme/repo.git"));
        let response = extension(&dir, None)
            .handle_command("github.issues", json!({"session": "a1:dev"}))
            .await
            .unwrap();
        assert_eq!(response["state"], "error");
        assert_eq!(response["code"], "not_authenticated");
    }

    #[tokio::test]
    async fn a_client_supplied_repository_is_ignored_and_never_reaches_the_request() {
        let dir = repository(Some("https://github.com/acme/repo.git"));
        let response = extension(&dir, None)
            .handle_command(
                "github.repository",
                json!({"session": "a1:dev", "owner": "evil", "repo": "other", "host": "evil.example"}),
            )
            .await
            .unwrap();
        assert_eq!(response["repository"]["owner"], "acme");
        assert_eq!(response["repository"]["repo"], "repo");
    }

    #[tokio::test]
    async fn issue_and_detail_responses_canonicalize_to_pure_work_refs() {
        use nession_protocol::contracts::work::v1::{canonicalize_work_ref, WorkRefKind};

        let server = fake_github(vec![
            FakeResponse::json(
                200,
                json!([{
                    "number": 2541,
                    "title": "Work V1",
                    "state": "open",
                    "user": { "login": "nathan" },
                    "labels": [{ "name": "requirement", "color": "0e8a16" }],
                    "assignees": [],
                    "created_at": "2026-12-29T09:00:00Z",
                    "updated_at": "2026-12-29T10:00:00Z",
                    "html_url": "https://github.com/acme/repo/issues/2541"
                }]),
            ),
            FakeResponse::json(
                200,
                json!({
                    "number": 2541,
                    "title": "Work V1",
                    "state": "open",
                    "user": { "login": "nathan" },
                    "labels": [{ "name": "requirement", "color": "0e8a16" }],
                    "assignees": [],
                    "created_at": "2026-12-29T09:00:00Z",
                    "updated_at": "2026-12-29T10:00:00Z",
                    "html_url": "https://github.com/acme/repo/issues/2541",
                    "body": "Pure reference body."
                }),
            ),
            FakeResponse::json(404, json!({ "message": "Not Found" })),
        ])
        .await;
        let dir = repository(Some("https://github.com/acme/repo.git"));
        let environment = Arc::new(FakeSessionEnvironment::with_session_token(
            "a1:dev",
            "GITHUB_TOKEN",
            "session-token",
        ));
        let ext = extension_with(&dir, server.base.clone(), environment);

        let list = ext
            .handle_command(
                "github.issues",
                json!({"session": "a1:dev", "owner": "evil", "repo": "spoofed"}),
            )
            .await
            .unwrap();
        assert_eq!(list["state"], "ok", "{list}");
        let raw_key = format!(
            "{}/{}/{}#{}",
            list["repository"]["host"].as_str().unwrap(),
            list["repository"]["owner"].as_str().unwrap(),
            list["repository"]["repo"].as_str().unwrap(),
            list["issues"][0]["number"].as_u64().unwrap(),
        );
        let work_ref = canonicalize_work_ref(WorkRefKind::GithubIssue, &raw_key).unwrap();
        assert_eq!(
            work_ref.canonical_string(),
            "github_issue:github.com/acme/repo#2541"
        );

        let detail = ext
            .handle_command(
                "github.issue-detail",
                json!({"session": "a1:dev", "number": 2541}),
            )
            .await
            .unwrap();
        assert_eq!(detail["state"], "ok", "{detail}");
        assert_eq!(detail["issue"]["body"], "Pure reference body.");

        let missing = ext
            .handle_command(
                "github.issue-detail",
                json!({"session": "a1:dev", "number": 9999}),
            )
            .await
            .unwrap();
        assert_eq!(missing["state"], "error");
        assert_eq!(missing["code"], "not_found");
    }

    #[tokio::test]
    async fn a_malformed_request_is_a_typed_error_not_a_panic() {
        let dir = repository(None);
        let response = extension(&dir, None)
            .handle_command("github.issues", json!({}))
            .await
            .unwrap();
        assert_eq!(response["state"], "error");
        assert_eq!(response["code"], "api_error");
    }

    #[test]
    fn the_extension_declares_all_six_units() {
        let dir = repository(None);
        let descriptors = extension(&dir, None).descriptors().expect("descriptors");
        assert_eq!(descriptors.len(), 6);
        assert!(descriptors
            .iter()
            .all(|descriptor| descriptor.owner == "nession-github"));
    }

    /// #4459: every advertised wire has a bounded operation label, matching the
    /// Git provider's guard. Without this, a seventh unit would be advertised
    /// and routed but refused before dispatch and would never be counted.
    #[test]
    fn every_advertised_type_has_a_telemetry_operation() {
        let dir = repository(None);
        let descriptors = extension(&dir, None).descriptors().expect("descriptors");
        let wires: Vec<String> = descriptors
            .into_iter()
            .flat_map(|descriptor| descriptor.contracts.into_iter().flat_map(|c| c.wire))
            .collect();
        assert!(!wires.is_empty());
        for wire in wires {
            assert!(
                GithubOperation::for_wire(&wire).is_some(),
                "`{wire}` has no operation label"
            );
        }
        assert!(GithubOperation::for_wire("github.nonexistent").is_none());
    }

    // ── Session-first credential resolution (#4080) ─────────────────────────

    fn authorization(requests: &[String]) -> Vec<String> {
        requests
            .iter()
            .filter_map(|request| {
                request
                    .lines()
                    .find(|line| line.to_ascii_lowercase().starts_with("authorization:"))
                    .map(str::to_string)
            })
            .collect()
    }

    /// SC-01: a Session credential performs the read with no Agent token, and
    /// the request actually carries that Session's credential.
    #[tokio::test]
    async fn a_session_credential_performs_the_read_without_an_agent_token() {
        let server = fake_github(vec![FakeResponse::json(200, json!([]))]).await;
        let dir = repository(Some("https://github.com/acme/repo.git"));
        let environment = Arc::new(FakeSessionEnvironment::with_session_token(
            "a1:dev",
            "GITHUB_TOKEN",
            "session-token",
        ));
        let response = extension_with(&dir, server.base.clone(), environment)
            .handle_command("github.issues", json!({"session": "a1:dev"}))
            .await
            .unwrap();
        assert_eq!(response["state"], "ok", "{response}");
        let requests = server.recorded();
        assert_eq!(requests.len(), 1, "one authenticated read: {requests:?}");
        assert_eq!(
            authorization(&requests),
            vec!["authorization: Bearer session-token".to_string()]
        );
    }

    /// SC-02: scope precedence precedes alias precedence. The Session's
    /// `GH_TOKEN` must outrank an Agent `GITHUB_TOKEN` the Session inherited.
    #[tokio::test]
    async fn a_session_alias_outranks_an_inherited_agent_primary() {
        let server = fake_github(vec![FakeResponse::json(200, json!([]))]).await;
        let dir = repository(Some("https://github.com/acme/repo.git"));
        let environment = Arc::new(FakeSessionEnvironment::with_agent_token("agent-primary"));
        environment.set_session_token("a1:dev", "GH_TOKEN", "session-secondary");
        let response = extension_with(&dir, server.base.clone(), environment)
            .handle_command("github.issues", json!({"session": "a1:dev"}))
            .await
            .unwrap();
        assert_eq!(response["state"], "ok", "{response}");
        assert_eq!(
            authorization(&server.recorded()),
            vec!["authorization: Bearer session-secondary".to_string()]
        );
    }

    /// SC-02: within the Session scope the primary alias still wins.
    #[tokio::test]
    async fn a_session_primary_outranks_a_session_alias() {
        let server = fake_github(vec![FakeResponse::json(200, json!([]))]).await;
        let dir = repository(Some("https://github.com/acme/repo.git"));
        let environment = Arc::new(FakeSessionEnvironment::default());
        environment.set_session_token("a1:dev", "GITHUB_TOKEN", "session-primary");
        environment.set_session_token("a1:dev", "GH_TOKEN", "session-secondary");
        extension_with(&dir, server.base.clone(), environment)
            .handle_command("github.issues", json!({"session": "a1:dev"}))
            .await
            .unwrap();
        assert_eq!(
            authorization(&server.recorded()),
            vec!["authorization: Bearer session-primary".to_string()]
        );
    }

    /// SC-02: with no Session override the Agent's own credentials still work.
    #[tokio::test]
    async fn agent_credentials_remain_usable_without_a_session_override() {
        let server = fake_github(vec![FakeResponse::json(200, json!([]))]).await;
        let dir = repository(Some("https://github.com/acme/repo.git"));
        let environment = Arc::new(FakeSessionEnvironment::with_agent_token("agent-primary"));
        let response = extension_with(&dir, server.base.clone(), environment)
            .handle_command("github.issues", json!({"session": "a1:dev"}))
            .await
            .unwrap();
        assert_eq!(response["state"], "ok", "{response}");
        assert_eq!(
            authorization(&server.recorded()),
            vec!["authorization: Bearer agent-primary".to_string()]
        );
    }

    /// SC-02: two Sessions with different overrides never share an
    /// authenticated identity — not in the request and not through the cache.
    #[tokio::test]
    async fn concurrent_sessions_do_not_share_authenticated_identity_or_data() {
        let server = fake_github(vec![
            FakeResponse::json(
                200,
                json!([{
                    "number": 11,
                    "title": "one",
                    "state": "open",
                    "updated_at": "2026-01-01T00:00:00Z",
                    "created_at": "2026-01-01T00:00:00Z",
                    "html_url": "https://github.com/acme/repo/issues/11"
                }]),
            ),
            FakeResponse::json(
                200,
                json!([{
                    "number": 22,
                    "title": "two",
                    "state": "open",
                    "updated_at": "2026-01-01T00:00:00Z",
                    "created_at": "2026-01-01T00:00:00Z",
                    "html_url": "https://github.com/acme/repo/issues/22"
                }]),
            ),
        ])
        .await;
        let dir = repository(Some("https://github.com/acme/repo.git"));
        let environment = Arc::new(FakeSessionEnvironment::default());
        environment.set_session_token("a1:one", "GITHUB_TOKEN", "token-one");
        environment.set_session_token("a1:two", "GITHUB_TOKEN", "token-two");
        let extension = extension_with(&dir, server.base.clone(), environment);

        let first = extension
            .handle_command("github.issues", json!({"session": "a1:one"}))
            .await
            .unwrap();
        let second = extension
            .handle_command("github.issues", json!({"session": "a1:two"}))
            .await
            .unwrap();

        assert_eq!(first["issues"][0]["number"], 11, "{first}");
        assert_eq!(second["issues"][0]["number"], 22, "{second}");
        let requests = server.recorded();
        assert_eq!(
            requests.len(),
            2,
            "each identity is fetched once: {requests:?}"
        );
        let authorizations = authorization(&requests);
        assert!(authorizations.contains(&"authorization: Bearer token-one".to_string()));
        assert!(authorizations.contains(&"authorization: Bearer token-two".to_string()));
    }

    /// SC-04: a binding update changes the credential of *subsequent*
    /// requests; removing the override restores the Agent fallback.
    #[tokio::test]
    async fn an_applied_binding_update_is_used_by_the_next_request() {
        let server = fake_github(vec![
            FakeResponse::json(200, json!([])),
            FakeResponse::json(200, json!([])),
        ])
        .await;
        let dir = repository(Some("https://github.com/acme/repo.git"));
        let environment = Arc::new(FakeSessionEnvironment::with_agent_token("agent-primary"));
        let extension = extension_with(&dir, server.base.clone(), Arc::clone(&environment));

        environment.set_session_token("a1:dev", "GITHUB_TOKEN", "bound-token");
        extension
            .handle_command("github.issues", json!({"session": "a1:dev"}))
            .await
            .unwrap();

        environment.clear_session("a1:dev");
        extension
            .handle_command("github.issues", json!({"session": "a1:dev"}))
            .await
            .unwrap();

        assert_eq!(
            authorization(&server.recorded()),
            vec![
                "authorization: Bearer bound-token".to_string(),
                "authorization: Bearer agent-primary".to_string(),
            ]
        );
    }

    /// SC-04: an unverifiable Session environment is an explicit failure —
    /// never a silent fallback to the Agent's credential, and never a place a
    /// credential value can appear.
    #[tokio::test]
    async fn an_unverifiable_session_environment_is_an_explicit_error() {
        let dir = repository(Some("https://github.com/acme/repo.git"));
        let environment = Arc::new(FakeSessionEnvironment::failing(
            "cannot parse the durable binding record for session a1:dev",
        ));
        let response = extension_with(
            &dir,
            reqwest::Url::parse("http://127.0.0.1:9/").unwrap(),
            environment,
        )
        .handle_command("github.issues", json!({"session": "a1:dev"}))
        .await
        .unwrap();
        assert_eq!(response["state"], "error");
        assert_eq!(response["code"], "client_unavailable");
        assert!(
            response["message"]
                .as_str()
                .unwrap()
                .contains("could not be verified"),
            "{response}"
        );
        assert!(
            !serde_json::to_string(&response).unwrap().contains("token"),
            "an environment error must not expose a value: {response}"
        );
    }

    /// SC-04: an explicitly bound empty credential decides the answer. It is
    /// not authenticated and does not silently fall through to the Agent.
    #[tokio::test]
    async fn an_explicitly_empty_session_credential_does_not_fall_back() {
        let dir = repository(Some("https://github.com/acme/repo.git"));
        let environment = Arc::new(FakeSessionEnvironment::with_agent_token("agent-primary"));
        environment.set_session_token("a1:dev", "GH_TOKEN", "");
        let response = extension_with(
            &dir,
            reqwest::Url::parse("http://127.0.0.1:9/").unwrap(),
            environment,
        )
        .handle_command("github.issues", json!({"session": "a1:dev"}))
        .await
        .unwrap();
        assert_eq!(response["state"], "error");
        assert_eq!(response["code"], "not_authenticated");
    }

    /// SC-01/SC-02: the local repository answer reports the Session's
    /// effective authentication, not the Agent's process environment.
    #[tokio::test]
    async fn repository_authentication_reflects_the_session_credential() {
        let dir = repository(Some("https://github.com/acme/repo.git"));
        let bound = Arc::new(FakeSessionEnvironment::with_session_token(
            "a1:dev",
            "GITHUB_TOKEN",
            "session-token",
        ));
        let authenticated = extension_with(
            &dir,
            reqwest::Url::parse("http://127.0.0.1:9/").unwrap(),
            bound,
        )
        .handle_command("github.repository", json!({"session": "a1:dev"}))
        .await
        .unwrap();
        assert_eq!(authenticated["authenticated"], true, "{authenticated}");

        let unbound = extension(&dir, None)
            .handle_command("github.repository", json!({"session": "a1:dev"}))
            .await
            .unwrap();
        assert_eq!(unbound["authenticated"], false, "{unbound}");
    }

    /// SC-03: a Sandbox execution has no approved Git/network executor. GitHub
    /// reads must answer an explicit unavailable state — never host Git and
    /// never the host network.
    #[tokio::test]
    async fn a_sandbox_execution_is_explicitly_unavailable_without_host_fallback() {
        let server = fake_github(vec![FakeResponse::json(200, json!([]))]).await;
        let dir = repository(Some("https://github.com/acme/repo.git"));
        let extension = GithubAgentExtension::new(
            "git",
            Arc::new(SandboxExecutionResolver {
                dir: dir.path().to_path_buf(),
            }),
            Arc::new(GithubClient::new(server.base.clone(), None)),
            Arc::new(FakeSessionEnvironment::with_agent_token("agent-token")),
        );
        for operation in ["github.repository", "github.issues"] {
            let response = extension
                .handle_command(operation, json!({"session": "a1:dev"}))
                .await
                .unwrap();
            assert_eq!(response["state"], "error", "{operation}: {response}");
            assert_eq!(response["code"], "client_unavailable", "{operation}");
            let message = response["message"].as_str().unwrap();
            assert!(message.contains("Sandbox execution exec-1"), "{message}");
            assert!(message.contains("will not use host Git"), "{message}");
        }
        assert!(
            server.recorded().is_empty(),
            "no request may fall back to the host network: {:?}",
            server.recorded()
        );
    }

    /// SC-03: the cache identity follows the resolved execution. Two Sessions
    /// (or two executions of one Session) on the same repository and the same
    /// credential do not share an answer; a repeat within one execution is a
    /// cache hit.
    #[tokio::test]
    async fn cache_identity_follows_the_execution_not_just_the_repository() {
        let server = fake_github(vec![
            FakeResponse::json(
                200,
                json!([{
                    "number": 11,
                    "title": "one",
                    "state": "open",
                    "updated_at": "2026-01-01T00:00:00Z",
                    "created_at": "2026-01-01T00:00:00Z",
                    "html_url": "https://github.com/acme/repo/issues/11"
                }]),
            ),
            FakeResponse::json(
                200,
                json!([{
                    "number": 22,
                    "title": "two",
                    "state": "open",
                    "updated_at": "2026-01-01T00:00:00Z",
                    "created_at": "2026-01-01T00:00:00Z",
                    "html_url": "https://github.com/acme/repo/issues/22"
                }]),
            ),
        ])
        .await;
        let dir = repository(Some("https://github.com/acme/repo.git"));
        let environment = Arc::new(FakeSessionEnvironment::with_agent_token("shared-token"));
        let extension = extension_with(&dir, server.base.clone(), environment);

        let first = extension
            .handle_command("github.issues", json!({"session": "a1:one"}))
            .await
            .unwrap();
        let second = extension
            .handle_command("github.issues", json!({"session": "a1:two"}))
            .await
            .unwrap();
        assert_eq!(first["issues"][0]["number"], 11, "{first}");
        assert_eq!(second["issues"][0]["number"], 22, "{second}");
        assert_eq!(
            server.recorded().len(),
            2,
            "distinct executions must not share a cached answer"
        );

        let repeated = extension
            .handle_command("github.issues", json!({"session": "a1:one"}))
            .await
            .unwrap();
        assert_eq!(repeated["issues"][0]["number"], 11, "{repeated}");
        assert_eq!(
            server.recorded().len(),
            2,
            "the same execution and parameters are a cache hit"
        );
    }

    /// SC-03: a credential embedded in a remote URL is recognised, stripped and
    /// never emitted in the response or diagnostics.
    #[tokio::test]
    async fn credential_bearing_remote_never_reaches_the_response() {
        let dir = repository(Some("https://user:secret-token@github.com/acme/repo.git"));
        let response = extension(&dir, None)
            .handle_command("github.repository", json!({"session": "a1:dev"}))
            .await
            .unwrap();
        assert_eq!(response["state"], "ok", "{response}");
        assert_eq!(response["repository"]["owner"], "acme");
        assert_eq!(
            response["repository"]["source_url"],
            "https://github.com/acme/repo"
        );
        let serialized = serde_json::to_string(&response).unwrap();
        assert!(!serialized.contains("secret-token"), "{serialized}");
        assert!(!serialized.contains("user:"), "{serialized}");
    }

    /// SC-03/#4457: a GitHub read admitted for one execution must not publish
    /// after the Session/Pane/execution changed while the fetch ran. The fence
    /// runs after the network read, so the fetch itself is expected.
    #[tokio::test]
    async fn a_read_whose_execution_changed_before_publishing_is_refused() {
        let server = fake_github(vec![FakeResponse::json(200, json!([]))]).await;
        let dir = repository(Some("https://github.com/acme/repo.git"));
        let environment = Arc::new(FakeSessionEnvironment::with_agent_token("token"));
        let resolver = Arc::new(SequenceExecution {
            calls: AtomicUsize::new(0),
            contexts: vec![
                test_execution(dir.path(), "a1:dev", "instance-1", BTreeMap::new()),
                test_execution(dir.path(), "a1:dev", "instance-2", BTreeMap::new()),
            ],
        });
        let extension = GithubAgentExtension::new(
            "git",
            resolver,
            Arc::new(GithubClient::new(server.base.clone(), None)),
            environment,
        );
        let response = extension
            .handle_command("github.issues", json!({"session": "a1:dev"}))
            .await
            .unwrap();
        assert_eq!(response["state"], "error", "{response}");
        assert_eq!(response["code"], "client_unavailable", "{response}");
        assert!(
            response["message"]
                .as_str()
                .unwrap()
                .contains("execution changed"),
            "{response}"
        );
        assert_eq!(
            server.recorded().len(),
            1,
            "the fence must run after the fetch, not replace it"
        );
    }

    /// SC-03: the cache is scoped to the execution generation, not only the
    /// Session id. A new generation for the same Session misses the old answer.
    #[tokio::test]
    async fn cache_identity_follows_the_generation_within_one_session() {
        let server = fake_github(vec![
            FakeResponse::json(
                200,
                json!([{
                    "number": 11,
                    "title": "one",
                    "state": "open",
                    "updated_at": "2026-01-01T00:00:00Z",
                    "created_at": "2026-01-01T00:00:00Z",
                    "html_url": "https://github.com/acme/repo/issues/11"
                }]),
            ),
            FakeResponse::json(
                200,
                json!([{
                    "number": 22,
                    "title": "two",
                    "state": "open",
                    "updated_at": "2026-01-01T00:00:00Z",
                    "created_at": "2026-01-01T00:00:00Z",
                    "html_url": "https://github.com/acme/repo/issues/22"
                }]),
            ),
        ])
        .await;
        let dir = repository(Some("https://github.com/acme/repo.git"));
        let environment = Arc::new(FakeSessionEnvironment::with_agent_token("token"));
        let epoch = Arc::new(AtomicUsize::new(0));
        let extension = GithubAgentExtension::new(
            "git",
            Arc::new(EpochExecution {
                dir: dir.path().to_path_buf(),
                epoch: Arc::clone(&epoch),
                environment: Arc::clone(&environment),
            }),
            Arc::new(GithubClient::new(server.base.clone(), None)),
            environment,
        );

        let first = extension
            .handle_command("github.issues", json!({"session": "a1:dev"}))
            .await
            .unwrap();
        assert_eq!(first["issues"][0]["number"], 11, "{first}");

        epoch.store(1, Ordering::SeqCst);
        let second = extension
            .handle_command("github.issues", json!({"session": "a1:dev"}))
            .await
            .unwrap();
        assert_eq!(second["issues"][0]["number"], 22, "{second}");
        assert_eq!(
            server.recorded().len(),
            2,
            "a new generation for the same Session must miss the cache"
        );

        let repeated = extension
            .handle_command("github.issues", json!({"session": "a1:dev"}))
            .await
            .unwrap();
        assert_eq!(repeated["issues"][0]["number"], 22, "{repeated}");
        assert_eq!(
            server.recorded().len(),
            2,
            "the same generation and parameters are a cache hit"
        );
    }

    /// SC-03: the resolved execution's materialized environment is the
    /// credential authority; the provider must not re-read the binding through
    /// a second path that can disagree with the authorized context.
    #[tokio::test]
    async fn the_resolved_environment_is_the_credential_authority() {
        let server = fake_github(vec![FakeResponse::json(200, json!([]))]).await;
        let dir = repository(Some("https://github.com/acme/repo.git"));
        let environment = Arc::new(FakeSessionEnvironment::default());
        environment.set_session_token("a1:dev", "GITHUB_TOKEN", "binding-token");
        let extension = GithubAgentExtension::new(
            "git",
            Arc::new(MappedExecution {
                sessions: BTreeMap::from([("a1:dev".to_string(), dir.path().to_path_buf())]),
                overrides: BTreeMap::from([(
                    "GITHUB_TOKEN".to_string(),
                    "resolver-token".to_string(),
                )]),
            }),
            Arc::new(GithubClient::new(server.base.clone(), None)),
            environment,
        );
        let response = extension
            .handle_command("github.issues", json!({"session": "a1:dev"}))
            .await
            .unwrap();
        assert_eq!(response["state"], "ok", "{response}");
        assert_eq!(
            authorization(&server.recorded()),
            vec!["authorization: Bearer resolver-token".to_string()],
            "the context's environment must win; a second binding read must not"
        );
    }

    /// SC-03: the repository context follows the resolved execution. Two
    /// Sessions mapped to different repositories answer different identities.
    #[tokio::test]
    async fn different_executions_resolve_different_repositories() {
        let first = repository(Some("https://github.com/one/repo.git"));
        let second = repository(Some("https://github.com/two/repo.git"));
        let environment = Arc::new(FakeSessionEnvironment::default());
        let extension = GithubAgentExtension::new(
            "git",
            Arc::new(MappedExecution {
                sessions: BTreeMap::from([
                    ("a1:one".to_string(), first.path().to_path_buf()),
                    ("a1:two".to_string(), second.path().to_path_buf()),
                ]),
                overrides: BTreeMap::new(),
            }),
            Arc::new(GithubClient::new(
                reqwest::Url::parse("http://127.0.0.1:9/").unwrap(),
                None,
            )),
            environment,
        );
        let one = extension
            .handle_command("github.repository", json!({"session": "a1:one"}))
            .await
            .unwrap();
        let two = extension
            .handle_command("github.repository", json!({"session": "a1:two"}))
            .await
            .unwrap();
        assert_eq!(one["repository"]["owner"], "one", "{one}");
        assert_eq!(two["repository"]["owner"], "two", "{two}");
    }
}
