import { beforeEach, describe, expect, it, vi } from 'vitest';
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { Agent, Session } from '@/types';
import type { ProjectLocation } from '@/product/project/types';
import { DEFAULT_CHECKOUT_POLICY } from '@/product/project/model/locationHelpers';

const mocks = vi.hoisted(() => ({
  observeLocation: vi.fn(),
  listWorktrees: vi.fn(),
  createWorktree: vi.fn(),
  removeWorktree: vi.fn(),
  deleteLocation: vi.fn(),
}));

vi.mock('@/product/project', () => ({
  projectsApi: {
    connectionRevision: () => 1,
    observeLocation: mocks.observeLocation,
    listWorktrees: mocks.listWorktrees,
    createWorktree: mocks.createWorktree,
    removeWorktree: mocks.removeWorktree,
    deleteLocation: mocks.deleteLocation,
  },
}));

import { LocationDetail } from '@/product/project/components/LocationDetail';

const PROJECT_ID = 'project-00000000-0000-4000-8000-000000000001';
const AGENTS: Agent[] = [
  {
    agent_id: 'a1',
    hostname: 'macbook',
    ip_address: '10.0.0.1',
    port: 19090,
    status: 'online',
    session_count: 1,
    last_heartbeat: '2026-01-01T00:00:00Z',
  },
];

const EXISTING: ProjectLocation = {
  location_id: 'loc-00000000-0000-4000-8000-000000000001',
  project_id: PROJECT_ID,
  name: 'Local Repo',
  is_default: true,
  kind: { type: 'existing', agent_id: 'a1', path: '/srv/repo' },
  checkout_policy: { ...DEFAULT_CHECKOUT_POLICY, root_protection: 'forbid_direct' },
  created_at: 1,
  updated_at: 1,
};

const MANAGED: ProjectLocation = {
  location_id: 'loc-00000000-0000-4000-8000-000000000002',
  project_id: PROJECT_ID,
  name: 'Managed Box',
  is_default: false,
  kind: {
    type: 'managed',
    agent_id: 'a1',
    workspace_id: 'ws_00000000-0000-4000-8000-000000000099',
  },
  checkout_policy: { ...DEFAULT_CHECKOUT_POLICY },
  created_at: 1,
  updated_at: 1,
};

const SESSIONS: Session[] = [
  {
    session_id: 'a1:wt-session',
    agent_id: 'a1',
    session_name: 'wt-session',
    status: 'active',
    window_count: 1,
    attached_clients: 0,
    project_id: PROJECT_ID,
    workspace_binding: {
      project_id: PROJECT_ID,
      location_id: EXISTING.location_id,
      checkout_mode: 'worktree',
      effective_working_dir: '/tmp/wt/feat',
      worktree: {
        path: '/tmp/wt/feat',
        branch: 'feat/demo',
        ownership: 'nession_managed',
        cleanup_policy: 'remove_if_clean_on_kill',
      },
    },
    last_activity: '2026-01-01T00:00:00Z',
  },
];

