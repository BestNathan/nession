// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactNode } from 'react';
import { createStore, Provider } from 'jotai';
import type { WorkspaceContext, WorkspaceDepthControl } from '@/app/workspace/workspaceContext';
import { installFixtureAiResourcesSurface } from '@/app/fixture/fixtureAiResources';
import { AiResourcesAppLayout, AiResourcesWebLayout } from '../../components/AiResourcesWorkspace';

function makeContext(overrides: Partial<WorkspaceContext> = {}): WorkspaceContext {
  return {
    session: {
      session_id: 'devbox-01:main',
      instance_id: 'inst-1',
      agent_id: 'devbox-01',
      session_name: 'main',
    } as never,
    agent: { agent_id: 'devbox-01', display_name: 'DevBox 01', status: 'online' } as never,
    agents: [],
    domain: null,
    fileOps: null,
    experience: 'web',
    onToolChange: () => {},
    ...overrides,
  };
}

function renderWeb(ctx: WorkspaceContext) {
  const store = createStore();
  return render(
    <Provider store={store}>
      <AiResourcesWebLayout
        ctx={ctx}
        renderMasterDetail={(master: ReactNode, detail: ReactNode) => (
          <div>
            <div>{master}</div>
            <div>{detail}</div>
          </div>
        )}
      />
    </Provider>,
  );
}

describe('AiResourcesWorkspace Web flows', () => {
  let release: () => void;

  beforeEach(() => {
    release = installFixtureAiResourcesSurface('?ai=ready');
  });

  afterEach(() => {
    release();
  });

  it('browses Skills, loads files, edits, shares with preview, and removes', async () => {
    const user = userEvent.setup();
    renderWeb(makeContext());

    await screen.findByTestId('ai-skill-row-review-go-claude');
    await user.click(screen.getByTestId('ai-skills-filter-claude'));
    await user.type(screen.getByTestId('ai-skills-search'), 'review-go');
    expect(screen.queryByTestId('ai-skill-row-coding-standards-global')).toBeNull();

    await user.click(screen.getByTestId('ai-skill-row-review-go-claude'));
    await screen.findByTestId('ai-skill-detail-title');

    await user.click(screen.getByTestId('ai-skill-files-load'));
    await screen.findByText('references/guide.md');
    await user.click(screen.getByText('references/guide.md'));
    await screen.findByText('# Fixture file content');

    await user.click(screen.getByTestId('ai-skill-action-edit'));
    await screen.findByTestId('ai-skill-edit-dialog');
    await user.click(screen.getByRole('checkbox'));
    await user.click(screen.getByTestId('ai-skill-edit-confirm'));
    await waitFor(() => expect(screen.queryByTestId('ai-skill-edit-dialog')).toBeNull());

    await user.click(screen.getByTestId('ai-skill-action-share'));
    await screen.findByTestId('ai-skill-share-dialog');
    await user.selectOptions(screen.getByLabelText('Target adapter'), 'agy');
    await user.click(screen.getByTestId('ai-skill-share-preview-btn'));
    await screen.findByTestId('ai-skill-share-preview-box');
    await user.click(screen.getByTestId('ai-skill-share-confirm'));
    await waitFor(() => expect(screen.queryByTestId('ai-skill-share-dialog')).toBeNull());

    await user.click(screen.getByTestId('ai-skill-action-remove'));
    await screen.findByTestId('ai-skill-remove-dialog');
    await user.click(screen.getByRole('checkbox'));
    await user.click(screen.getByTestId('ai-skill-remove-confirm'));
    await waitFor(() => expect(screen.queryByTestId('ai-skill-remove-dialog')).toBeNull());
  });

  it('installs an inline Skill through the install dialog', async () => {
    const user = userEvent.setup();
    renderWeb(makeContext());

    await screen.findByTestId('ai-skill-row-review-go-claude');
    await user.click(screen.getByTestId('ai-skills-add'));
    await screen.findByTestId('ai-skill-install-dialog');
    await user.click(screen.getByRole('button', { name: 'Inline SKILL.md' }));
    await user.type(screen.getByLabelText('Name'), 'unit-skill');
    await user.type(screen.getByLabelText('Description'), 'Unit test skill');
    await user.click(screen.getByTestId('ai-skill-install-confirm'));
    await waitFor(() => expect(screen.queryByTestId('ai-skill-install-dialog')).toBeNull());
    await screen.findByTestId('ai-skill-row-unit-skill-global');
  });

  it('manages MCP configs: add, edit, share preview excluding creds, and remove', async () => {
    const user = userEvent.setup();
    renderWeb(makeContext());

    await user.click(screen.getByTestId('ai-tab-mcp'));
    await screen.findByTestId('ai-mcp-row-docs-claude');
    await user.click(screen.getByTestId('ai-mcp-add'));
    await screen.findByTestId('ai-mcp-editor-dialog');
    await user.type(screen.getByLabelText('Name'), 'notes-mcp');
    await user.type(screen.getByLabelText('URL'), 'https://notes.example.invalid/mcp');
    await user.click(screen.getByTestId('ai-mcp-editor-confirm'));
    await screen.findByTestId('ai-mcp-row-notes-mcp-global');

    await user.click(screen.getByTestId('ai-mcp-row-docs-claude'));
    await screen.findByTestId('ai-mcp-detail-title');
    await user.click(screen.getByTestId('ai-mcp-action-share'));
    await user.click(screen.getByTestId('ai-mcp-share-preview-btn'));
    await screen.findByTestId('ai-mcp-excluded-creds');
    await user.click(screen.getByTestId('ai-mcp-share-confirm'));
    await waitFor(() => expect(screen.queryByTestId('ai-mcp-share-dialog')).toBeNull());

    await user.click(screen.getByTestId('ai-mcp-action-edit'));
    await user.click(screen.getByRole('checkbox'));
    await user.click(screen.getByTestId('ai-mcp-editor-confirm'));
    await waitFor(() => expect(screen.queryByTestId('ai-mcp-editor-dialog')).toBeNull());

    await user.click(screen.getByTestId('ai-mcp-action-remove'));
    await user.click(screen.getByRole('checkbox'));
    await user.click(screen.getByTestId('ai-mcp-remove-confirm'));
    await waitFor(() => expect(screen.queryByTestId('ai-mcp-remove-dialog')).toBeNull());
  });

  it('expires an open share preview dialog when Session incarnation switches', async () => {
    const user = userEvent.setup();
    const store = createStore();
    const { rerender } = render(
      <Provider store={store}>
        <AiResourcesWebLayout
          ctx={makeContext()}
          renderMasterDetail={(m, d) => <div>{m}{d}</div>}
        />
      </Provider>,
    );

    await screen.findByTestId('ai-skill-row-review-go-claude');
    await user.click(screen.getByTestId('ai-skill-row-review-go-claude'));
    await screen.findByTestId('ai-skill-detail-title');
    await user.click(screen.getByTestId('ai-skill-action-share'));
    await user.selectOptions(screen.getByLabelText('Target adapter'), 'agy');
    await user.click(screen.getByTestId('ai-skill-share-preview-btn'));
    await screen.findByTestId('ai-skill-share-preview-box');

    rerender(
      <Provider store={store}>
        <AiResourcesWebLayout
          ctx={makeContext({
            session: {
              session_id: 'devbox-01:other',
              instance_id: 'inst-2',
              agent_id: 'devbox-01',
              session_name: 'other',
            } as never,
          })}
          renderMasterDetail={(m, d) => <div>{m}{d}</div>}
        />
      </Provider>,
    );

    await screen.findByTestId('ai-skill-share-expired');
    expect((screen.getByTestId('ai-skill-share-confirm') as HTMLButtonElement).disabled).toBe(true);
  });
});

