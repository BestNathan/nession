import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { timersApi } from '../../TimerPlugin';
import { TimersWorkspace } from '../../components/TimersWorkspace';
import { fixtureTimersSurface } from '@/app/fixture/fixtureTimers';
import { FIXTURE_AGENTS } from '@/app/fixture/fixtureData';
import type { Project } from '@/product/project/types';
import type { WorkspaceContext } from '@/app/workspace/workspaceContext';

const PROJECTS: Project[] = [
  { project_id: 'nession', name: 'Nession', locations: [], created_at: 1, updated_at: 1 },
  { project_id: 'ops', name: 'Ops notes', locations: [], created_at: 2, updated_at: 2 },
];

function makeCtx(experience: 'web' | 'app', projects: readonly Project[] = PROJECTS): WorkspaceContext {
  return {
    session: {
      session_id: 's1',
      agent_id: FIXTURE_AGENTS[0].agent_id,
      session_name: 'dev',
      instance_id: 'inst-dev-1',
    } as never,
    agent: FIXTURE_AGENTS[0],
    agents: [...FIXTURE_AGENTS],
    domain: null,
    fileOps: null,
    experience,
    projects,
    projectsLoading: false,
    onToolChange: () => {},
    focusedProject: {
      status: 'ready',
      projectId: 'nession',
      project: PROJECTS[0],
    },
  };
}

let release: (() => void) | null = null;
afterEach(() => {
  release?.();
  release = null;
});

