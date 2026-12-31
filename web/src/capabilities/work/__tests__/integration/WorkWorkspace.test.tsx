import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { createStore, Provider } from 'jotai';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { Agent, Session } from '@/types';
import type { WorkspaceContext } from '@/app/workspace/workspaceContext';
import type { Project } from '@/product/project/types';
import { createFixtureWorkEnvironment } from '@/app/fixture/fixtureWork';
import { workApi } from '../../WorkPlugin';
import { WorkWorkspace } from '../../components/WorkWorkspace';

const AGENT: Agent = {
  agent_id: 'agent-1',
  hostname: 'mac-studio',
  display_name: 'mac-studio',
  ip_address: '127.0.0.1',
  port: 8080,
  status: 'online',
  session_count: 2,
  last_heartbeat: '2026-12-29T10:00:00Z',
};

const SESSION_1: Session = {
  agent_id: 'agent-1',
  session_id: 'agent-1:dev',
  session_name: 'dev',
  instance_id: 'inst-dev-01',
  status: 'active',
  window_count: 1,
  attached_clients: 1,
  last_activity: '2026-12-29T10:00:00Z',
};

const SESSION_2: Session = {
  agent_id: 'agent-1',
  session_id: 'agent-1:review',
  session_name: 'review',
  instance_id: 'inst-rev-01',
  status: 'active',
  window_count: 1,
  attached_clients: 0,
  last_activity: '2026-12-29T10:00:00Z',
};

const PROJECTS: Project[] = [
  { project_id: 'project-core', name: 'Core Platform', locations: [], created_at: 1, updated_at: 1 },
  { project_id: 'project-web', name: 'Web Client', locations: [], created_at: 2, updated_at: 2 },
];

function renderWork(search = '', experience: 'web' | 'app' = 'web', projects: readonly Project[] = PROJECTS) {
  const { surface, runtime } = createFixtureWorkEnvironment(search, [AGENT], [SESSION_1, SESSION_2]);
  const uninstall = workApi.install(surface);
  const store = createStore();
  const depth = { setPush: vi.fn() };
  const ctx: WorkspaceContext = {
    session: SESSION_1,
    agent: AGENT,
    agents: [AGENT],
    domain: null,
    fileOps: null,
    experience,
    projects,
    projectsLoading: false,
    onToolChange: vi.fn(),
    workRuntime: runtime,
  };
  const view = render(
    <Provider store={store}>
      <WorkWorkspace ctx={ctx} depth={experience === 'app' ? depth : undefined} />
    </Provider>,
  );
  return { ...view, uninstall, depth, runtime };
}

