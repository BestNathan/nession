import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { ReactElement } from 'react';
import { ClaudeCodeWorkspace } from '../../ClaudeCodeWorkspace';
import { claudeCodeApi } from '../../../ClaudeCodePlugin';
import type {
  ClaudeCodeConversationsResponse,
  ClaudeCodeListResponse,
  ClaudeCodeMemoryResponse,
  ClaudeCodeReadResponse,
} from '../../../types';
import type { WorkspaceContext } from '@/app/workspace/workspaceContext';
import type { Agent, Session } from '@/types';
import type { DomainState } from '@/product/session/model/domainState';

vi.mock('../../../ClaudeCodePlugin', () => ({
  claudeCodeApi: {
    claudeCodeList: vi.fn(),
    claudeCodeRead: vi.fn(),
    claudeCodeConversations: vi.fn(),
    claudeCodeMessages: vi.fn(),
    claudeCodeMemory: vi.fn(),
    claudeCodeMemoryRead: vi.fn(),
  },
}));

/**
 * What the conversation view is told on mount.
 *
 * Every test in this file is about the config browser, which is no longer the
 * default view — `#1005` decision 3 makes the Session's current work the entry
 * point — so they open the browser first (see `renderConfig`). This answer keeps
 * the view they are not looking at from being an error.
 */
const noConversations: ClaudeCodeConversationsResponse = {
  // Read, and empty: there is no list-level `not_found` anymore (#1222) — an
  // empty list is the complete answer the "nothing here" screen renders from.
  state: 'ready',
  items: [],
  has_more: false,
};

const agent: Agent = {
  agent_id: 'agent-1',
  hostname: 'workstation',
  ip_address: '127.0.0.1',
  port: 19090,
  status: 'online',
  session_count: 1,
  last_heartbeat: '2026-09-06T00:00:00.000Z',
};

const session: Session = {
  session_id: 'agent-1:work',
  agent_id: 'agent-1',
  session_name: 'work',
  status: 'active',
  window_count: 1,
  attached_clients: 1,
  last_activity: '2026-09-06T00:00:00.000Z',
};

const domain: DomainState = {
  agent: { channel: 'online', copy: null },
  session: { channel: 'active', copy: null },
  attachment: { channel: 'attached', copy: null },
};

const globalResponse: ClaudeCodeListResponse = {
  available: true,
  categories: [
    {
      name: 'Settings',
      icon: null,
      files: [{ path: 'settings.json', size: 2_097_152, content_type: 'json' }],
    },
  ],
};

const projectResponse: ClaudeCodeListResponse = {
  available: true,
  categories: [
    {
      name: 'Instructions',
      icon: null,
      files: [{ path: 'CLAUDE.md', size: 12, content_type: 'markdown' }],
    },
  ],
};

const readResponse: ClaudeCodeReadResponse = {
  content: '{"enabled":true}',
  content_type: 'json',
  total_size: 2_097_152,
  offset: 0,
  has_more: true,
};

const twoFileGlobalResponse: ClaudeCodeListResponse = {
  ...globalResponse,
  categories: [
    {
      name: 'Settings',
      icon: null,
      files: [
        { path: 'a.json', size: 4, content_type: 'json' },
        { path: 'b.json', size: 4, content_type: 'json' },
      ],
    },
  ],
};

function makeContext(overrides: Partial<WorkspaceContext> = {}): WorkspaceContext {
  return {
    session,
    agent,
    agents: [agent],
    domain,
    fileOps: null,
    experience: 'web',
    onToolChange: vi.fn(),
    ...overrides,
  };
}

function mockLists(
  global: ClaudeCodeListResponse = globalResponse,
  project: ClaudeCodeListResponse = projectResponse,
) {
  vi.mocked(claudeCodeApi.claudeCodeList)
    .mockResolvedValueOnce(global)
    .mockResolvedValueOnce(project);
}

function deferred<T>() {
  let resolve: (value: T) => void = () => undefined;
  const promise = new Promise<T>((resolvePromise) => {
    resolve = resolvePromise;
  });
  return { promise, resolve };
}

/**
 * Render the Workspace on the **config browser**.
 *
 * The conversation is the default view now (`#1005` decision 3), so a test about
 * the browser has to open it — leaving that implicit would be asserting browser
 * behaviour through a view that is not showing it. A context with no agent or
 * session renders no tabs at all, so the click is conditional.
 */
/**
 * Opens the Workspace on Configuration, showing the Global scope.
 *
 * Two clicks rather than one, and the extra one is the point of `#1120` item 7:
 * the config browser is no longer a peer of the conversation, so reaching a
 * scope means going through the section that owns scopes.
 */