describe('TimersWorkspace', () => {
  it('supports Web list -> detail -> lineage -> runs -> cancel -> keep session and multi-execution create', async () => {
    const user = userEvent.setup();
    release = timersApi.install(fixtureTimersSurface(''));
    render(<TimersWorkspace ctx={makeCtx('web')} />);

    expect(await screen.findByTestId('timer-row-timer-01')).toBeInTheDocument();
    expect(screen.getByTestId('timer-row-timer-01')).toHaveTextContent(/Nession/);
    expect(screen.getByTestId('timer-row-timer-01')).toHaveTextContent(/worker-audit@r3/i);
    expect(screen.getByTestId('timer-status-timer-02')).toHaveTextContent(/Pending/i);
    expect(screen.getByTestId('timer-row-timer-03')).toHaveTextContent(/review@inst-rev-01/i);

    await user.click(screen.getByTestId('timer-row-timer-01'));
    expect(await screen.findByTestId('timer-detail-view')).toBeInTheDocument();
    expect(screen.getByTestId('timer-detail-view')).toHaveTextContent(/worker-audit@r3/i);
    await user.click(screen.getByTestId('timer-tab-runs'));
    expect(await screen.findByTestId('timer-run-card-run-9102')).toBeInTheDocument();
    expect(screen.getByTestId('timer-run-card-run-9102')).toHaveTextContent(/rt-9102/i);
    expect(screen.getByTestId('timer-run-card-run-9103')).toHaveTextContent(/scheduled/i);
    await user.click(screen.getByTestId('timer-cancel-run-run-9102'));
    await waitFor(() => {
      expect(screen.getByTestId('timer-run-card-run-9102')).toHaveTextContent(/cancelled/i);
    });
    await user.click(screen.getByTestId('timer-keep-session-run-8811'));
    await waitFor(() => {
      expect(screen.getByTestId('timer-run-card-run-8811')).toHaveTextContent(/detached_keep_session/i);
    });

    // Return to list and open create dialog; verify multi-execution switch and zero model/account fields.
    await user.click(screen.getByTestId('timer-detail-back'));
    await user.click(screen.getByTestId('timer-create-button'));
    expect(await screen.findByTestId('timer-dialog')).toBeInTheDocument();
    expect(screen.getByTestId('timer-draft-executor-type')).toHaveTextContent(/Worker Execution/);
    expect(screen.getByTestId('timer-draft-owner-id')).toHaveTextContent('Nession');
    expect(screen.getByTestId('timer-placement-preview')).toHaveTextContent(/Project Nession/);
    expect(screen.queryByTestId('timer-draft-model')).toBeNull();
    expect(screen.queryByTestId('timer-draft-sandbox')).toBeNull();

    // Toggling ownerKind preserves separate Project vs User owner IDs cleanly.
    await user.click(screen.getByTestId('timer-draft-owner-kind'));
    await user.click(await screen.findByRole('option', { name: 'User' }));
    expect(screen.getByTestId('timer-draft-owner-id')).toHaveValue('owner');
    await user.click(screen.getByTestId('timer-draft-owner-kind'));
    await user.click(await screen.findByRole('option', { name: 'Project' }));
    expect(screen.getByTestId('timer-draft-owner-id')).toHaveTextContent('Nession');

    await user.click(screen.getByTestId('timer-draft-version-mode'));
    await user.click(await screen.findByRole('option', { name: /pinned/i }));
    expect(screen.getByTestId('timer-draft-pinned-revision')).toBeInTheDocument();

    await user.click(screen.getByTestId('timer-draft-executor-type'));
    await user.click(await screen.findByRole('option', { name: /Session Submit Execution/i }));
    expect(screen.getByTestId('timer-draft-target-session')).toBeInTheDocument();
    expect(screen.getByTestId('timer-placement-preview')).toHaveTextContent(/SessionAffinity/i);

    await user.type(screen.getByTestId('timer-draft-name'), 'Review Ping');
    await user.clear(screen.getByTestId('timer-draft-time'));
    await user.type(screen.getByTestId('timer-draft-time'), '99:99');
    await user.click(screen.getByTestId('timer-form-submit'));
    expect(await screen.findByTestId('timer-form-error')).toHaveTextContent(/HH:MM/);
    expect(screen.getByTestId('timer-draft-name')).toHaveValue('Review Ping');
  }, 15_000);

  it('uses App depth push without nested dialog and preserves draft on revision conflict', async () => {
    const user = userEvent.setup();
    const setPush = vi.fn();
    release = timersApi.install(fixtureTimersSurface('?timers=conflict'));
    render(<TimersWorkspace ctx={makeCtx('app')} depth={{ setPush }} />);

    await user.click(await screen.findByTestId('timer-row-timer-01'));
    expect(setPush).toHaveBeenCalledWith(expect.objectContaining({ title: 'Timer details' }));
    await user.click(screen.getByTestId('timer-edit-button'));
    expect(screen.queryByTestId('timer-dialog')).toBeNull();
    expect(setPush).toHaveBeenCalledWith(expect.objectContaining({ title: 'Edit Timer' }));

    await user.click(screen.getByTestId('timer-form-submit'));
    expect(await screen.findByTestId('timer-form-error')).toHaveTextContent(/Revision conflict/i);
  });

  it('fetches Execution Log strictly on demand, renders Timeline/quiet_terminal/drill-down, and degrades honestly (#5773)', async () => {
    const user = userEvent.setup();
    const setPush = vi.fn();
    const onToolChange = vi.fn();
    const baseSurface = fixtureTimersSurface('');
    const seenWires: string[] = [];
    const wrappedSurface = {
      ...baseSurface,
      request: async <T,>(type: string, payload: Record<string, unknown>): Promise<T> => {
        seenWires.push(type);
        return baseSurface.request<T>(type, payload); // not-protocol: test spy forwarding wires to fixture surface
      },
    };
    release = timersApi.install(wrappedSurface);
    render(
      <TimersWorkspace
        ctx={{ ...makeCtx('web'), onToolChange }}
        depth={{ setPush }}
      />,
    );

    // 1. Open reclaimed run-9100 -> Timeline loads, Log RPC is NOT called yet.
    await user.click(await screen.findByTestId('timer-row-timer-01'));
    await user.click(screen.getByTestId('timer-tab-runs'));
    await user.click(await screen.findByTestId('timer-run-card-run-9100'));

    expect(await screen.findByTestId('timer-run-timeline-panel')).toBeInTheDocument();
    expect(screen.getByTestId('timer-run-quiet-terminal-chip')).toHaveTextContent(/quiet_terminal ×3/i);
    expect(screen.getByTestId('timer-run-view-conversation')).toBeInTheDocument();
    expect(seenWires).toContain('server.timer.run-timeline');
    expect(seenWires).not.toContain('server.timer.run-log');

    await user.click(screen.getByTestId('timer-run-view-conversation'));
    expect(onToolChange).toHaveBeenCalledWith('claude-code');

    // 2. Open Log tab -> fetches server.timer.run-log on demand, shows [REDACTED], filters errors.
    await user.click(screen.getByTestId('timer-run-tab-log'));
    expect(await screen.findByTestId('timer-run-log-panel')).toBeInTheDocument();
    expect(seenWires).toContain('server.timer.run-log');
    expect(screen.getByTestId('timer-run-log-lines')).toHaveTextContent(/\[REDACTED\]/);
    await user.click(screen.getByTestId('timer-run-log-level-filter'));
    await user.click(await screen.findByRole('option', { name: 'Error' }));
    expect(screen.getByTestId('timer-run-log-lines')).toHaveTextContent(/Transient retry warning/);
    expect(screen.getByTestId('timer-run-log-lines')).not.toHaveTextContent(/source=native_scheduler/);

    // 3. Open pruned run-9099 -> honest pruned_locally notice.
    await user.click(screen.getByTestId('timer-run-detail-back'));
    await user.click(await screen.findByTestId('timer-run-card-run-9099'));
    expect(await screen.findByTestId('timer-run-timeline-unavailable')).toHaveTextContent(/pruned_locally/i);

    // 4. Open offline timer-02 / run-8201 -> agent_offline notice while 3-line Server summary stays visible.
    await user.click(screen.getByTestId('timer-run-detail-back'));
    await user.click(screen.getByTestId('timer-detail-back'));
    await user.click(await screen.findByTestId('timer-row-timer-02'));
    await user.click(screen.getByTestId('timer-tab-runs'));
    await user.click(await screen.findByTestId('timer-run-card-run-8201'));
    expect(await screen.findByTestId('timer-run-failure-summary')).toHaveTextContent(/provider enter refused/i);
    expect(await screen.findByTestId('timer-run-timeline-unavailable')).toHaveTextContent(/agent_offline/i);
    expect(screen.getByTestId('timer-run-open-session')).toBeInTheDocument();
  });

  it('pushes run_id onto single AppPageHeader depth in App mode (#5773)', async () => {
    const user = userEvent.setup();
    const setPush = vi.fn();
    release = timersApi.install(fixtureTimersSurface(''));
    render(<TimersWorkspace ctx={makeCtx('app')} depth={{ setPush }} />);

    await user.click(await screen.findByTestId('timer-row-timer-01'));
    await user.click(screen.getByTestId('timer-tab-runs'));
    await user.click(await screen.findByTestId('timer-run-card-run-9102'));
    expect(await screen.findByTestId('timer-run-detail-view')).toBeInTheDocument();
    expect(screen.queryByTestId('timer-run-detail-back')).toBeNull();
    expect(setPush).toHaveBeenCalledWith(expect.objectContaining({ title: 'run-9102' }));
  });

  it('preserves an orphan project_id when editing a project-owned Timer', async () => {
    const user = userEvent.setup();
    release = timersApi.install(fixtureTimersSurface(''));
    render(<TimersWorkspace ctx={makeCtx('web', [PROJECTS[1]])} />);

    await user.click(await screen.findByTestId('timer-row-timer-01'));
    await user.click(screen.getByTestId('timer-edit-button'));
    expect(await screen.findByTestId('timer-dialog')).toBeInTheDocument();
    expect(screen.getByTestId('timer-draft-owner-id')).toHaveTextContent('nession (unavailable)');
  });
});
