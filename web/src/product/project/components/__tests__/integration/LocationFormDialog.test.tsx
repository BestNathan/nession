import { beforeEach, describe, expect, it, vi } from 'vitest';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { Agent } from '@/types';

const createLocationMock = vi.hoisted(() => vi.fn());
vi.mock('@/product/project', () => ({
  projectsApi: {
    createLocation: createLocationMock,
    updateLocation: vi.fn(),
  },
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

import { LocationFormDialog } from '@/product/project/components/LocationFormDialog';

const AGENTS: Agent[] = [
  {
    agent_id: 'a1',
    hostname: 'macbook',
    ip_address: '10.0.0.1',
    port: 19090,
    status: 'online',
    session_count: 0,
    last_heartbeat: '2026-01-01T00:00:00Z',
  },
];

describe('LocationFormDialog (#5787 SC-08)', () => {
  beforeEach(() => {
    createLocationMock.mockReset();
    createLocationMock.mockResolvedValue({
      location_id: 'loc-00000000-0000-4000-8000-000000000010',
      project_id: 'project-00000000-0000-4000-8000-000000000001',
      name: 'managed',
      is_default: false,
      kind: {
        type: 'managed',
        agent_id: 'a1',
        workspace_id: 'ws_00000000-0000-4000-8000-000000000011',
      },
      checkout_policy: {
        default_mode: 'direct',
        root_protection: 'none',
        fetch_before_worktree: false,
      },
      created_at: 1,
      updated_at: 1,
    });
  });

  it('omits host path input in Managed mode and submits workspace_id without path', async () => {
    const user = userEvent.setup();
    const onSaved = vi.fn();
    render(
      <LocationFormDialog
        isOpen={true}
        projectId="project-00000000-0000-4000-8000-000000000001"
        agents={AGENTS}
        onSaved={onSaved}
        onClose={vi.fn()}
      />,
    );

    expect(screen.getByTestId('location-form-path')).toBeInTheDocument();
    await user.click(screen.getByTestId('location-kind-managed'));
    expect(screen.queryByTestId('location-form-path')).toBeNull();

    await user.type(
      screen.getByTestId('location-form-workspace-id'),
      'ws_00000000-0000-4000-8000-000000000011',
    );
    await user.click(screen.getByTestId('location-form-submit'));

    await waitFor(() => {
      expect(createLocationMock).toHaveBeenCalledTimes(1);
    });
    const sent = createLocationMock.mock.calls[0][0];
    expect(sent.kind.type).toBe('managed');
    expect(sent.kind).not.toHaveProperty('path');
    expect(onSaved).toHaveBeenCalledTimes(1);
  });
});
