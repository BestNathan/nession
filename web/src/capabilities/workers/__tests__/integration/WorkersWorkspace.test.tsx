import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { ProtocolDirectory } from '@/platform/protocol';
import { RefreshProvider } from '@/platform/refresh';
import type { PluginSurface } from '@/platform/socket/types';
import type { WorkspaceContext, WorkspaceDepthControl } from '@/app/workspace/workspaceContext';
import type { Project } from '@/product/project/types';
import { WIRE as CREATE_WIRE } from '@/generated/protocol/core/server-worker-create/v1';
import { WIRE as DELETE_WIRE } from '@/generated/protocol/core/server-worker-delete/v1';
import { WIRE as LIST_WIRE } from '@/generated/protocol/core/server-worker-list/v1';
import { WIRE as RUN_WIRE } from '@/generated/protocol/core/server-worker-run/v1';
import { WIRE as UPDATE_WIRE } from '@/generated/protocol/core/server-worker-update/v1';
import { workersApi, type WorkerDefinition } from '../../WorkerPlugin';
import { WorkersWorkspace } from '../../components/WorkersWorkspace';
import { WorkersWebLayout } from '../../components/WorkersWebLayout';
import { WorkersAppLayout } from '../../components/WorkersAppLayout';
import { WorkerDispatchTrigger } from '../../components/WorkerDispatchTrigger';

const PROJECT_ID = 'project-123e4567-e89b-42d3-a456-426614174000';

const PROJECTS: Project[] = [
  {
    project_id: PROJECT_ID,
    name: 'Nession',
    locations: [],
    created_at: 1,
    updated_at: 1,
  },
  {
    project_id: 'project-ops',
    name: 'Ops notes',
    locations: [],
    created_at: 2,
    updated_at: 2,
  },
];

function sampleWorker(): WorkerDefinition {
  return {
    worker_id: 'worker-pr-review',
    name: 'PR Reviewer',
    description: 'Read-only review worker',
    revision: 2,
    target: {
      kind: 'project',
      project_id: PROJECT_ID,
    },
    env_selection: { kind: 'inherit_project' },
    permission_scope: 'read_only',
    provider_id: 'claude-code',
    launch_mode: 'managed_acp',
    base_prompt: 'Review:\n{{work}}',
    cleanup_policy: 'reclaim_on_success',
    default_timeout_seconds: 900,
    created_at_ms: 1,
    updated_at_ms: 2,
  };
}

function makeCtx(experience: 'web' | 'app' = 'web'): WorkspaceContext {
  return {
    session: {
      session_id: 'agent-1:dev',
      agent_id: 'agent-1',
      session_name: 'dev',
      status: 'active',
      window_count: 1,
      attached_clients: 1,
      working_dir: '/srv/repo',
      last_activity: new Date().toISOString(),
    },
    agent: {
      agent_id: 'agent-1',
      hostname: 'agent-1.local',
      ip_address: '127.0.0.1',
      port: 9000,
      status: 'online',
      session_count: 1,
      last_heartbeat: new Date().toISOString(),
      addresses: [],
    },
    agents: [
      {
        agent_id: 'agent-1',
        hostname: 'agent-1.local',
        ip_address: '127.0.0.1',
        port: 9000,
        status: 'online',
        session_count: 1,
        last_heartbeat: new Date().toISOString(),
        addresses: [],
      },
    ],
    domain: null,
    fileOps: null,
    experience,
    projects: PROJECTS,
    projectsLoading: false,
    onToolChange: vi.fn(),
  };
}