describe('AiResourcesWorkspace states and App depth navigation', () => {
  it('renders offline, no-session, partial, and empty states truthfully', async () => {
    const releasePartial = installFixtureAiResourcesSurface('?ai=partial');
    const store = createStore();
    const { unmount } = render(
      <Provider store={store}>
        <AiResourcesWebLayout ctx={makeContext()} renderMasterDetail={(m, d) => <div>{m}{d}</div>} />
      </Provider>,
    );
    await screen.findByTestId('ai-skills-partial-agy');
    unmount();
    releasePartial();

    const releaseEmpty = installFixtureAiResourcesSurface('?ai=empty');
    const viewOffline = renderWeb(makeContext({ agent: { agent_id: 'devbox-01', status: 'offline' } as never }));
    expect(screen.getByTestId('ai-skills-offline')).toBeTruthy();
    viewOffline.unmount();

    const viewNoSession = renderWeb(makeContext({ session: null, agent: undefined }));
    expect(screen.getByTestId('ai-skills-no-session')).toBeTruthy();
    viewNoSession.unmount();

    renderWeb(makeContext());
    await screen.findByTestId('ai-skills-empty');
    releaseEmpty();
  });

  it('pushes and leaves App detail via single host-owned depth.setPush', async () => {
    const release = installFixtureAiResourcesSurface('?ai=ready');
    const user = userEvent.setup();
    const setPush = vi.fn();
    const depth: WorkspaceDepthControl = { setPush };
    const store = createStore();
    render(
      <Provider store={store}>
        <AiResourcesAppLayout ctx={makeContext({ experience: 'app' })} depth={depth} />
      </Provider>,
    );

    await screen.findByTestId('ai-skill-row-review-go-claude');
    await user.click(screen.getByTestId('ai-skill-row-review-go-claude'));
    await screen.findByTestId('ai-skills-detail');
    const pushArg = setPush.mock.calls.find(([arg]) => arg !== null)?.[0] as { onLeave: () => void };
    expect(pushArg).toBeTruthy();

    act(() => {
      pushArg.onLeave();
    });
    await screen.findByTestId('ai-skills-list');
    release();
  });
});
