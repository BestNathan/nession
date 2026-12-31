import { render, screen } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { ShellMain } from '@/app/ShellMain';
import type { DomainState } from '@/product/session/model/domainState';
import type { Agent } from '@/types';
import type { WorkspaceContext } from '@/app/workspace/workspaceContext';

let lastCtx: WorkspaceContext | null = null;
vi.mock('@/app/workspace/WorkspaceShell', () => ({
  WorkspaceShell: ({ ctx }: { ctx: WorkspaceContext }) => {
    lastCtx = ctx;
    return <div data-testid="mock-workspace-shell" />;
  },
}));
vi.mock('@/app/TerminalRegion', () => ({
  TerminalRegion: () => <div data-testid="mock-terminal" />,
}));

const domain: DomainState = {
  agent: { channel: 'online', copy: null },
  session: { channel: 'active', copy: null },
  attachment: { channel: 'attached', copy: null },
};

const base = {
  selectedSession: { session_id: 's1', agent_id: 'devbox-01', session_name: 'fix-terminal-reconnect', status: 'active' as const, window_count: 2, attached_clients: 1, last_activity: '2026-09-01T09:00:00Z' },
  selectedAgent: undefined,
  agents: [] as Agent[],
  domain: null,
  surface: 'terminal' as const,
  tool: 'files' as const,
  fileOps: null,
  onSurfaceChange: vi.fn(),
  onToolChange: vi.fn(),
  onOpenAgent: vi.fn(),
  connectionStatus: 'connected' as const,
};

describe('ShellMain experience threading', () => {
  beforeEach(() => {
    lastCtx = null;
  });

  it('passes experience="app" into the workspace ctx', () => {
    render(
      <ShellMain
        {...base}
        domain={domain}
        experience="app"
      />,
    );
    expect(screen.getByTestId('mock-workspace-shell')).toBeInTheDocument();
    expect(lastCtx?.experience).toBe('app');
  });

  it('defaults to experience="web"', () => {
    render(<ShellMain {...base} domain={domain} />);
    expect(screen.getByTestId('mock-workspace-shell')).toBeInTheDocument();
    expect(lastCtx?.experience).toBe('web');
  });

  it('threads projects and projectsLoading into WorkspaceContext (#5850)', () => {
    const projects = [
      {
        project_id: 'project-1',
        name: 'Nession',
        locations: [],
        created_at: 1,
        updated_at: 1,
      },
    ];
    render(
      <ShellMain
        {...base}
        domain={domain}
        projects={projects}
        projectsLoading
      />,
    );
    expect(lastCtx?.projects).toEqual(projects);
    expect(lastCtx?.projectsLoading).toBe(true);
  });
});