describe('WorkWorkspace integration', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  it('keeps Nession, GitHub, and Current Session lists source-isolated', async () => {
    const { uninstall } = renderWork();
    await waitFor(() => expect(screen.getByTestId('nession-work-list')).toBeInTheDocument());
    expect(screen.getByText('Stabilize Session reconnect scroll buffer')).toBeInTheDocument();
    expect(screen.getByText('Core Platform')).toBeInTheDocument();
    expect(screen.queryByText('project-core')).not.toBeInTheDocument();
    expect(screen.queryByTestId('github-work-list')).not.toBeInTheDocument();

    fireEvent.click(screen.getByTestId('work-source-tab-github'));
    await waitFor(() => expect(screen.getByTestId('github-work-list')).toBeInTheDocument());
    expect(screen.getByText('Work V1: pure-reference multi-source Work capability')).toBeInTheDocument();
    expect(screen.queryByTestId('nession-work-list')).not.toBeInTheDocument();

    fireEvent.click(screen.getByTestId('work-source-tab-session'));
    await waitFor(() => expect(screen.getByTestId('current-session-bindings')).toBeInTheDocument());
    await waitFor(() =>
      expect(screen.getByText('Work V1: pure-reference multi-source Work capability')).toBeInTheDocument(),
    );
    uninstall();
  });

  it('renders degraded reference placeholder when GitHub is offline without blocking Nession', async () => {
    const { uninstall } = renderWork('?work=github-offline');
    fireEvent.click(screen.getByTestId('work-source-tab-github'));
    await waitFor(() => expect(screen.getByTestId('github-work-error')).toBeInTheDocument());

    fireEvent.click(screen.getByTestId('work-source-tab-session'));
    await waitFor(() => expect(screen.getByTestId('degraded-ref-placeholder')).toBeInTheDocument());
    expect(
      screen.getByText('Binding is preserved without showing stale cached content.'),
    ).toBeInTheDocument();
    expect(screen.queryByText('Work V1: pure-reference multi-source Work capability')).not.toBeInTheDocument();

    fireEvent.click(screen.getByTestId('work-source-tab-nession'));
    await waitFor(() => expect(screen.getByTestId('nession-work-list')).toBeInTheDocument());
    expect(screen.getByText('Stabilize Session reconnect scroll buffer')).toBeInTheDocument();
    uninstall();
  });

  it('supports Native create and delete while preserving Sessions', async () => {
    const { uninstall } = renderWork();
    await waitFor(() => expect(screen.getByText('Stabilize Session reconnect scroll buffer')).toBeInTheDocument());

    fireEvent.click(screen.getByTestId('work-new-button'));
    fireEvent.change(screen.getByTestId('work-form-title'), {
      target: { value: 'Add Work binding retry' },
    });
    fireEvent.click(screen.getByTestId('work-form-submit'));
    await waitFor(() => expect(screen.getByTestId('work-detail-view')).toBeInTheDocument());
    await waitFor(() => expect(screen.getByText('Add Work binding retry')).toBeInTheDocument());

    fireEvent.click(screen.getByTestId('work-delete-button'));
    expect(screen.getByTestId('work-delete-confirm')).toBeInTheDocument();
    fireEvent.click(screen.getByTestId('work-confirm-delete-button'));
    await waitFor(() => expect(screen.getByTestId('nession-work-list')).toBeInTheDocument());
    expect(screen.queryByText('Add Work binding retry')).not.toBeInTheDocument();
    uninstall();
  });

  it('enforces Flow B prompt confirmation and fails closed when Coding Agent is busy', async () => {
    const busyView = renderWork('?work=agent-busy');
    fireEvent.click(screen.getByTestId('work-source-tab-github'));
    await waitFor(() => expect(screen.getByText('Clarify Session offline vs exited badge copy')).toBeInTheDocument());
    fireEvent.click(screen.getByText('Clarify Session offline vs exited badge copy'));
    await waitFor(() => expect(screen.getByTestId('work-detail-view')).toBeInTheDocument());
    expect(screen.getByText('Associated Sessions (0)')).toBeInTheDocument();

    fireEvent.click(screen.getByTestId('work-action-dispatch'));
    await waitFor(() => expect(screen.getByTestId('wd-provider')).not.toBeDisabled());
    expect(screen.getByTestId('work-dispatch-submit')).toBeDisabled();
    fireEvent.click(screen.getByTestId('wd-confirm-checkbox'));
    fireEvent.click(screen.getByTestId('work-dispatch-submit'));
    await waitFor(() => expect(screen.getByTestId('dispatch-receipt')).toBeInTheDocument());
    expect(screen.getByTestId('dispatch-receipt').textContent).toContain('Refused (runtime_busy)');
    expect(screen.getByText('Associated Sessions (0)')).toBeInTheDocument();
    busyView.uninstall();
    busyView.unmount();

    const okView = renderWork();
    fireEvent.click(screen.getByTestId('work-source-tab-github'));
    await waitFor(() => expect(screen.getByText('Clarify Session offline vs exited badge copy')).toBeInTheDocument());
    fireEvent.click(screen.getByText('Clarify Session offline vs exited badge copy'));
    await waitFor(() => expect(screen.getByTestId('work-detail-view')).toBeInTheDocument());
    fireEvent.click(screen.getByTestId('work-action-dispatch'));
    await waitFor(() => expect(screen.getByTestId('wd-provider')).not.toBeDisabled());
    fireEvent.click(screen.getByTestId('wd-confirm-checkbox'));
    fireEvent.click(screen.getByTestId('work-dispatch-submit'));
    await waitFor(() => expect(screen.getByTestId('dispatch-receipt')).toBeInTheDocument());
    expect(screen.getByTestId('dispatch-receipt').textContent).toContain('Accepted (req_mock_001)');
    await waitFor(() => expect(screen.getByText('Associated Sessions (1)')).toBeInTheDocument());
    okView.uninstall();
  });

  it('registers App depth push for detail screen', async () => {
    const { depth, uninstall } = renderWork('', 'app');
    await waitFor(() => expect(screen.getByText('Stabilize Session reconnect scroll buffer')).toBeInTheDocument());
    fireEvent.click(screen.getByText('Stabilize Session reconnect scroll buffer'));
    await waitFor(() => expect(screen.getByTestId('work-detail-view')).toBeInTheDocument());
    expect(depth.setPush).toHaveBeenCalledWith(
      expect.objectContaining({ title: 'Work detail', backLabel: 'Back to Work' }),
    );
    uninstall();
  });

  it('supports Native edit, Flow A-1 duplicate guard/unbind, and Flow A-2 auto-bind', async () => {
    const { uninstall } = renderWork();
    await waitFor(() => expect(screen.getByText('Stabilize Session reconnect scroll buffer')).toBeInTheDocument());
    fireEvent.click(screen.getByText('Stabilize Session reconnect scroll buffer'));
    await waitFor(() => expect(screen.getByTestId('work-edit-button')).toBeInTheDocument());

    fireEvent.click(screen.getByTestId('work-edit-button'));
    fireEvent.change(screen.getByTestId('work-form-title'), {
      target: { value: 'Stabilize Session scroll buffer (edited)' },
    });
    fireEvent.click(screen.getByTestId('work-form-submit'));
    await waitFor(() =>
      expect(screen.getByText('Stabilize Session scroll buffer (edited)')).toBeInTheDocument(),
    );
    expect(screen.getByText('Associated Sessions (1)')).toBeInTheDocument();

    fireEvent.click(screen.getByTestId('work-action-bind'));
    fireEvent.click(screen.getByTestId('work-bind-submit'));
    await waitFor(() => expect(screen.getByTestId('dispatch-receipt')).toBeInTheDocument());
    expect(screen.getByTestId('dispatch-receipt').textContent).toContain('Duplicate binding refused');

    fireEvent.click(screen.getByTestId('work-action-new-session'));
    fireEvent.change(screen.getByTestId('wns-name'), { target: { value: 'flow-a2-dev' } });
    fireEvent.click(screen.getByTestId('work-new-session-submit'));
    await waitFor(() => expect(screen.getByText('Associated Sessions (2)')).toBeInTheDocument());

    const unbindButtons = screen.getAllByText('Unbind');
    fireEvent.click(unbindButtons[0]);
    await waitFor(() => expect(screen.getByText('Associated Sessions (1)')).toBeInTheDocument());
    uninstall();
  });

  it('selects and clears optional Project via ProjectSelect and preserves orphan project_id', async () => {
    const user = userEvent.setup();
    const { uninstall } = renderWork('', 'web', [PROJECTS[1]]);
    await waitFor(() => expect(screen.getByText('Stabilize Session reconnect scroll buffer')).toBeInTheDocument());
    fireEvent.click(screen.getByText('Stabilize Session reconnect scroll buffer'));
    await waitFor(() => expect(screen.getByTestId('work-detail-view')).toBeInTheDocument());
    expect(screen.getByText('project-core')).toBeInTheDocument();

    fireEvent.click(screen.getByTestId('work-edit-button'));
    expect(screen.getByTestId('work-form-project')).toHaveTextContent('project-core (unavailable)');

    await user.click(screen.getByTestId('work-form-project'));
    await user.click(await screen.findByRole('option', { name: 'Web Client' }));
    fireEvent.click(screen.getByTestId('work-form-submit'));
    await waitFor(() => expect(screen.getByTestId('work-detail-view')).toBeInTheDocument());
    expect(screen.getByText('Web Client')).toBeInTheDocument();

    fireEvent.click(screen.getByTestId('work-edit-button'));
    await user.click(screen.getByTestId('work-form-project'));
    await user.click(await screen.findByRole('option', { name: 'No Project' }));
    fireEvent.click(screen.getByTestId('work-form-submit'));
    await waitFor(() => expect(screen.getByTestId('work-detail-view')).toBeInTheDocument());
    expect(screen.queryByText('Web Client')).not.toBeInTheDocument();
    uninstall();
  });
});
