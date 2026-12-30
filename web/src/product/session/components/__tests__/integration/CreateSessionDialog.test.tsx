import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { Agent } from '@/types';

// Feature singletons are mocked: the dialog now talks to sessionsApi/envApi
// instead of a WebSocketService instance.
const { createSessionMock, listEnvFilesMock } = vi.hoisted(() => ({
  createSessionMock: vi.fn(),
  listEnvFilesMock: vi.fn(),
}));
vi.mock('@/product/session', () => ({
  sessionsApi: { createSession: createSessionMock },
}));
// Partial mock. The barrel now also exports the capability's components, and
// this dialog renders `EnvFileMultiSelect` from it — so a mock supplying only
// `envApi` leaves the component undefined. Spreading the real module keeps it
// real, which is what these tests had when it was deep-imported, and keeps the
// mock correct as the barrel grows.
vi.mock('@/capabilities/env', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@/capabilities/env')>()),
  envApi: { listEnvFiles: listEnvFilesMock },
}));

// Mock the ui/dialog module to render content directly (no portal)
vi.mock('@/components/ui/dialog', () => ({
  Dialog: ({ children, open }: { children: React.ReactNode; open: boolean }) =>
    open ? <div data-testid="dialog">{children}</div> : null,
  DialogContent: ({ children }: { children: React.ReactNode }) => <div>{children}</div>,
  DialogHeader: ({ children }: { children: React.ReactNode }) => <div>{children}</div>,
  DialogBody: ({ children }: { children: React.ReactNode }) => <div>{children}</div>,
  DialogTitle: ({ children }: { children: React.ReactNode }) => <h2>{children}</h2>,
  DialogFooter: ({ children }: { children: React.ReactNode }) => <div>{children}</div>,
}));

// Now import the component (after the mocks are set up)
// We need to dynamically import because the mocks must be in place first
let CreateSessionDialogModule: typeof import('@/product/session/components/CreateSessionDialog');
beforeEach(async () => {
  CreateSessionDialogModule = await import('@/product/session/components/CreateSessionDialog');
  createSessionMock.mockReset();
  createSessionMock.mockResolvedValue({ success: true });
  listEnvFilesMock.mockReset();
  listEnvFilesMock.mockResolvedValue({ files: [] });
});

function makeAgent(overrides: Partial<Agent> = {}): Agent {
  return {
    agent_id: 'agent-1',
    hostname: 'server-01',
    ip_address: '10.0.0.1',
    port: 8080,
    status: 'online',
    session_count: 0,
    last_heartbeat: new Date().toISOString(),
    ...overrides,
  };
}

