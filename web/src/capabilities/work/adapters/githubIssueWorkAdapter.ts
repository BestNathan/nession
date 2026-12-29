import {
  formatWorkRef,
  formatWorkRefShortLabel,
  githubIssueExternalUrl,
  makeGithubIssueKey,
  parseGithubIssueKey,
  type WorkRef,
} from '../model/workRef';
import type {
  WorkAdapterContext,
  WorkGithubRepositoryResponse,
  WorkGithubStateFilter,
  WorkGithubTransport,
  WorkItemSummary,
  WorkRepositoryContext,
  WorkSourceAdapter,
  WorkSourceDetailResult,
  WorkSourceError,
  WorkSourceListResult,
} from '../model/types';

function toRepositoryContext(
  repo: NonNullable<WorkGithubRepositoryResponse['repository']>,
  branch?: string | null,
  choices?: WorkGithubRepositoryResponse['choices'],
): WorkRepositoryContext {
  return {
    host: repo.host.toLowerCase(),
    owner: repo.owner.toLowerCase(),
    repo: repo.repo.toLowerCase(),
    remoteName: repo.remote_name,
    sourceUrl: repo.source_url,
    branch: branch ?? null,
    choices: (choices ?? []).map((choice) => ({
      remoteName: choice.remote_name,
      host: choice.host.toLowerCase(),
      owner: choice.owner.toLowerCase(),
      repo: choice.repo.toLowerCase(),
    })),
  };
}

const ERROR_LABELS: Record<string, string> = {
  no_github_remote: 'NoGithubRemote',
  not_a_repository: 'NotARepository',
  ambiguous_remote: 'AmbiguousRemote',
  host_not_allowed: 'HostNotAllowed',
  not_authenticated: 'NotAuthenticated',
  access_denied: 'AccessDenied',
  not_found: 'NotFound',
  rate_limited: 'RateLimited',
  network_unavailable: 'NetworkUnavailable',
  timeout: 'Timeout',
  cross_repo: 'CrossRepo',
};

function repoErrorLabel(code: string | undefined): string {
  if (!code) {
    return 'Unavailable';
  }
  return ERROR_LABELS[code] ?? code;
}

function sessionTarget(
  ctx: WorkAdapterContext,
): { agent_id: string; session: string; remote_name?: string } | null {
  const agentId = ctx.agentId ?? ctx.session?.agent_id;
  const session = ctx.session?.session_id;
  if (!agentId || !session) {
    return null;
  }
  return ctx.remoteName
    ? { agent_id: agentId, session, remote_name: ctx.remoteName }
    : { agent_id: agentId, session };
}

function formatIsoShort(value: string): string {
  return value.length >= 16 ? value.slice(0, 16).replace('T', ' ') : value;
}

function unresolvedRepoError(repoRes: WorkGithubRepositoryResponse): WorkSourceError {
  if (repoRes.state === 'error') {
    return {
      code: repoRes.code ?? 'unavailable',
      message: repoRes.message ?? repoErrorLabel(repoRes.code),
      retryAfterSeconds: repoRes.retry_after_seconds ?? null,
    };
  }
  if (repoRes.resolution === 'ambiguous') {
    return {
      code: 'ambiguous_remote',
      message: 'Multiple GitHub remotes found. Choose a discovered remote.',
    };
  }
  if (repoRes.resolution === 'unsupported_host' || repoRes.resolution === 'host_not_allowed') {
    return {
      code: 'host_not_allowed',
      message: 'The Git remote host is not allowed for GitHub reads.',
    };
  }
  if (repoRes.resolution === 'not_a_repository') {
    return {
      code: 'not_a_repository',
      message: 'NotARepository: the active Session is not inside a Git repository.',
    };
  }
  return {
    code: 'no_github_remote',
    message: 'NoGithubRemote: the active Session repository has no GitHub remote.',
  };
}

function mapIssueSummaries(
  resolvedRepo: WorkRepositoryContext,
  issues: NonNullable<import('../model/types').WorkGithubIssuesResponse['issues']>,
): WorkItemSummary[] {
  return issues.map((issue) => ({
    ref: {
      work_ref_kind: 'github_issue',
      work_ref_key: makeGithubIssueKey(
        resolvedRepo.host,
        resolvedRepo.owner,
        resolvedRepo.repo,
        issue.number,
      ),
    },
    title: issue.title,
    status: issue.state,
    labels: issue.labels.map((label) => label.name),
    author: issue.author.login,
    updatedAt: formatIsoShort(issue.updated_at),
    externalUrl: issue.url,
  }));
}

