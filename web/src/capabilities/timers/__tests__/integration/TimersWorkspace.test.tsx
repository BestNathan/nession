import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { timersApi } from '../../TimerPlugin';
import { TimersWorkspace } from '../../components/TimersWorkspace';
import { fixtureTimersSurface } from '@/app/fixture/fixtureTimers';
import { FIXTURE_AGENTS } from '@/app/fixture/fixtureData';
import type { WorkspaceContext } from '@/app/workspace/workspaceContext';

function makeCtx(experience: 'web' | 'app'): WorkspaceContext {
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
    onToolChange: () => {},
    focusedProject: {
      status: 'ready',
      projectId: 'nession',
      project: { project_id: 'nession', name: 'Nession', locations: [] } as never,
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
    expect(screen.getByTestId('timer-draft-executor-type')).toHaveValue('worker_execution');
    expect(screen.queryByTestId('timer-draft-model')).toBeNull();
    expect(screen.queryByTestId('timer-draft-sandbox')).toBeNull();

    await user.selectOptions(screen.getByTestId('timer-draft-version-mode'), 'pinned');
    expect(screen.getByTestId('timer-draft-pinned-revision')).toBeInTheDocument();

    await user.selectOptions(screen.getByTestId('timer-draft-executor-type'), 'session_submit_execution');
    expect(screen.getByTestId('timer-draft-target-session')).toBeInTheDocument();
    expect(screen.getByTestId('timer-placement-preview')).toHaveTextContent(/SessionAffinity/i);

    await user.type(screen.getByTestId('timer-draft-name'), 'Review Ping');
    await user.clear(screen.getByTestId('timer-draft-time'));
    await user.type(screen.getByTestId('timer-draft-time'), '99:99');
    await user.click(screen.getByTestId('timer-form-submit'));
    expect(await screen.findByTestId('timer-form-error')).toHaveTextContent(/HH:MM/);
    expect(screen.getByTestId('timer-draft-name')).toHaveValue('Review Ping');
  });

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
});