describe('WorkersWorkspace', () => {
  let release: (() => void) | null = null;
  let workerState: WorkerDefinition[];
  let lastRequest: { type: string; payload: unknown } | null = null;
  let lastCreatePayload: unknown = null;

  beforeEach(() => {
    workerState = [sampleWorker()];
    lastRequest = null;
    lastCreatePayload = null;
    const surface: PluginSurface = {
      protocols: new ProtocolDirectory(),
      send: () => undefined,
      request: async (type: string, payload?: unknown) => {
        lastRequest = { type, payload };
        if (type === LIST_WIRE) {
          return { workers: [...workerState] } as never;
        }
        if (type === CREATE_WIRE) {
          lastCreatePayload = payload;
          const p = payload as Record<string, unknown>;
          const created: WorkerDefinition = {
            ...sampleWorker(),
            worker_id: 'worker-new',
            name: String(p.name),
            revision: 1,
            target: p.target as WorkerDefinition['target'],
            env_selection: p.env_selection as WorkerDefinition['env_selection'],
          };
          workerState = [created, ...workerState];
          return { success: true, worker: created } as never;
        }
        if (type === UPDATE_WIRE) {
          return {
            success: false,
            error_kind: 'revision_conflict',
            current_revision: 5,
            error: 'conflict',
          } as never;
        }
        if (type === DELETE_WIRE) {
          workerState = [];
          return { success: true, worker_id: 'worker-pr-review' } as never;
        }
        if (type === RUN_WIRE) {
          const p = payload as { worker_id: string; work_ref?: { kind: 'native' | 'github_issue'; ref_key: string } };
          return {
            success: true,
            session_id: 'agent-1:wrk-1',
            agent_id: 'agent-1',
            session_name: 'wrk-1',
            instance_id: 'inst-1',
            provenance: {
              origin: 'worker',
              worker_id: p.worker_id,
              worker_revision: 2,
              ...(p.work_ref ? { work_ref: p.work_ref } : {}),
            },
            ...(p.work_ref
              ? {
                  work_binding: {
                    binding_id: 'wb-1',
                    work_ref: p.work_ref,
                    agent_id: 'agent-1',
                    session_id: 'agent-1:wrk-1',
                    instance_id: 'inst-1',
                    relation_state: 'active',
                    bound_at: 1,
                  },
                }
              : {}),
            provider_entered: true,
            prompt_submitted: true,
            submission_receipt: 'turn-1',
          } as never;
        }
        throw new Error(`unexpected ${type}`);
      },
      subscribe: () => () => {},
      connectionState: 'connected',
      onBinary: () => () => {},
      waitForConnection: async () => {},
      onConnectionStateChange: () => () => {},
    };
    release = workersApi.install(surface);
  });

  afterEach(() => {
    release?.();
    release = null;
  });

  it('creates a Direct Worker without model/account_ref fields and disables Inherit Project', async () => {
    const user = userEvent.setup();
    render(
      <RefreshProvider>
        <WorkersWorkspace ctx={makeCtx('web')} />
      </RefreshProvider>,
    );
    await screen.findByText('PR Reviewer');

    fireEvent.click(screen.getByTestId('worker-create-button'));
    expect(screen.queryByLabelText(/model/i)).toBeNull();
    expect(screen.queryByLabelText(/account/i)).toBeNull();

    fireEvent.click(screen.getByTestId('worker-target-direct'));
    expect(screen.getByTestId('worker-env-inherit')).toBeDisabled();
    expect(screen.getByTestId('worker-env-direct-note')).toBeVisible();

    fireEvent.change(screen.getByTestId('worker-draft-name'), { target: { value: 'Direct Bot' } });
    await user.click(screen.getByTestId('worker-draft-direct-agent'));
    await user.click(await screen.findByRole('option', { name: 'agent-1.local' }));
    fireEvent.change(screen.getByTestId('worker-draft-direct-dir'), { target: { value: '/srv/ops' } });
    await user.click(screen.getByTestId('worker-draft-cleanup'));
    await user.click(await screen.findByRole('option', { name: /Retain always/i }));
    fireEvent.click(screen.getByTestId('worker-form-submit'));

    await waitFor(() => expect(screen.getByTestId('worker-detail-title')).toHaveTextContent('Direct Bot'));
  });

  it('runs a Worker from detail and pushes depth on App experience', async () => {
    const user = userEvent.setup();
    const setPush = vi.fn();
    const depth: WorkspaceDepthControl = { setPush };
    render(
      <RefreshProvider>
        <WorkersWorkspace ctx={makeCtx('app')} depth={depth} />
      </RefreshProvider>,
    );
    await screen.findByText('PR Reviewer');
    fireEvent.click(screen.getByText('PR Reviewer'));
    expect(setPush).toHaveBeenCalled();

    fireEvent.click(screen.getByTestId('worker-run-button'));
    await user.click(screen.getByTestId('worker-run-work-kind'));
    await user.click(await screen.findByRole('option', { name: /GitHub Issue/i }));
    fireEvent.change(screen.getByTestId('worker-run-work-key'), { target: { value: 'BestNathan/nession#5770' } });
    expect(screen.getByTestId('worker-run-preview')).toHaveTextContent('GitHub Issue: BestNathan/nession#5770');
    fireEvent.click(screen.getByTestId('worker-run-submit'));

    await screen.findByTestId('worker-run-binding-receipt');
    expect(screen.getByTestId('worker-run-binding-receipt')).toHaveTextContent('BestNathan/nession#5770');
  });

  it('preserves draft on CAS conflict and supports delete', async () => {
    render(
      <RefreshProvider>
        <WorkersWorkspace ctx={makeCtx('web')} />
      </RefreshProvider>,
    );
    await screen.findByText('PR Reviewer');
    fireEvent.click(screen.getByText('PR Reviewer'));
    fireEvent.click(screen.getByTestId('worker-edit-button'));
    fireEvent.change(screen.getByTestId('worker-draft-name'), { target: { value: 'Changed Name' } });
    fireEvent.click(screen.getByTestId('worker-form-submit'));

    await screen.findByTestId('worker-form-error');
    expect(screen.getByTestId('worker-form-error')).toHaveTextContent('Revision conflict');
    expect(screen.getByTestId('worker-draft-name')).toHaveValue('Changed Name');

    fireEvent.click(screen.getByTestId('worker-form-cancel'));
    fireEvent.click(screen.getByTestId('worker-delete-button'));
    fireEvent.click(screen.getByTestId('worker-delete-confirm-button'));
    await screen.findByTestId('worker-list-empty');
  });

  it('supports #2541 Work dispatch trigger with automatic Work augmentation', async () => {
    const onLaunched = vi.fn();
    render(
      <RefreshProvider>
        <WorkerDispatchTrigger
          sourceSessionId="agent-1:dev"
          work={{
            workRef: { kind: 'github_issue', ref_key: 'BestNathan/nession#5770' },
            title: 'Worker V1',
            status: 'open',
          }}
          onLaunched={onLaunched}
        />
      </RefreshProvider>,
    );

    fireEvent.click(screen.getByTestId('work-dispatch-with-worker-button'));
    await screen.findByTestId('worker-run-locked-work');
    await waitFor(() => expect(screen.getByTestId('worker-run-preview')).toHaveTextContent('Worker V1'));
    fireEvent.click(screen.getByTestId('worker-run-submit'));
    await screen.findByTestId('worker-run-binding-receipt');
    expect(lastRequest?.type).toBe(RUN_WIRE);
    expect(onLaunched).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    await waitFor(() => expect(screen.queryByTestId('worker-run-locked-work')).toBeNull());
  });

  it('covers WorkersWebLayout, WorkersAppLayout, list search/filter, and WorkerForm fields', async () => {
    const user = userEvent.setup();
    const { unmount } = render(
      <RefreshProvider>
        <WorkersWebLayout ctx={makeCtx('web')} />
      </RefreshProvider>,
    );
    await screen.findByText('PR Reviewer');
    expect(screen.getByTestId('worker-row-worker-pr-review')).toHaveTextContent('Project · Nession');
    expect(screen.getByTestId('worker-row-worker-pr-review')).not.toHaveTextContent(PROJECT_ID);

    const search = screen.getByTestId('worker-search-input');
    fireEvent.change(search, { target: { value: 'no-match' } });
    await screen.findByTestId('worker-list-empty');
    fireEvent.change(search, { target: { value: '' } });
    await screen.findByText('PR Reviewer');

    fireEvent.click(screen.getByTestId('worker-create-button'));
    fireEvent.click(screen.getByTestId('worker-target-project'));
    fireEvent.click(screen.getByTestId('worker-env-replace'));
    fireEvent.change(screen.getByTestId('worker-draft-name'), { target: { value: 'Proj Bot' } });
    await user.click(screen.getByTestId('worker-draft-project-id'));
    await user.click(await screen.findByRole('option', { name: 'Nession' }));
    fireEvent.change(screen.getByTestId('worker-draft-env-files'), {
      target: { value: 'claude.env' },
    });
    fireEvent.click(screen.getByTestId('worker-form-submit'));
    await waitFor(() => expect(screen.getByTestId('worker-detail-title')).toHaveTextContent('Proj Bot'));
    expect((lastCreatePayload as { target: { project_id: string } }).target.project_id).toBe(PROJECT_ID);
    expect(screen.getByTestId('worker-detail-view')).toHaveTextContent('Project · Nession');
    unmount();

    render(
      <RefreshProvider>
        <WorkersAppLayout ctx={makeCtx('app')} depth={{ setPush: vi.fn() }} />
      </RefreshProvider>,
    );
    await screen.findByText('PR Reviewer');
  });

  it('preserves an orphan project_id when editing a Worker', async () => {
    workerState = [
      {
        ...sampleWorker(),
        target: { kind: 'project', project_id: 'project-deleted-legacy' },
      },
    ];
    render(
      <RefreshProvider>
        <WorkersWorkspace ctx={makeCtx('web')} />
      </RefreshProvider>,
    );
    await screen.findByText('PR Reviewer');
    fireEvent.click(screen.getByText('PR Reviewer'));
    fireEvent.click(screen.getByTestId('worker-edit-button'));
    expect(screen.getByTestId('worker-draft-project-id')).toHaveTextContent(
      'project-deleted-legacy (unavailable)',
    );
  });
});