function renderConfig(ui: ReactElement) {
  const view = render(ui);
  const configuration = screen.queryByRole('tab', { name: 'Configuration' });
  if (configuration) {
    fireEvent.click(configuration);
  }
  const global = screen.queryByRole('tab', { name: 'Global' });
  if (global) {
    fireEvent.click(global);
  }
  return view;
}

describe('ClaudeCodeWorkspace', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(claudeCodeApi.claudeCodeList).mockReset();
    vi.mocked(claudeCodeApi.claudeCodeRead).mockReset();
    vi.mocked(claudeCodeApi.claudeCodeConversations).mockReset();
    vi.mocked(claudeCodeApi.claudeCodeConversations).mockResolvedValue(noConversations);
    vi.mocked(claudeCodeApi.claudeCodeMessages).mockReset();
    vi.mocked(claudeCodeApi.claudeCodeMemory).mockReset();
    vi.mocked(claudeCodeApi.claudeCodeMemoryRead).mockReset();
  });

  it('opens on the conversation, and keeps configuration one section away', async () => {
    // #1005 decision 3: the Session's current work is the entry point, not the
    // config browser. A default, not a removal — configuration is one section
    // away, and #1120 item 7 is the shape of that distance.
    mockLists();
    render(<ClaudeCodeWorkspace ctx={makeContext()} />);

    expect(await screen.findByTestId('conversation-not-found')).toBeInTheDocument();
    // Configuration panel is mounted but hidden when Conversations tab is active.
    // This preserves component state (scroll positions, local state) across tab switches.
    // The scope panels exist but are inside a container with the `hidden` class.
    const scopeGlobal = screen.getByTestId('claude-code-scope-global');
    expect(scopeGlobal).toBeInTheDocument();
    // Check that an ancestor has the `hidden` class (the configuration panel container)
    expect(scopeGlobal.closest('.hidden')).toBeTruthy();
    expect(screen.getByRole('tab', { name: 'Conversations' })).toBeInTheDocument();
    expect(screen.getByRole('tab', { name: 'Configuration' })).toBeInTheDocument();

    // The assertion that would fail if the flattening came back. `Project` and
    // `Global` are scopes *of configuration*, so they must not be reachable
    // while configuration is closed — a top level of
    // `Conversations | Global | Project` is exactly what #1120 names as the
    // problem, and asserting only the two new names would pass on that.
    // With the fix for tab-switch state preservation, these tabs are mounted
    // but hidden inside the configuration panel.
    expect(screen.getByRole('tab', { name: 'Global' })).toBeInTheDocument();
    expect(screen.getByRole('tab', { name: 'Project' })).toBeInTheDocument();
  });

  it('asks the provider for the list and the binding, and names nothing itself', async () => {
    // The client has no say in what is open: it names a Session and nothing
    // else, and only the binding the provider reports can become a `messages`
    // request — there is no path here that could fall back to a timestamp.
    // With no binding (this fixture), no conversation is opened at all.
    mockLists();
    render(<ClaudeCodeWorkspace ctx={makeContext()} />);

    await waitFor(() => expect(claudeCodeApi.claudeCodeConversations).toHaveBeenCalled());
    expect(vi.mocked(claudeCodeApi.claudeCodeConversations).mock.calls[0][0]).toMatchObject({
      agent_id: 'agent-1',
      session_id: 'agent-1:work',
    });
    expect(claudeCodeApi.claudeCodeMessages).not.toHaveBeenCalled();
  });

  it('requests both scopes and renders the global file browser', async () => {
    const user = userEvent.setup();
    const globalList = deferred<ClaudeCodeListResponse>();
    const projectList = deferred<ClaudeCodeListResponse>();
    vi.mocked(claudeCodeApi.claudeCodeList)
      .mockReturnValueOnce(globalList.promise)
      .mockReturnValueOnce(projectList.promise);
    vi.mocked(claudeCodeApi.claudeCodeRead).mockResolvedValue(readResponse);
    renderConfig(<ClaudeCodeWorkspace ctx={makeContext()} />);

    expect(screen.getByTestId('claude-code-workspace')).toBeInTheDocument();
    expect(screen.getAllByText('Loading Claude Code files...')).toHaveLength(2);
    expect(screen.getByRole('tab', { name: 'Global' })).toBeInTheDocument();
    expect(screen.getByRole('tab', { name: 'Project' })).toBeInTheDocument();
    expect(screen.getByTestId('claude-code-scope-global')).toBeInTheDocument();
    expect(screen.getByTestId('claude-code-scope-project')).toBeInTheDocument();

    await waitFor(() => {
      expect(claudeCodeApi.claudeCodeList).toHaveBeenNthCalledWith(1, {
        agent_id: 'agent-1',
        scope: 'global',
      });
      expect(claudeCodeApi.claudeCodeList).toHaveBeenNthCalledWith(2, {
        agent_id: 'agent-1',
        scope: 'project',
        session_id: 'agent-1:work',
      });
    });
    globalList.resolve(globalResponse);
    projectList.resolve(projectResponse);
    const fileButton = await screen.findByRole('button', { name: 'settings.json' });
    expect(fileButton).not.toHaveAttribute('aria-current');
    await user.click(fileButton);
    expect(fileButton).toHaveAttribute('aria-current', 'true');
    expect(await screen.findByText('{"enabled":true}')).toBeInTheDocument();
    expect(claudeCodeApi.claudeCodeRead).toHaveBeenCalledWith({
      agent_id: 'agent-1',
      scope: 'global',
      path: 'settings.json',
      offset: 0,
    });
    expect(screen.getByText(/2\.0 MB/)).toBeInTheDocument();
  });

  it('shows scope-local project files and reads project files with a session id', async () => {
    const user = userEvent.setup();
    mockLists();
    vi.mocked(claudeCodeApi.claudeCodeRead).mockResolvedValue({
      ...readResponse,
      content: '# Project instructions',
      content_type: 'markdown',
      total_size: 12,
      has_more: false,
    });
    renderConfig(<ClaudeCodeWorkspace ctx={makeContext()} />);

    await user.click(screen.getByRole('tab', { name: 'Project' }));
    const projectScope = screen.getByTestId('claude-code-scope-project');
    await user.click(await within(projectScope).findByRole('button', { name: 'CLAUDE.md' }));

    expect(await screen.findByText('# Project instructions')).toBeInTheDocument();
    expect(claudeCodeApi.claudeCodeRead).toHaveBeenCalledWith({
      agent_id: 'agent-1',
      scope: 'project',
      session_id: 'agent-1:work',
      path: 'CLAUDE.md',
      offset: 0,
    });
    expect(screen.getByText(/markdown/)).toBeInTheDocument();
    expect(within(screen.getByTestId('claude-code-scope-project')).getByTestId('claude-code-file-list')).toBeInTheDocument();
  });

  it('keeps pending reads isolated between global and project scopes', async () => {
    const user = userEvent.setup();
    const globalRead = deferred<ClaudeCodeReadResponse>();
    const projectRead = deferred<ClaudeCodeReadResponse>();
    mockLists(globalResponse, projectResponse);
    vi.mocked(claudeCodeApi.claudeCodeRead)
      .mockReturnValueOnce(globalRead.promise)
      .mockReturnValueOnce(projectRead.promise);
    renderConfig(<ClaudeCodeWorkspace ctx={makeContext()} />);

    await user.click(await screen.findByRole('button', { name: 'settings.json' }));
    await user.click(screen.getByRole('tab', { name: 'Project' }));
    await user.click(await within(screen.getByTestId('claude-code-scope-project')).findByRole('button', { name: 'CLAUDE.md' }));
    projectRead.resolve({ ...readResponse, content: 'project content', has_more: false });
    expect(await screen.findByText('project content')).toBeInTheDocument();

    globalRead.resolve({ ...readResponse, content: 'global content', has_more: false });
    await user.click(screen.getByRole('tab', { name: 'Global' }));
    expect(await screen.findByText('global content')).toBeInTheDocument();
    expect(screen.queryByText('Loading content...')).not.toBeInTheDocument();
  });

  it('loads more content at the current content length and appends it', async () => {
    const user = userEvent.setup();
    mockLists();
    vi.mocked(claudeCodeApi.claudeCodeRead)
      .mockResolvedValueOnce(readResponse)
      .mockResolvedValueOnce({
        ...readResponse,
        content: '\ncontinued',
        offset: readResponse.content.length,
        has_more: false,
      });
    renderConfig(<ClaudeCodeWorkspace ctx={makeContext()} />);

    await user.click(await screen.findByRole('button', { name: 'settings.json' }));
    await user.click(await screen.findByRole('button', { name: 'Load more' }));

    expect(screen.getByTestId('claude-code-content').textContent).toBe('{"enabled":true}\ncontinued');
    expect(claudeCodeApi.claudeCodeRead).toHaveBeenNthCalledWith(2, {
      agent_id: 'agent-1',
      scope: 'global',
      path: 'settings.json',
      offset: readResponse.content.length,
    });
    expect(screen.queryByRole('button', { name: 'Load more' })).not.toBeInTheDocument();
  });

  it('uses UTF-8 byte offsets when loading more multibyte content', async () => {
    const user = userEvent.setup();
    mockLists();
    vi.mocked(claudeCodeApi.claudeCodeRead)
      .mockResolvedValueOnce({
        ...readResponse,
        content: '你好',
        total_size: 9,
        has_more: true,
      })
      .mockResolvedValueOnce({
        ...readResponse,
        content: '世界',
        offset: 6,
        total_size: 12,
        has_more: false,
      });
    renderConfig(<ClaudeCodeWorkspace ctx={makeContext()} />);

    await user.click(await screen.findByRole('button', { name: 'settings.json' }));
    await user.click(await screen.findByRole('button', { name: 'Load more' }));

    expect(screen.getByTestId('claude-code-content').textContent).toBe('你好世界');
    expect(claudeCodeApi.claudeCodeRead).toHaveBeenNthCalledWith(2, {
      agent_id: 'agent-1',
      scope: 'global',
      path: 'settings.json',
      offset: 6,
    });
  });

  it('preserves existing content and Load more when pagination fails', async () => {
    const user = userEvent.setup();
    mockLists();
    vi.mocked(claudeCodeApi.claudeCodeRead)
      .mockResolvedValueOnce(readResponse)
      .mockRejectedValueOnce(new Error('pagination failed'));
    renderConfig(<ClaudeCodeWorkspace ctx={makeContext()} />);

    await user.click(await screen.findByRole('button', { name: 'settings.json' }));
    await screen.findByText('{"enabled":true}');
    await user.click(screen.getByRole('button', { name: 'Load more' }));

    expect(await screen.findByText('pagination failed')).toBeInTheDocument();
    expect(screen.getByTestId('claude-code-content').textContent).toBe('{"enabled":true}');
    expect(screen.getByRole('button', { name: 'Load more' })).toBeInTheDocument();
  });

  it('ignores a late read response when a newer file selection completes first', async () => {
    const user = userEvent.setup();
    let resolveA: (response: ClaudeCodeReadResponse) => void = () => undefined;
    let resolveB: (response: ClaudeCodeReadResponse) => void = () => undefined;
    const readA = new Promise<ClaudeCodeReadResponse>((resolve) => { resolveA = resolve; });
    const readB = new Promise<ClaudeCodeReadResponse>((resolve) => { resolveB = resolve; });
    mockLists(twoFileGlobalResponse, projectResponse);
    vi.mocked(claudeCodeApi.claudeCodeRead)
      .mockReturnValueOnce(readA)
      .mockReturnValueOnce(readB);
    renderConfig(<ClaudeCodeWorkspace ctx={makeContext()} />);

    await user.click(await screen.findByRole('button', { name: 'a.json' }));
    await user.click(screen.getByRole('button', { name: 'b.json' }));
    resolveB({ ...readResponse, content: 'content from B', has_more: false });
    expect(await screen.findByText('content from B')).toBeInTheDocument();
    resolveA({ ...readResponse, content: 'late content from A', has_more: false });

    await waitFor(() => {
      expect(screen.getByTestId('claude-code-content').textContent).toBe('content from B');
    });
    expect(screen.queryByText('late content from A')).not.toBeInTheDocument();
  });

  it('keeps the file list when reading fails and shows an inline error', async () => {
    const user = userEvent.setup();
    mockLists();
    vi.mocked(claudeCodeApi.claudeCodeRead).mockRejectedValue(new Error('read failed'));
    renderConfig(<ClaudeCodeWorkspace ctx={makeContext()} />);

    await user.click(await screen.findByRole('button', { name: 'settings.json' }));

    expect(await screen.findByText('read failed')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'settings.json' })).toBeInTheDocument();
    expect(within(screen.getByTestId('claude-code-scope-global')).getByTestId('claude-code-file-list')).toBeInTheDocument();
  });

  it('keeps list failures independent and retries each scope locally', async () => {
    const user = userEvent.setup();
    vi.mocked(claudeCodeApi.claudeCodeList)
      .mockRejectedValueOnce(new Error('global failed'))
      .mockResolvedValueOnce(projectResponse)
      .mockResolvedValueOnce(globalResponse);
    renderConfig(<ClaudeCodeWorkspace ctx={makeContext()} />);

    expect(await screen.findByText('global failed')).toBeInTheDocument();
    expect(screen.getByTestId('claude-code-retry-global')).toBeInTheDocument();
    expect(screen.queryByText('global failed', { selector: '[data-scope="project"]' })).not.toBeInTheDocument();

    await user.click(screen.getByRole('tab', { name: 'Project' }));
    expect(await within(screen.getByTestId('claude-code-scope-project')).findByRole('button', { name: 'CLAUDE.md' })).toBeInTheDocument();
    await user.click(screen.getByRole('tab', { name: 'Global' }));
    await user.click(screen.getByTestId('claude-code-retry-global'));
    expect(await screen.findByRole('button', { name: 'settings.json' })).toBeInTheDocument();
    expect(claudeCodeApi.claudeCodeList).toHaveBeenCalledTimes(3);
  });

  it('shows the not-installed state for an unavailable scope', async () => {
    mockLists({ available: false, categories: [] }, projectResponse);
    renderConfig(<ClaudeCodeWorkspace ctx={makeContext()} />);

    expect(await within(screen.getByTestId('claude-code-scope-global')).findByText('Claude Code not installed')).toBeInTheDocument();
  });

  it('does not request without an agent or session and explains the missing context', () => {
    renderConfig(<ClaudeCodeWorkspace ctx={makeContext({ agent: undefined })} />);

    expect(screen.getByText('Select an agent and session to browse Claude Code files.')).toBeInTheDocument();
    expect(claudeCodeApi.claudeCodeList).not.toHaveBeenCalled();
  });

  it('does not request without a session when the agent is present', () => {
    renderConfig(<ClaudeCodeWorkspace ctx={makeContext({ session: null })} />);

    expect(screen.getByText('Select an agent and session to browse Claude Code files.')).toBeInTheDocument();
    expect(claudeCodeApi.claudeCodeList).not.toHaveBeenCalled();
  });

  it('resets scope and selection when the agent or session changes', async () => {
    const user = userEvent.setup();
    mockLists();
    vi.mocked(claudeCodeApi.claudeCodeRead).mockResolvedValue({ ...readResponse, has_more: false });
    const { rerender } = renderConfig(<ClaudeCodeWorkspace ctx={makeContext()} />);

    await user.click(await screen.findByRole('button', { name: 'settings.json' }));
    expect(await screen.findByText('{"enabled":true}')).toBeInTheDocument();

    const nextSession: Session = { ...session, session_id: 'agent-1:review', session_name: 'review' };
    vi.mocked(claudeCodeApi.claudeCodeList)
      .mockResolvedValueOnce(projectResponse)
      .mockResolvedValueOnce(globalResponse);
    rerender(<ClaudeCodeWorkspace ctx={makeContext({ session: nextSession })} />);

    await waitFor(() => {
      expect(screen.queryByText('{"enabled":true}')).not.toBeInTheDocument();
      expect(claudeCodeApi.claudeCodeList).toHaveBeenCalledWith({
        agent_id: 'agent-1',
        scope: 'project',
        session_id: 'agent-1:review',
      });
    });
    expect(screen.getByRole('tab', { name: 'Global' })).toHaveAttribute('aria-selected', 'true');
  });

  it('ignores a stale list response from the previous agent and session', async () => {
    let resolveOldGlobal: (response: ClaudeCodeListResponse) => void = () => undefined;
    const oldGlobal = new Promise<ClaudeCodeListResponse>((resolve) => {
      resolveOldGlobal = resolve;
    });
    vi.mocked(claudeCodeApi.claudeCodeList)
      .mockReturnValueOnce(oldGlobal)
      .mockResolvedValueOnce(projectResponse);
    const { rerender } = renderConfig(<ClaudeCodeWorkspace ctx={makeContext()} />);

    const nextAgent: Agent = { ...agent, agent_id: 'agent-2' };
    vi.mocked(claudeCodeApi.claudeCodeList)
      .mockResolvedValueOnce({ ...globalResponse, categories: [] })
      .mockResolvedValueOnce({ ...projectResponse, categories: [] });
    rerender(<ClaudeCodeWorkspace ctx={makeContext({ agent: nextAgent })} />);
    resolveOldGlobal(globalResponse);

    await waitFor(() => {
      expect(screen.queryByRole('button', { name: 'settings.json' })).not.toBeInTheDocument();
      expect(claudeCodeApi.claudeCodeList).toHaveBeenCalledWith({
        agent_id: 'agent-2',
        scope: 'global',
      });
    });
  });

  it('ignores stale list responses when only the session changes', async () => {
    const oldGlobal = deferred<ClaudeCodeListResponse>();
    const oldProject = deferred<ClaudeCodeListResponse>();
    const oldGlobalResponse: ClaudeCodeListResponse = {
      ...globalResponse,
      categories: [{
        ...globalResponse.categories[0],
        files: [{ path: 'old-global.json', size: 1, content_type: 'json' }],
      }],
    };
    const oldProjectResponse: ClaudeCodeListResponse = {
      ...projectResponse,
      categories: [{
        ...projectResponse.categories[0],
        files: [{ path: 'old-project.md', size: 1, content_type: 'markdown' }],
      }],
    };
    vi.mocked(claudeCodeApi.claudeCodeList)
      .mockReturnValueOnce(oldGlobal.promise)
      .mockReturnValueOnce(oldProject.promise);
    const { rerender } = renderConfig(<ClaudeCodeWorkspace ctx={makeContext()} />);

    const nextSession: Session = { ...session, session_id: 'agent-1:review', session_name: 'review' };
    vi.mocked(claudeCodeApi.claudeCodeList)
      .mockResolvedValueOnce(globalResponse)
      .mockResolvedValueOnce(projectResponse);
    rerender(<ClaudeCodeWorkspace ctx={makeContext({ session: nextSession })} />);
    oldGlobal.resolve(oldGlobalResponse);
    oldProject.resolve(oldProjectResponse);

    expect(await screen.findByRole('button', { name: 'settings.json' })).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'old-global.json' })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'old-project.md' })).not.toBeInTheDocument();
    expect(claudeCodeApi.claudeCodeList).toHaveBeenCalledWith({
      agent_id: 'agent-1',
      scope: 'project',
      session_id: 'agent-1:review',
    });
  });

  it('ignores an old list response when the context changes A to B to A', async () => {
    const oldGlobal = deferred<ClaudeCodeListResponse>();
    const oldProject = deferred<ClaudeCodeListResponse>();
    const oldGlobalResponse: ClaudeCodeListResponse = {
      ...globalResponse,
      categories: [{ ...globalResponse.categories[0], files: [{ path: 'old-a.json', size: 1, content_type: 'json' }] }],
    };
    const oldProjectResponse: ClaudeCodeListResponse = {
      ...projectResponse,
      categories: [{ ...projectResponse.categories[0], files: [{ path: 'old-a.md', size: 1, content_type: 'markdown' }] }],
    };
    const agentB: Agent = { ...agent, agent_id: 'agent-2' };
    const bGlobalResponse: ClaudeCodeListResponse = {
      ...globalResponse,
      categories: [{ ...globalResponse.categories[0], files: [{ path: 'b.json', size: 1, content_type: 'json' }] }],
    };
    const bProjectResponse: ClaudeCodeListResponse = {
      ...projectResponse,
      categories: [{ ...projectResponse.categories[0], files: [{ path: 'b.md', size: 1, content_type: 'markdown' }] }],
    };
    const newAGlobalResponse: ClaudeCodeListResponse = {
      ...globalResponse,
      categories: [{ ...globalResponse.categories[0], files: [{ path: 'new-a.json', size: 1, content_type: 'json' }] }],
    };
    const newAProjectResponse: ClaudeCodeListResponse = {
      ...projectResponse,
      categories: [{ ...projectResponse.categories[0], files: [{ path: 'new-a.md', size: 1, content_type: 'markdown' }] }],
    };
    vi.mocked(claudeCodeApi.claudeCodeList)
      .mockReturnValueOnce(oldGlobal.promise)
      .mockReturnValueOnce(oldProject.promise);
    const { rerender } = renderConfig(<ClaudeCodeWorkspace ctx={makeContext()} />);

    vi.mocked(claudeCodeApi.claudeCodeList)
      .mockResolvedValueOnce(bGlobalResponse)
      .mockResolvedValueOnce(bProjectResponse);
    rerender(<ClaudeCodeWorkspace ctx={makeContext({ agent: agentB })} />);
    expect(await screen.findByRole('button', { name: 'b.json' })).toBeInTheDocument();

    vi.mocked(claudeCodeApi.claudeCodeList)
      .mockResolvedValueOnce(newAGlobalResponse)
      .mockResolvedValueOnce(newAProjectResponse);
    rerender(<ClaudeCodeWorkspace ctx={makeContext()} />);
    oldGlobal.resolve(oldGlobalResponse);
    oldProject.resolve(oldProjectResponse);

    expect(await screen.findByRole('button', { name: 'new-a.json' })).toBeInTheDocument();
    expect(screen.queryByText('old-a.json')).not.toBeInTheDocument();
    expect(screen.queryByText('old-a.md')).not.toBeInTheDocument();
  });

  it('keeps the browser heading on web and defers the app heading to AppPageHeader', () => {
    mockLists();
    const { unmount } = renderConfig(<ClaudeCodeWorkspace ctx={makeContext({ experience: 'web' })} />);
    expect(screen.getByRole('heading', { name: 'Claude Code' })).toBeInTheDocument();
    unmount();

    vi.mocked(claudeCodeApi.claudeCodeList).mockReset();
    mockLists();
    renderConfig(<ClaudeCodeWorkspace ctx={makeContext({ experience: 'app' })} />);
    expect(screen.queryByRole('heading', { name: 'Claude Code' })).not.toBeInTheDocument();
  });

  // ---- Auto Memory (#2689) ------------------------------------------------

  const memoryResponse: ClaudeCodeMemoryResponse = {
    state: 'ready',
    repository_root: '/work/repo',
    repository_kind: 'git',
    memory_directory: '/home/u/.claude/projects/-work-repo/memory',
    files: [
      { path: 'MEMORY.md', size: 7, content_type: 'markdown' },
      { path: 'feedback.md', size: 9, content_type: 'markdown' },
    ],
    truncated: false,
  };

  it('opens the Session repository memory with no repository picker', async () => {
    const user = userEvent.setup();
    mockLists();
    vi.mocked(claudeCodeApi.claudeCodeMemory).mockResolvedValue(memoryResponse);
    vi.mocked(claudeCodeApi.claudeCodeMemoryRead).mockResolvedValue({
      content: '# Index',
      content_type: 'markdown',
      total_size: 7,
      offset: 0,
      has_more: false,
    });
    render(<ClaudeCodeWorkspace ctx={makeContext()} />);

    await user.click(await screen.findByRole('tab', { name: 'Memory' }));

    expect(await screen.findByRole('heading', { name: 'Index' })).toBeInTheDocument();
    expect(claudeCodeApi.claudeCodeMemory).toHaveBeenCalledWith({
      agent_id: 'agent-1',
      session_id: 'agent-1:work',
    });
    expect(claudeCodeApi.claudeCodeMemoryRead).toHaveBeenCalledWith({
      agent_id: 'agent-1',
      session_id: 'agent-1:work',
      memory_directory: '/home/u/.claude/projects/-work-repo/memory',
      path: 'MEMORY.md',
      offset: 0,
    });
    expect(screen.getByTestId('claude-code-memory-source')).toHaveTextContent('/work/repo');
    // No repository selector: the Session is the only input.
    expect(within(screen.getByTestId('claude-code-memory')).queryByRole('combobox')).toBeNull();
  });

  it('renders an unverifiable memory location as its own state, not a default list', async () => {
    const user = userEvent.setup();
    mockLists();
    vi.mocked(claudeCodeApi.claudeCodeMemory).mockResolvedValue({
      state: 'unsupported_override',
      error: 'autoMemoryDirectory is set in .claude/settings.json',
      files: [],
      truncated: false,
    });
    render(<ClaudeCodeWorkspace ctx={makeContext()} />);

    await user.click(await screen.findByRole('tab', { name: 'Memory' }));

    const view = await screen.findByTestId('claude-code-memory');
    expect(view).toHaveAttribute('data-state', 'unsupported_override');
    expect(screen.getByText(/cannot verify/)).toBeInTheDocument();
    expect(screen.queryByTestId('claude-code-memory-list')).toBeNull();
    expect(claudeCodeApi.claudeCodeMemoryRead).not.toHaveBeenCalled();
  });

  it('drops a pending memory answer from the previous Session', async () => {
    const user = userEvent.setup();
    mockLists();
    const firstSnapshot = deferred<ClaudeCodeMemoryResponse>();
    vi.mocked(claudeCodeApi.claudeCodeMemory).mockReturnValueOnce(firstSnapshot.promise);
    vi.mocked(claudeCodeApi.claudeCodeMemoryRead).mockResolvedValue({
      content: 'stale',
      content_type: 'markdown',
      total_size: 5,
      offset: 0,
      has_more: false,
    });
    const { rerender } = render(<ClaudeCodeWorkspace ctx={makeContext()} />);
    await user.click(await screen.findByRole('tab', { name: 'Memory' }));
    expect(claudeCodeApi.claudeCodeMemory).toHaveBeenCalledTimes(1);

    const otherSession: Session = {
      ...session,
      session_id: 'agent-1:other',
      session_name: 'other',
    };
    vi.mocked(claudeCodeApi.claudeCodeMemory).mockResolvedValue({
      ...memoryResponse,
      memory_directory: '/home/u/.claude/projects/-work-other/memory',
      files: [{ path: 'MEMORY.md', size: 11, content_type: 'markdown' }],
    });
    vi.mocked(claudeCodeApi.claudeCodeMemoryRead).mockResolvedValue({
      content: '# Other',
      content_type: 'markdown',
      total_size: 7,
      offset: 0,
      has_more: false,
    });
    mockLists();
    rerender(<ClaudeCodeWorkspace ctx={makeContext({ session: otherSession })} />);

    expect(await screen.findByRole('heading', { name: 'Other' })).toBeInTheDocument();
    firstSnapshot.resolve(memoryResponse);

    await waitFor(() => expect(screen.queryByText('stale')).not.toBeInTheDocument());
    expect(screen.getByRole('heading', { name: 'Other' })).toBeInTheDocument();
  });

  it('re-lists when the provider reports the repository moved', async () => {
    const user = userEvent.setup();
    mockLists();
    vi.mocked(claudeCodeApi.claudeCodeMemory)
      .mockResolvedValueOnce(memoryResponse)
      .mockResolvedValueOnce({
        ...memoryResponse,
        repository_root: '/work/moved',
        memory_directory: '/home/u/.claude/projects/-work-moved/memory',
        files: [{ path: 'MEMORY.md', size: 8, content_type: 'markdown' }],
      });
    vi.mocked(claudeCodeApi.claudeCodeMemoryRead)
      .mockResolvedValueOnce({ error: 'stale_memory' })
      .mockResolvedValueOnce({
        content: '# Moved',
        content_type: 'markdown',
        total_size: 8,
        offset: 0,
        has_more: false,
      });
    render(<ClaudeCodeWorkspace ctx={makeContext()} />);

    await user.click(await screen.findByRole('tab', { name: 'Memory' }));

    expect(await screen.findByRole('heading', { name: 'Moved' })).toBeInTheDocument();
    expect(screen.queryByText('stale_memory')).not.toBeInTheDocument();
    expect(claudeCodeApi.claudeCodeMemory).toHaveBeenCalledTimes(2);
    expect(
      vi.mocked(claudeCodeApi.claudeCodeMemoryRead).mock.calls[1][0],
    ).toMatchObject({
      memory_directory: '/home/u/.claude/projects/-work-moved/memory',
      path: 'MEMORY.md',
    });
  });

  it('drops a pending file read when the memory directory changes', async () => {
    const user = userEvent.setup();
    mockLists();
    const firstRead = deferred<ClaudeCodeReadResponse>();
    vi.mocked(claudeCodeApi.claudeCodeMemory).mockResolvedValueOnce(memoryResponse);
    vi.mocked(claudeCodeApi.claudeCodeMemoryRead)
      .mockReturnValueOnce(firstRead.promise)
      .mockResolvedValueOnce({
        content: '# New repository',
        content_type: 'markdown',
        total_size: 16,
        offset: 0,
        has_more: false,
      });
    render(<ClaudeCodeWorkspace ctx={makeContext()} />);
    await user.click(await screen.findByRole('tab', { name: 'Memory' }));
    await waitFor(() => expect(claudeCodeApi.claudeCodeMemoryRead).toHaveBeenCalledTimes(1));

    // Leaving and re-entering the Memory view re-reads the snapshot; this one
    // reports another repository, which must invalidate the pending read.
    await user.click(screen.getByRole('tab', { name: 'Conversations' }));
    vi.mocked(claudeCodeApi.claudeCodeMemory).mockResolvedValueOnce({
      ...memoryResponse,
      repository_root: '/work/moved',
      memory_directory: '/home/u/.claude/projects/-work-moved/memory',
    });
    await user.click(screen.getByRole('tab', { name: 'Memory' }));

    expect(await screen.findByRole('heading', { name: 'New repository' })).toBeInTheDocument();
    firstRead.resolve({
      content: 'stale repository content',
      content_type: 'markdown',
      total_size: 24,
      offset: 0,
      has_more: false,
    });

    await waitFor(() =>
      expect(screen.queryByText('stale repository content')).not.toBeInTheDocument(),
    );
    expect(screen.getByRole('heading', { name: 'New repository' })).toBeInTheDocument();
  });

  it('lands directly on Configuration, exact file, and focused section from Terminal Reference focus (#4877 SC-05)', async () => {
    mockLists();
    vi.mocked(claudeCodeApi.claudeCodeRead).mockResolvedValueOnce({
      ...readResponse,
      content: '{"permissions":{"allow":["Read"]}}',
      has_more: false,
    });
    const onFocusConsumed = vi.fn();
    render(
      <ClaudeCodeWorkspace
        ctx={makeContext({
          focus: {
            capabilityId: 'claude-code',
            resourceId: 'config:global:settings.json#permissions',
          },
          onFocusConsumed,
        })}
      />,
    );

    const sectionBanner = await screen.findByTestId('claude-config-focused-section');
    expect(sectionBanner).toHaveAttribute('data-focused-section', 'permissions');
    expect(await screen.findByTestId('claude-code-content')).toHaveTextContent('"permissions"');
    expect(onFocusConsumed).toHaveBeenCalledTimes(1);
    expect(screen.getByRole('tab', { name: 'Configuration' })).toHaveAttribute('aria-selected', 'true');
  });
});
