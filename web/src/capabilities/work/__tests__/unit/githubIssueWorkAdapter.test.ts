import { describe, expect, it, vi } from 'vitest';
import { createGithubIssueWorkAdapter } from '../../adapters/githubIssueWorkAdapter';
import type { WorkGithubTransport } from '../../model/types';

function makeTransport(overrides: Partial<WorkGithubTransport> = {}): WorkGithubTransport {
  return {
    repository: vi.fn().mockResolvedValue({
      state: 'ok',
      resolution: 'resolved',
      repository: {
        host: 'github.com',
        owner: 'Example',
        repo: 'Nession',
        remote_name: 'origin',
        source_url: 'https://github.com/example/nession',
      },
      branch: 'main',
      choices: [],
    }),
    issues: vi.fn().mockResolvedValue({
      state: 'ok',
      repository: {
        host: 'github.com',
        owner: 'Example',
        repo: 'Nession',
        remote_name: 'origin',
        source_url: 'https://github.com/example/nession',
      },
      issues: [
        {
          number: 2541,
          title: 'Work V1',
          state: 'open',
          author: { login: 'nathan' },
          labels: [{ name: 'requirement' }],
          updated_at: '2026-12-29T10:00:00Z',
          url: 'https://github.com/example/nession/issues/2541',
        },
      ],
      has_more: false,
      next_cursor: null,
    }),
    issueDetail: vi.fn().mockResolvedValue({
      state: 'ok',
      repository: {
        host: 'github.com',
        owner: 'Example',
        repo: 'Nession',
        remote_name: 'origin',
        source_url: 'https://github.com/example/nession',
      },
      issue: {
        number: 2541,
        title: 'Work V1',
        state: 'open',
        author: { login: 'nathan' },
        labels: [],
        created_at: '2026-12-28T09:00:00Z',
        updated_at: '2026-12-29T10:00:00Z',
        url: 'https://github.com/example/nession/issues/2541',
        body: 'Pure reference.',
      },
    }),
    ...overrides,
  };
}

const session = {
  agent_id: 'agent-1',
  session_id: 'agent-1:dev',
  session_name: 'dev',
  instance_id: 'inst-1',
  status: 'active' as const,
  window_count: 1,
  attached_clients: 0,
  last_activity: '2026-12-29T10:00:00Z',
};

describe('GithubIssueWorkAdapter', () => {
  it('declares read-only external capabilities', () => {
    const adapter = createGithubIssueWorkAdapter(makeTransport());
    expect(adapter.capabilities).toEqual({
      canCreate: false,
      canEdit: false,
      canChangeStatus: false,
      canDelete: false,
      canRefresh: true,
      isExternal: true,
    });
  });

  it('lists issues scoped to the active Session live remote and normalizes keys', async () => {
    const transport = makeTransport();
    const adapter = createGithubIssueWorkAdapter(transport);
    const result = await adapter.list({ session, statusFilter: 'open' });
    expect(result.kind).toBe('ok');
    if (result.kind === 'ok') {
      expect(result.items[0].ref).toEqual({
        work_ref_kind: 'github_issue',
        work_ref_key: 'github.com/example/nession#2541',
      });
    }
    expect(transport.repository).toHaveBeenCalledWith({
      agent_id: 'agent-1',
      session: 'agent-1:dev',
    });
    expect(transport.issues).toHaveBeenCalledWith({
      agent_id: 'agent-1',
      session: 'agent-1:dev',
      remote_name: 'origin',
      state: 'open',
      limit: 30,
      refresh: false,
    });
  });

  it('returns degraded placeholder on cross-repo reference without leaking stale content', async () => {
    const transport = makeTransport();
    const adapter = createGithubIssueWorkAdapter(transport);
    const result = await adapter.get(
      { work_ref_kind: 'github_issue', work_ref_key: 'github.com/other/repo#99' },
      { session },
    );
    expect(result.kind).toBe('degraded');
    if (result.kind === 'degraded') {
      expect(result.reasonCode).toBe('cross_repo');
      expect(result.externalUrl).toBe('https://github.com/other/repo/issues/99');
    }
    expect(transport.issueDetail).not.toHaveBeenCalled();
  });

  it('returns degraded placeholder when GitHub is offline or repo has no remote', async () => {
    const offline = createGithubIssueWorkAdapter(
      makeTransport({
        repository: vi.fn().mockResolvedValue({
          state: 'error',
          code: 'network_unavailable',
          message: 'offline',
        }),
      }),
    );
    const res = await offline.get(
      { work_ref_kind: 'github_issue', work_ref_key: 'github.com/example/nession#2541' },
      { session },
    );
    expect(res.kind).toBe('degraded');
    if (res.kind === 'degraded') {
      expect(res.reasonCode).toBe('network_unavailable');
      expect(res.externalUrl).toBe('https://github.com/example/nession/issues/2541');
    }

    const noRemote = createGithubIssueWorkAdapter(
      makeTransport({
        repository: vi.fn().mockResolvedValue({
          state: 'ok',
          resolution: 'no_remote',
          repository: null,
          choices: [],
        }),
      }),
    );
    const listRes = await noRemote.list({ session });
    expect(listRes.kind).toBe('error');
    if (listRes.kind === 'error') {
      expect(listRes.error.code).toBe('no_github_remote');
    }
  });
});