async function listGithubIssues(
  transport: WorkGithubTransport,
  ctx: WorkAdapterContext,
): Promise<WorkSourceListResult> {
  const target = sessionTarget(ctx);
  if (!target) {
    return {
      kind: 'error',
      error: {
        code: 'no_github_remote',
        message: 'Select an Agent-backed Session to load issues from its live Git remote.',
      },
    };
  }
  try {
    const repoRes = await transport.repository(target);
    if (repoRes.state === 'error' || !repoRes.repository) {
      return { kind: 'error', error: unresolvedRepoError(repoRes) };
    }
    const repository = toRepositoryContext(repoRes.repository, repoRes.branch, repoRes.choices);
    const state: WorkGithubStateFilter =
      ctx.statusFilter === 'closed' || ctx.statusFilter === 'all' ? ctx.statusFilter : 'open';
    const issuesRes = await transport.issues({
      ...target,
      remote_name: repository.remoteName,
      state,
      limit: 30,
      refresh: ctx.refresh ?? false,
    });
    if (issuesRes.state === 'error' || !issuesRes.issues) {
      return {
        kind: 'error',
        repository,
        error: {
          code: issuesRes.code ?? 'unavailable',
          message: issuesRes.message ?? repoErrorLabel(issuesRes.code),
          retryAfterSeconds: issuesRes.retry_after_seconds ?? null,
        },
      };
    }
    const resolvedRepo = issuesRes.repository
      ? {
          ...repository,
          ...toRepositoryContext(issuesRes.repository, repository.branch, repoRes.choices),
        }
      : repository;
    return {
      kind: 'ok',
      repository: resolvedRepo,
      hasMore: issuesRes.has_more ?? false,
      nextCursor: issuesRes.next_cursor ?? null,
      items: mapIssueSummaries(resolvedRepo, issuesRes.issues),
    };
  } catch (failure) {
    return {
      kind: 'error',
      error: {
        code: 'network_unavailable',
        message: failure instanceof Error ? failure.message : 'GitHub issues could not be reached.',
      },
    };
  }
}

async function getGithubIssueDetail(
  transport: WorkGithubTransport,
  ref: WorkRef,
  ctx: WorkAdapterContext,
): Promise<WorkSourceDetailResult> {
  const externalUrl = githubIssueExternalUrl(ref.work_ref_key);
  const parsed = parseGithubIssueKey(ref.work_ref_key);
  if (!parsed) {
    return {
      kind: 'degraded',
      ref,
      reasonCode: 'invalid_ref',
      reasonMessage: 'Invalid canonical GitHub Issue reference.',
      externalUrl,
    };
  }
  const target = sessionTarget(ctx);
  if (!target) {
    return {
      kind: 'degraded',
      ref,
      reasonCode: 'no_github_remote',
      reasonMessage: 'NoGithubRemote: no active Session is available to resolve this reference.',
      externalUrl,
    };
  }
  try {
    const repoRes = await transport.repository(target);
    if (repoRes.state === 'error' || !repoRes.repository) {
      const err = unresolvedRepoError(repoRes);
      return {
        kind: 'degraded',
        ref,
        reasonCode: err.code,
        reasonMessage: err.message,
        externalUrl,
      };
    }
    const repository = toRepositoryContext(repoRes.repository, repoRes.branch, repoRes.choices);
    const sameRepo =
      repository.host === parsed.host
      && repository.owner === parsed.owner
      && repository.repo === parsed.repo;
    if (!sameRepo) {
      return {
        kind: 'degraded',
        ref,
        reasonCode: 'cross_repo',
        reasonMessage: `CrossRepo: bound to ${parsed.host}/${parsed.owner}/${parsed.repo}, while the active Session points to ${repository.host}/${repository.owner}/${repository.repo}.`,
        externalUrl,
      };
    }
    const detailRes = await transport.issueDetail({
      ...target,
      remote_name: repository.remoteName,
      number: parsed.number,
    });
    if (detailRes.state === 'error' || !detailRes.issue) {
      const code = detailRes.code ?? 'network_unavailable';
      return {
        kind: 'degraded',
        ref,
        reasonCode: code,
        reasonMessage: detailRes.message ?? `${repoErrorLabel(code)}: external reference is currently unreachable.`,
        externalUrl,
      };
    }
    const issue = detailRes.issue;
    return {
      kind: 'ok',
      repository,
      item: {
        ref: {
          work_ref_kind: 'github_issue',
          work_ref_key: makeGithubIssueKey(
            repository.host,
            repository.owner,
            repository.repo,
            issue.number,
          ),
        },
        title: issue.title,
        status: issue.state,
        description: issue.body,
        descriptionPreview: issue.body,
        labels: issue.labels.map((label) => label.name),
        author: issue.author.login,
        createdAt: formatIsoShort(issue.created_at),
        updatedAt: formatIsoShort(issue.updated_at),
        externalUrl: issue.url || externalUrl,
      },
    };
  } catch (failure) {
    return {
      kind: 'degraded',
      ref,
      reasonCode: 'network_unavailable',
      reasonMessage: failure instanceof Error ? failure.message : 'NetworkUnavailable: GitHub could not be reached.',
      externalUrl,
    };
  }
}

/**
 * Read-only GitHub Issue adapter backed by `nession-github` (#1290).
 *
 * Security boundary: repository `{host, owner, repo}` is ALWAYS resolved from
 * the active Session's live Git remote by the Agent. Never accepts or passes an
 * arbitrary repository override, and never caches/persists external content.
 */
export function createGithubIssueWorkAdapter(transport: WorkGithubTransport): WorkSourceAdapter {
  return {
    kind: 'github_issue',
    label: 'GitHub',
    capabilities: {
      canCreate: false,
      canEdit: false,
      canChangeStatus: false,
      canDelete: false,
      canRefresh: true,
      isExternal: true,
    },
    formatKey: formatWorkRef,
    formatShortLabel: formatWorkRefShortLabel,
    list: (ctx) => listGithubIssues(transport, ctx),
    get: (ref, ctx) => getGithubIssueDetail(transport, ref, ctx),
  };
}

export { repoErrorLabel };
