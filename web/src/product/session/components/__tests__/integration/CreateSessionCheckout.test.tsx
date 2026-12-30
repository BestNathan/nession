import { beforeEach, describe, expect, it, vi } from 'vitest';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { Agent } from '@/types';
import type { Project } from '@/product/project/types';
import { DEFAULT_CHECKOUT_POLICY } from '@/product/project/model/locationHelpers';

const mocks = vi.hoisted(() => ({
  createSession: vi.fn(),
  listEnvFiles: vi.fn(),
  listWorktrees: vi.fn(),
}));

vi.mock('@/product/session', () => ({
  sessionsApi: { createSession: mocks.createSession },
}));
vi.mock('@/product/project', () => ({
  projectsApi: {
    connectionRevision: () => 1,
    listWorktrees: mocks.listWorktrees,
  },
}));
vi.mock('@/capabilities/env', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@/capabilities/env')>()),
  envApi: { listEnvFiles: mocks.listEnvFiles },
}));
vi.mock('@/components/ui/dialog', () => ({
  Dialog: ({ children, open }: { children: React.ReactNode; open: boolean }) =>
    open ? <div>{children}</div> : null,
  DialogContent: ({ children }: { children: React.ReactNode }) => <div>{children}</div>,
  DialogHeader: ({ children }: { children: React.ReactNode }) => <div>{children}</div>,
  DialogBody: ({ children }: { children: React.ReactNode }) => <div>{children}</div>,
  DialogTitle: ({ children }: { children: React.ReactNode }) => <h2>{children}</h2>,
  DialogFooter: ({ children }: { children: React.ReactNode }) => <div>{children}</div>,
}));

import { CreateSessionDialog } from '@/product/session/components/CreateSessionDialog';

const AGENTS: Agent[] = [
  {
    agent_id: 'macbook',
    hostname: 'macbook',
    ip_address: '10.0.0.1',
    port: 19090,
    status: 'online',
    session_count: 0,
    last_heartbeat: '2026-01-01T00:00:00Z',
  },
];

describe('CreateSessionDialog checkout isolation (#5787 SC-08)', () => {
  beforeEach(() => {
    mocks.createSession.mockReset().mockResolvedValue({ success: true, session_id: 'macbook:task-1' });
    mocks.listEnvFiles.mockReset().mockResolvedValue({ files: [] });
    mocks.listWorktrees.mockReset().mockResolvedValue([
      {
        worktree_id: 'wt-1',
        path: '/tmp/wt/shared',
        branch: 'feat/shared',
        detached: false,
        bare: false,
        dirty: false,
        unpushed: false,
        ownership: 'external_discovered',
        bound_session_ids: ['macbook:other'],
      },
    ]);
  });

  it('disables Direct and previews external worktree path under forbid_direct', async () => {
    const user = userEvent.setup();
    const project: Project = {
      project_id: 'project-00000000-0000-4000-8000-000000000001',
      name: 'Strict',
      locations: [
        {
          location_id: 'loc-00000000-0000-4000-8000-000000000001',
          project_id: 'project-00000000-0000-4000-8000-000000000001',
          name: 'strict-repo',
          is_default: true,
          kind: { type: 'existing', agent_id: 'macbook', path: '/srv/strict' },
          checkout_policy: {
            ...DEFAULT_CHECKOUT_POLICY,
            root_protection: 'forbid_direct',
            default_mode: 'worktree',
          },
          created_at: 1,
          updated_at: 1,
        },
      ],
      created_at: 1,
      updated_at: 1,
    };

    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={AGENTS}
        onCreated={vi.fn()}
        project={project}
      />,
    );

    expect(screen.getByTestId('checkout-mode-direct')).toBeDisabled();
    expect(screen.getByTestId('checkout-forbid-direct-notice')).toBeInTheDocument();
    await user.type(screen.getByLabelText('Session Name'), 'task-1');
    await user.type(screen.getByTestId('checkout-wt-branch'), 'feat/login');
    expect(screen.getByTestId('checkout-wt-preview')).toHaveTextContent(
      '~/.nession/worktrees/loc-00000000-0000-4000-8000-000000000001/feat-login',
    );
    await user.click(screen.getByTestId('create-session-submit'));

    await waitFor(() => {
      expect(mocks.createSession).toHaveBeenCalledTimes(1);
    });
    expect(mocks.createSession.mock.calls[0][3].locationId).toBe(
      'loc-00000000-0000-4000-8000-000000000001',
    );
    expect(mocks.createSession.mock.calls[0][3].checkout).toMatchObject({
      mode: 'new_worktree',
      branch: 'feat/login',
    });
  });

  it('shows advisory banner on Direct for warn and supports Attach Worktree', async () => {
    const user = userEvent.setup();
    const project: Project = {
      project_id: 'project-00000000-0000-4000-8000-000000000001',
      name: 'Warned',
      locations: [
        {
          location_id: 'loc-00000000-0000-4000-8000-000000000002',
          project_id: 'project-00000000-0000-4000-8000-000000000001',
          name: 'warn-repo',
          is_default: true,
          kind: { type: 'existing', agent_id: 'macbook', path: '/srv/warn' },
          checkout_policy: { ...DEFAULT_CHECKOUT_POLICY, root_protection: 'warn' },
          created_at: 1,
          updated_at: 1,
        },
      ],
      created_at: 1,
      updated_at: 1,
    };

    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={AGENTS}
        onCreated={vi.fn()}
        project={project}
      />,
    );

    expect(screen.getByTestId('checkout-warn-direct-banner')).toBeInTheDocument();
    await user.click(screen.getByTestId('checkout-mode-attach-worktree'));
    await waitFor(() => {
      expect(screen.getByTestId('checkout-attach-option')).toHaveTextContent('feat/shared');
    });
    expect(screen.getByTestId('checkout-attach-path')).toHaveValue('/tmp/wt/shared');
  });

  it('hides checkout modes and host path for Managed locations', () => {
    const project: Project = {
      project_id: 'project-00000000-0000-4000-8000-000000000001',
      name: 'ManagedOnly',
      locations: [
        {
          location_id: 'loc-00000000-0000-4000-8000-000000000003',
          project_id: 'project-00000000-0000-4000-8000-000000000001',
          name: 'managed-box',
          is_default: true,
          kind: {
            type: 'managed',
            agent_id: 'macbook',
            workspace_id: 'ws_00000000-0000-4000-8000-000000000099',
          },
          checkout_policy: { ...DEFAULT_CHECKOUT_POLICY },
          created_at: 1,
          updated_at: 1,
        },
      ],
      created_at: 1,
      updated_at: 1,
    };

    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={AGENTS}
        onCreated={vi.fn()}
        project={project}
      />,
    );

    expect(screen.queryByTestId('checkout-mode-section')).toBeNull();
    expect(screen.getByTestId('project-location-path')).toHaveTextContent(
      'ws_00000000-0000-4000-8000-000000000099',
    );
  });
});