describe('CreateSessionDialog', () => {
  // ── Rendering ─────────────────────────────────────────────────────────

  it('renders dialog when open', async () => {
    const { CreateSessionDialog } = CreateSessionDialogModule;
    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={[makeAgent()]}
        onCreated={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText('Create Session')).toBeInTheDocument();
    });
  });

  it('does not render when closed', async () => {
    const { CreateSessionDialog } = CreateSessionDialogModule;
    render(
      <CreateSessionDialog
        isOpen={false}
        onClose={vi.fn()}
        agents={[makeAgent()]}
        onCreated={vi.fn()}
      />,
    );

    expect(screen.queryByText('Create Session')).not.toBeInTheDocument();
  });

  it('has Cancel and Create buttons', async () => {
    const { CreateSessionDialog } = CreateSessionDialogModule;
    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={[makeAgent()]}
        onCreated={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Cancel' })).toBeInTheDocument();
      expect(screen.getByRole('button', { name: 'Create' })).toBeInTheDocument();
    });
  });

  it('has session name input', async () => {
    const { CreateSessionDialog } = CreateSessionDialogModule;
    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={[makeAgent()]}
        onCreated={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(screen.getByPlaceholderText('my-session')).toBeInTheDocument();
    });
  });

  it('loads env files when opened', async () => {
    listEnvFilesMock.mockResolvedValueOnce({
      files: [{ file_id: 'env-1', name: 'prod.env' }],
    });
    const { CreateSessionDialog } = CreateSessionDialogModule;
    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={[makeAgent()]}
        onCreated={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(listEnvFilesMock).toHaveBeenCalled();
      expect(screen.getByText('prod.env')).toBeInTheDocument();
    });
  });

  it('calls onClose when Cancel clicked', async () => {
    const user = userEvent.setup();
    const { CreateSessionDialog } = CreateSessionDialogModule;
    const onClose = vi.fn();

    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={onClose}
        agents={[makeAgent()]}
        onCreated={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Cancel' })).toBeInTheDocument();
    });

    await user.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(onClose).toHaveBeenCalled();
  });

  it('disables Create button when no online agents', async () => {
    const { CreateSessionDialog } = CreateSessionDialogModule;

    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={[makeAgent({ status: 'offline' })]}
        onCreated={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Create' })).toBeDisabled();
    });
  });

  // ── Form submission: success ──────────────────────────────────────────

  it('creates session successfully and calls onCreated + onClose', async () => {
    const user = userEvent.setup();
    const { CreateSessionDialog } = CreateSessionDialogModule;
    const onCreated = vi.fn();
    const onClose = vi.fn();

    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={onClose}
        agents={[makeAgent()]}
        onCreated={onCreated}
      />,
    );

    await waitFor(() => {
      expect(screen.getByPlaceholderText('my-session')).toBeInTheDocument();
    });

    await user.type(screen.getByPlaceholderText('my-session'), 'my-session');
    await user.click(screen.getByRole('button', { name: 'Create' }));

    await waitFor(() => {
      expect(createSessionMock).toHaveBeenCalledWith('agent-1', 'my-session', []);
      expect(onCreated).toHaveBeenCalled();
      expect(onClose).toHaveBeenCalled();
    });
  });

  it('hands the created Session id to onCreated, not only a signal (#1082)', async () => {
    // The response carries the identity and the caller needs it: a caller that
    // receives only "something was created" has to find the new Session again
    // in a later list, which means guessing. Passed through verbatim.
    createSessionMock.mockResolvedValueOnce({
      success: true,
      session_id: 'agent-1:fresh',
    });
    const user = userEvent.setup();
    const { CreateSessionDialog } = CreateSessionDialogModule;
    const onCreated = vi.fn();

    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={[makeAgent()]}
        onCreated={onCreated}
      />,
    );

    await waitFor(() => {
      expect(screen.getByPlaceholderText('my-session')).toBeInTheDocument();
    });
    await user.type(screen.getByPlaceholderText('my-session'), 'my-session');
    await user.click(screen.getByRole('button', { name: 'Create' }));

    await waitFor(() => {
      expect(onCreated).toHaveBeenCalledWith('agent-1:fresh');
    });
  });

  // ── Form submission: failure ──────────────────────────────────────────

  it('shows error when createSession returns success=false', async () => {
    const user = userEvent.setup();
    const { CreateSessionDialog } = CreateSessionDialogModule;
    createSessionMock.mockResolvedValueOnce({
      success: false,
      error: 'Agent is offline',
    });

    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={[makeAgent()]}
        onCreated={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(screen.getByPlaceholderText('my-session')).toBeInTheDocument();
    });

    await user.type(screen.getByPlaceholderText('my-session'), 'test');
    await user.click(screen.getByRole('button', { name: 'Create' }));

    await waitFor(() => {
      expect(screen.getByText('Agent is offline')).toBeInTheDocument();
    });
  });

  it('shows error when createSession throws', async () => {
    const user = userEvent.setup();
    const { CreateSessionDialog } = CreateSessionDialogModule;
    createSessionMock.mockRejectedValueOnce(new Error('Network error'));

    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={[makeAgent()]}
        onCreated={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(screen.getByPlaceholderText('my-session')).toBeInTheDocument();
    });

    await user.type(screen.getByPlaceholderText('my-session'), 'test');
    await user.click(screen.getByRole('button', { name: 'Create' }));

    await waitFor(() => {
      expect(screen.getByText('Network error')).toBeInTheDocument();
    });
  });

  it('shows generic error when createSession throws non-Error', async () => {
    const user = userEvent.setup();
    const { CreateSessionDialog } = CreateSessionDialogModule;
    createSessionMock.mockRejectedValueOnce('unknown');

    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={[makeAgent()]}
        onCreated={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(screen.getByPlaceholderText('my-session')).toBeInTheDocument();
    });

    await user.type(screen.getByPlaceholderText('my-session'), 'test');
    await user.click(screen.getByRole('button', { name: 'Create' }));

    await waitFor(() => {
      expect(screen.getByText('Failed to create session')).toBeInTheDocument();
    });
  });

  // ── Validation ────────────────────────────────────────────────────────

  it('shows error for empty session name', async () => {
    const user = userEvent.setup();
    const { CreateSessionDialog } = CreateSessionDialogModule;

    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={[makeAgent()]}
        onCreated={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Create' })).toBeInTheDocument();
    });

    await user.click(screen.getByRole('button', { name: 'Create' }));

    await waitFor(() => {
      expect(screen.getByText('Session name is required')).toBeInTheDocument();
    });
    expect(createSessionMock).not.toHaveBeenCalled();
  });

  it('shows error for invalid session name characters', async () => {
    const user = userEvent.setup();
    const { CreateSessionDialog } = CreateSessionDialogModule;

    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={[makeAgent()]}
        onCreated={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(screen.getByPlaceholderText('my-session')).toBeInTheDocument();
    });

    await user.type(screen.getByPlaceholderText('my-session'), 'bad name!');
    await user.click(screen.getByRole('button', { name: 'Create' }));

    await waitFor(() => {
      expect(screen.getByText(/lowercase/)).toBeInTheDocument();
    });
    expect(createSessionMock).not.toHaveBeenCalled();
  });

  it('accepts session name with hyphens and dots', async () => {
    const user = userEvent.setup();
    const { CreateSessionDialog } = CreateSessionDialogModule;

    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={[makeAgent()]}
        onCreated={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(screen.getByPlaceholderText('my-session')).toBeInTheDocument();
    });

    await user.type(screen.getByPlaceholderText('my-session'), 'my-app.v2');
    await user.click(screen.getByRole('button', { name: 'Create' }));

    await waitFor(() => {
      expect(createSessionMock).toHaveBeenCalledWith('agent-1', 'my-app.v2', []);
    });
  });

  // ── Loading state ─────────────────────────────────────────────────────

  it('shows "Creating..." and disables buttons during submission', async () => {
    const user = userEvent.setup();
    const { CreateSessionDialog } = CreateSessionDialogModule;
    // Never resolves so we can inspect the loading state
    createSessionMock.mockImplementationOnce(() => new Promise(() => {}));

    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={[makeAgent()]}
        onCreated={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(screen.getByPlaceholderText('my-session')).toBeInTheDocument();
    });

    await user.type(screen.getByPlaceholderText('my-session'), 'test');
    await user.click(screen.getByRole('button', { name: 'Create' }));

    await waitFor(() => {
      expect(screen.getByText('Creating...')).toBeInTheDocument();
      expect(screen.getByRole('button', { name: 'Cancel' })).toBeDisabled();
    });
  });

  // ── preselectedAgentId ────────────────────────────────────────────────

  it('preselects agent when preselectedAgentId is provided', async () => {
    const { CreateSessionDialog } = CreateSessionDialogModule;

    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={[makeAgent({ agent_id: 'agent-1' }), makeAgent({ agent_id: 'agent-2' })]}
        preselectedAgentId="agent-2"
        onCreated={vi.fn()}
      />,
    );

    await waitFor(() => {
      // The Create button should be enabled because agent-2 is online
      expect(screen.getByRole('button', { name: 'Create' })).not.toBeDisabled();
    });
  });

  // ── State reset on reopen ─────────────────────────────────────────────

  it('resets error state when dialog is reopened', async () => {
    const user = userEvent.setup();
    const { CreateSessionDialog } = CreateSessionDialogModule;

    const { rerender } = render(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={[makeAgent()]}
        onCreated={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Create' })).toBeInTheDocument();
    });

    // Trigger validation error
    await user.click(screen.getByRole('button', { name: 'Create' }));
    await waitFor(() => {
      expect(screen.getByText('Session name is required')).toBeInTheDocument();
    });

    // Close and reopen
    rerender(
      <CreateSessionDialog
        isOpen={false}
        onClose={vi.fn()}
        agents={[makeAgent()]}
        onCreated={vi.fn()}
      />,
    );
    rerender(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={[makeAgent()]}
        onCreated={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(screen.queryByText('Session name is required')).not.toBeInTheDocument();
    });
  });
});

