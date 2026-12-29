import { describe, expect, it } from 'vitest';
import type { CapabilityId } from '@/product/capability';
import {
  createWorkspaceCapabilityRegistry,
  resolveWorkspaceCapabilities,
} from '../../capabilities';
import type { WorkspaceContext } from '../../workspaceContext';

function workspaceContext(overrides: Partial<WorkspaceContext> = {}): WorkspaceContext {
  return {
    session: {
      session_id: 'agent-a:dev',
      agent_id: 'agent-a',
      session_name: 'dev',
    } as never,
    agent: { agent_id: 'agent-a' } as never,
    agents: [],
    domain: null,
    fileOps: {} as never,
    experience: 'web',
    onToolChange: () => {},
    ...overrides,
  };
}

function snapshotFor(id: CapabilityId, ctx: WorkspaceContext) {
  return resolveWorkspaceCapabilities(ctx).snapshots.find((snapshot) => snapshot.id === id);
}

describe('workspace capability providers', () => {
  it('registers every workspace capability once, in a stable order', () => {
    // One registry, no compatibility path: Files/Session/Agent/Env each state
    // what they are, and Claude Code and Git join them through their own
    // provider shapes — observation for one, the Session alone for the other.
    const registry = createWorkspaceCapabilityRegistry(workspaceContext());

    expect(registry.listIds()).toEqual([
      'files',
      'session',
      'agent',
      'env',
      'sandbox',
      'timers',
      'work',
      'workers',
      'agy',
      'claude-code',
      'coding-agent',
      'git',
      'terminal-keys',
      'project',
      'quick-commands',
      'references',
      'chrome',
      'ai',
    ]);
  });

  it('does not register a separate Images capability; Sandbox owns the section (#3408)', () => {
    expect(
      snapshotFor('images', workspaceContext({ session: null, agent: undefined, fileOps: null })),
    ).toBeUndefined();
  });

  it('registers Sandbox where a Session and its Agent exist (#3124)', () => {
    // Presence is environment-level. Whether the active Pane is inside,
    // outside or unknown is the Agent's authenticated answer, read by the
    // capability view — never inferred from this registration.
    expect(snapshotFor('sandbox', workspaceContext())).toMatchObject({
      title: 'Sandbox',
      state: 'available',
    });
    expect(snapshotFor('sandbox', workspaceContext({ session: null }))?.state).toBe(
      'unavailable',
    );
    // The Session already names the Agent that owns the Pane, so an unloaded
    // Agent row does not hide the capability; the view reports the offline
    // read truthfully instead of claiming a state.
    expect(snapshotFor('sandbox', workspaceContext({ agent: undefined }))?.state).toBe(
      'available',
    );
  });

  it('resolves Project from the focused Session membership only (#3082)', () => {
    const ready = workspaceContext({
      focusedProject: {
        status: 'ready',
        projectId: 'project-1',
        project: { project_id: 'project-1', name: 'Nession', locations: [] } as never,
      },
    });
    expect(snapshotFor('project', ready)?.state).toBe('relevant');
    expect(
      snapshotFor(
        'project',
        { ...ready, activeCapabilityId: 'project' },
      )?.state,
    ).toBe('active');
    expect(
      snapshotFor('project', workspaceContext({
        focusedProject: { status: 'loading', projectId: 'project-1' },
      }))?.state,
    ).toBe('relevant');
    expect(
      snapshotFor('project', workspaceContext({
        focusedProject: { status: 'unavailable', projectId: 'project-1' },
      }))?.state,
    ).toBe('unavailable');
    expect(snapshotFor('project', workspaceContext())?.state).toBe('unavailable');
  });

  it('reports Git as available for a Session and unavailable without one', () => {
    // Presence deliberately does not guess whether the directory is a
    // repository — that answer costs a round trip and belongs to the view, so
    // #750 SC4's four failure states stay reachable instead of collapsing into
    // a hidden capability.
    expect(snapshotFor('git', workspaceContext())?.state).toBe('available');
    expect(snapshotFor('git', workspaceContext({ session: null }))?.state).toBe('unavailable');
  });

  it('resolves scope from the workspace context, not from the provider', () => {
    expect(snapshotFor('session', workspaceContext())?.scope).toEqual({
      workspaceId: undefined,
      locationId: 'agent-a',
      sessionId: 'agent-a:dev',
    });
  });

  it('falls back to the session agent when no agent is selected', () => {
    const ctx = workspaceContext({ agent: undefined });

    expect(snapshotFor('session', ctx)?.scope.locationId).toBe('agent-a');
  });

  it('marks a capability unavailable when the environment cannot offer it', () => {
    const ctx = workspaceContext({ fileOps: null });

    expect(snapshotFor('files', ctx)?.state).toBe('unavailable');
    expect(snapshotFor('session', ctx)?.state).toBe('available');
  });

  it('keeps full and compact capability identities separate', () => {
    expect(snapshotFor('env', workspaceContext())).toMatchObject({
      title: 'Environment',
      shortTitle: 'Env',
    });
    expect(snapshotFor('claude-code', workspaceContext())).toMatchObject({
      title: 'Claude Code',
      shortTitle: 'Claude',
    });
    expect(snapshotFor('terminal-keys', workspaceContext())).toMatchObject({
      title: 'Terminal Keys',
      shortTitle: 'Keys',
    });
    expect(snapshotFor('files', workspaceContext())?.shortTitle).toBeUndefined();
  });

  it('resolves the whole workspace without diagnostics', () => {
    expect(resolveWorkspaceCapabilities(workspaceContext()).diagnostics).toEqual([]);
  });
});