describe('LocationDetail (#5787 SC-08)', () => {
  beforeEach(() => {
    vi.resetAllMocks();
  });

  it('renders Overview, Worktrees (with 4-gate refusal), and Sessions tabs', async () => {
    const user = userEvent.setup();
    mocks.observeLocation.mockResolvedValue({
      location_id: EXISTING.location_id,
      availability: 'verified',
      observed_at: 100,
    });
    mocks.listWorktrees.mockResolvedValue([
      {
        worktree_id: 'wt-1',
        path: '/tmp/wt/feat',
        branch: 'feat/demo',
        detached: false,
        bare: false,
        dirty: true,
        unpushed: false,
        ownership: 'nession_managed',
        bound_session_ids: ['a1:wt-session', 'a1:sibling'],
      },
    ]);
    mocks.removeWorktree.mockResolvedValue({
      success: false,
      status: 'retained_dirty',
      reason: 'Retained: worktree has uncommitted changes.',
    });

    render(
      <LocationDetail
        projectId={PROJECT_ID}
        location={EXISTING}
        agents={AGENTS}
        sessions={SESSIONS}
        onBack={vi.fn()}
        onEdit={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId('location-detail-availability')).toHaveTextContent('Verified');
    });
    expect(screen.getByTestId('location-detail-root-protection')).toHaveTextContent('Forbid direct');

    await user.click(screen.getByTestId('location-tab-trigger-worktrees'));
    expect(screen.getByText('Nession managed')).toBeInTheDocument();
    expect(screen.getByText('2 sessions')).toBeInTheDocument();
    expect(screen.getByText('Dirty')).toBeInTheDocument();

    await user.click(screen.getByTestId('location-worktree-remove'));
    await waitFor(() => {
      expect(screen.getByTestId('location-detail-error')).toHaveTextContent(
        'Retained: worktree has uncommitted changes.',
      );
    });

    await user.click(screen.getByTestId('location-tab-trigger-sessions'));
    const sessionsTab = screen.getByTestId('location-tab-sessions');
    expect(within(sessionsTab).getByTestId('location-bound-session')).toHaveTextContent('wt-session');
    expect(within(sessionsTab).getByTestId('location-session-checkout-mode')).toHaveTextContent('Worktree');
    expect(within(sessionsTab).getByText(/feat\/demo/)).toBeInTheDocument();
  });

  it('displays Managed workspace telemetry with zero host path', async () => {
    mocks.observeLocation.mockResolvedValue({
      location_id: MANAGED.location_id,
      availability: 'verified',
      observed_at: 100,
      managed: {
        workspace_id: 'ws_00000000-0000-4000-8000-000000000099',
        status: 'available',
        mounted: false,
        lease_count: 0,
        lower_digests: [],
        overlay_storage: true,
        consumers: [],
      },
    });

    render(
      <LocationDetail
        projectId={PROJECT_ID}
        location={MANAGED}
        agents={AGENTS}
        sessions={[]}
        onBack={vi.fn()}
        onEdit={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId('location-managed-status')).toHaveTextContent('available');
    });
    expect(screen.getByTestId('location-detail-workspace-id')).toHaveTextContent(
      'ws_00000000-0000-4000-8000-000000000099',
    );
    expect(screen.queryByTestId('location-detail-path')).toBeNull();
  });

  it('creates a worktree, handles refresh, edit, back, delete, and Managed worktrees tab', async () => {
    const user = userEvent.setup();
    const onBack = vi.fn();
    const onEdit = vi.fn();
    const onDeleted = vi.fn();
    mocks.observeLocation.mockResolvedValue({
      location_id: EXISTING.location_id,
      availability: 'verified',
      observed_at: 100,
    });
    mocks.listWorktrees.mockResolvedValue([]);
    mocks.createWorktree.mockResolvedValue({ success: true });
    mocks.deleteLocation.mockResolvedValue(undefined);

    const { rerender } = render(
      <LocationDetail
        projectId={PROJECT_ID}
        location={EXISTING}
        agents={AGENTS}
        sessions={[]}
        onBack={onBack}
        onEdit={onEdit}
        onDeleted={onDeleted}
      />,
    );

    await waitFor(() => expect(mocks.observeLocation).toHaveBeenCalledTimes(1));
    await user.click(screen.getByTestId('location-detail-refresh'));
    await waitFor(() => expect(mocks.observeLocation).toHaveBeenCalledTimes(2));

    await user.click(screen.getByTestId('location-tab-trigger-worktrees'));
    expect(screen.getByText('No Git worktrees reported for this Location.')).toBeInTheDocument();
    await user.type(screen.getByTestId('location-worktree-branch-input'), 'feat/new-wt');
    await user.click(screen.getByTestId('location-worktree-create'));
    await waitFor(() =>
      expect(mocks.createWorktree).toHaveBeenCalledWith(
        expect.objectContaining({ branch: 'feat/new-wt' }),
      ),
    );
    expect(screen.getByTestId('location-detail-notice')).toHaveTextContent(
      'Created worktree for branch feat/new-wt.',
    );

    await user.click(screen.getByTestId('location-detail-edit'));
    expect(onEdit).toHaveBeenCalledWith(EXISTING);
    await user.click(screen.getByTestId('location-detail-back'));
    expect(onBack).toHaveBeenCalledTimes(1);
    await user.click(screen.getByTestId('location-detail-delete'));
    await waitFor(() => expect(onDeleted).toHaveBeenCalledTimes(1));

    rerender(
      <LocationDetail
        projectId={PROJECT_ID}
        location={MANAGED}
        agents={AGENTS}
        sessions={[]}
        onBack={onBack}
        onEdit={onEdit}
      />,
    );
    await user.click(screen.getByTestId('location-tab-trigger-worktrees'));
    expect(screen.getByText(/Git worktrees apply only to Existing Git locations/)).toBeInTheDocument();
  });
});