// ── Project Existing-location path (#3025) ─────────────────────────────

const PROJECT: import('@/product/project/types').Project = {
  project_id: 'project-123e4567-e89b-42d3-a456-426614174000',
  name: 'Nession',
  locations: [
    {
      location_id: 'loc-123e4567-e89b-42d3-a456-426614174001',
      project_id: 'project-123e4567-e89b-42d3-a456-426614174000',
      name: 'nession',
      is_default: true,
      kind: {
        type: 'existing',
        agent_id: 'macbook',
        path: '/Users/nathan/code/nession',
      },
      checkout_policy: {
        default_mode: 'direct',
        root_protection: 'none',
        fetch_before_worktree: false,
      },
      created_at: 1,
      updated_at: 2,
    },
  ],
  created_at: 1,
  updated_at: 2,
};

describe('CreateSessionDialog Project mode', () => {
  const envFile = (name: string) => ({
    name,
    source: 'server' as const,
    size: 5,
    modified: 0,
    var_count: 2,
  });
  const PROJECT_WITH_DEFAULTS: import('@/product/project/types').Project = {
    ...PROJECT,
    session_defaults: {
      shell: null,
      env_profile_ids: ['shared.env'],
      sandbox_policy_ref: null,
    },
  };

  it('previews and submits the Project defaults in inherit mode', async () => {
    const user = userEvent.setup();
    const { CreateSessionDialog } = CreateSessionDialogModule;
    listEnvFilesMock.mockResolvedValue({ files: [envFile('shared.env')] });

    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={[makeAgent({ agent_id: 'macbook', hostname: 'macbook' })]}
        onCreated={vi.fn()}
        project={PROJECT_WITH_DEFAULTS}
      />,
    );

    await user.type(screen.getByLabelText('Session Name'), 'inherited');
    await waitFor(() => {
      expect(screen.getByTestId('env-effective-item-0')).toHaveTextContent('shared.env');
    });
    expect(screen.getByTestId('env-effective-origin')).toHaveTextContent(
      'From Project defaults',
    );

    await user.click(screen.getByTestId('create-session-submit'));
    await waitFor(() => {
      expect(createSessionMock).toHaveBeenCalledWith('macbook', 'inherited', [], {
        workingDir: '/Users/nathan/code/nession',
        projectId: PROJECT.project_id,
        locationId: PROJECT.locations[0].location_id,
        checkout: { mode: 'direct' },
        envSelectionMode: 'inherit',
      });
    });
  });

  it('sends an explicit custom replacement in selection order', async () => {
    const user = userEvent.setup();
    const { CreateSessionDialog } = CreateSessionDialogModule;
    listEnvFilesMock.mockResolvedValue({
      files: [envFile('shared.env'), envFile('explicit.env')],
    });

    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={[makeAgent({ agent_id: 'macbook', hostname: 'macbook' })]}
        onCreated={vi.fn()}
        project={PROJECT_WITH_DEFAULTS}
      />,
    );

    await user.type(screen.getByLabelText('Session Name'), 'custom');
    await user.click(screen.getByTestId('env-mode-custom'));
    expect(screen.getByTestId('env-effective-origin')).toHaveTextContent(
      'Explicit replacement',
    );
    await user.click(screen.getByText('explicit.env'));
    await waitFor(() => {
      expect(screen.getByTestId('env-effective-item-0')).toHaveTextContent('explicit.env');
    });

    await user.click(screen.getByTestId('create-session-submit'));
    await waitFor(() => {
      expect(createSessionMock).toHaveBeenCalledWith(
        'macbook',
        'custom',
        [{ name: 'explicit.env', source: 'server' }],
        {
          workingDir: '/Users/nathan/code/nession',
          projectId: PROJECT.project_id,
          locationId: PROJECT.locations[0].location_id,
          checkout: { mode: 'direct' },
          envSelectionMode: 'replace',
        },
      );
    });
  });

  it('sends an explicit empty replacement in none mode', async () => {
    const user = userEvent.setup();
    const { CreateSessionDialog } = CreateSessionDialogModule;
    listEnvFilesMock.mockResolvedValue({ files: [envFile('shared.env')] });

    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={[makeAgent({ agent_id: 'macbook', hostname: 'macbook' })]}
        onCreated={vi.fn()}
        project={PROJECT_WITH_DEFAULTS}
      />,
    );

    await user.type(screen.getByLabelText('Session Name'), 'no-env');
    await user.click(screen.getByTestId('env-mode-none'));
    expect(screen.getByTestId('env-effective-origin')).toHaveTextContent('Explicit empty');
    expect(screen.getByTestId('env-effective-empty')).toBeInTheDocument();

    await user.click(screen.getByTestId('create-session-submit'));
    await waitFor(() => {
      expect(createSessionMock).toHaveBeenCalledWith('macbook', 'no-env', [], {
        workingDir: '/Users/nathan/code/nession',
        projectId: PROJECT.project_id,
        locationId: PROJECT.locations[0].location_id,
        checkout: { mode: 'direct' },
        envSelectionMode: 'replace',
      });
    });
  });

  it('blocks creation when an inherited reference is missing', async () => {
    const user = userEvent.setup();
    const { CreateSessionDialog } = CreateSessionDialogModule;
    listEnvFilesMock.mockResolvedValue({ files: [] });

    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={[makeAgent({ agent_id: 'macbook', hostname: 'macbook' })]}
        onCreated={vi.fn()}
        project={{
          ...PROJECT,
          session_defaults: {
            shell: null,
            env_profile_ids: ['missing.env'],
            sandbox_policy_ref: null,
          },
        }}
      />,
    );

    await user.type(screen.getByLabelText('Session Name'), 'missing-default');
    await screen.findByTestId('env-effective-missing-0');
    await user.click(screen.getByTestId('create-session-submit'));

    await waitFor(() => {
      expect(screen.getByTestId('create-session-error')).toHaveTextContent(
        'Cannot create Session: missing.env unavailable',
      );
    });
    expect(createSessionMock).not.toHaveBeenCalled();
  });

  it('requires a custom selection or an explicit none choice', async () => {
    const user = userEvent.setup();
    const { CreateSessionDialog } = CreateSessionDialogModule;

    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={[makeAgent({ agent_id: 'macbook', hostname: 'macbook' })]}
        onCreated={vi.fn()}
        project={PROJECT_WITH_DEFAULTS}
      />,
    );

    await user.type(screen.getByLabelText('Session Name'), 'empty-custom');
    await user.click(screen.getByTestId('env-mode-custom'));
    await user.click(screen.getByTestId('create-session-submit'));

    await waitFor(() => {
      expect(screen.getByTestId('create-session-error')).toHaveTextContent(
        'Select at least one ENV file, or choose No environment.',
      );
    });
    expect(createSessionMock).not.toHaveBeenCalled();
  });

  it('creates with the declared location and project_id', async () => {
    const user = userEvent.setup();
    const onCreated = vi.fn();
    const onClose = vi.fn();
    const { CreateSessionDialog } = CreateSessionDialogModule;

    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={onClose}
        agents={[makeAgent({ agent_id: 'macbook', hostname: 'macbook' })]}
        onCreated={onCreated}
        project={PROJECT}
      />,
    );

    await user.type(screen.getByLabelText('Session Name'), 'project-session');
    await user.click(screen.getByTestId('create-session-submit'));

    await waitFor(() => {
      expect(createSessionMock).toHaveBeenCalledWith(
        'macbook',
        'project-session',
        [],
        {
          workingDir: '/Users/nathan/code/nession',
          projectId: PROJECT.project_id,
          locationId: PROJECT.locations[0].location_id,
          checkout: { mode: 'direct' },
          envSelectionMode: 'inherit',
        },
      );
    });
    expect(onCreated).toHaveBeenCalled();
    expect(onClose).toHaveBeenCalled();
  });

  it('refuses an offline Existing Location instead of falling back', async () => {
    const { CreateSessionDialog } = CreateSessionDialogModule;
    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={[makeAgent({ agent_id: 'macbook', status: 'offline' })]}
        onCreated={vi.fn()}
        project={PROJECT}
      />,
    );

    expect(screen.getByTestId('project-location-offline')).toBeInTheDocument();
    expect(screen.getByTestId('create-session-submit')).toBeDisabled();
    expect(createSessionMock).not.toHaveBeenCalled();
  });

  it('uses the content-sized multi-line Select for Existing Locations', () => {
    const { CreateSessionDialog } = CreateSessionDialogModule;
    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={[makeAgent({ agent_id: 'macbook', hostname: 'macbook' })]}
        onCreated={vi.fn()}
        project={PROJECT}
      />,
    );

    const trigger = screen.getByTestId('project-location-trigger');
    expect(trigger).toHaveAttribute('data-size', 'content');
    // The content variant drops the single-line height and nowrap contract;
    // the selected Agent/path/status lines set the control's height.
    expect(trigger.className).toContain('whitespace-normal');
    expect(trigger.className).not.toContain('whitespace-nowrap');
    expect(trigger.className).not.toContain('h-8');
    expect(screen.getByTestId('project-location-path')).toHaveTextContent(
      '/Users/nathan/code/nession',
    );
  });

  it('explains a Project with no Existing Location', () => {
    const { CreateSessionDialog } = CreateSessionDialogModule;
    render(
      <CreateSessionDialog
        isOpen={true}
        onClose={vi.fn()}
        agents={[makeAgent()]}
        onCreated={vi.fn()}
        project={{ ...PROJECT, locations: [] }}
      />,
    );
    expect(screen.getAllByText(/No Existing Location/).length).toBeGreaterThan(0);
    expect(screen.getByTestId('create-session-submit')).toBeDisabled();
  });
});
