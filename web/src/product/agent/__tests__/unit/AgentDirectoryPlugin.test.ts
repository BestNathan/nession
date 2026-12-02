import { describe, expect, it } from 'vitest';
import { RequestTimeoutError } from '@/platform/socket';
import { MockPluginSurfaceImpl } from '@/test/mockPluginSurface';
import {
  AgentDirectoryError,
  AgentDirectoryPlugin,
} from '@/product/agent/AgentDirectoryPlugin';

function listing(overrides: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    success: true,
    path: '/srv/project',
    entries: [
      {
        name: 'src',
        path: 'src',
        full_path: '/srv/project/src',
        is_dir: true,
        size: 0,
        modified: 0,
        mime_type: 'inode/directory',
        is_binary: false,
      },
    ],
    truncated: false,
    ...overrides,
  };
}

describe('AgentDirectoryPlugin (#4869)', () => {
  it('sends the explicit Agent and returns the canonical bounded listing', async () => {
    const surface = new MockPluginSurfaceImpl();
    const plugin = new AgentDirectoryPlugin();
    const release = plugin.install(surface);

    const pending = plugin.listDirectories('agent-a', '/srv/proj', 25);
    expect(surface.requests[0]).toMatchObject({
      type: 'server.agent.directory.list',
      payload: { agent_id: 'agent-a', path: '/srv/proj', limit: 25 },
      options: { timeoutMs: 12_000 },
    });
    surface.resolveNext('server.agent.directory.list', listing({ truncated: true }));

    await expect(pending).resolves.toMatchObject({
      path: '/srv/project',
      truncated: true,
      entries: [{ name: 'src' }],
    });
    release();
  });

  it('keeps the Agent refusal kind instead of collapsing every failure', async () => {
    const surface = new MockPluginSurfaceImpl();
    const plugin = new AgentDirectoryPlugin();
    const release = plugin.install(surface);

    const pending = plugin.listDirectories('agent-a', '/srv/denied');
    surface.resolveNext('server.agent.directory.list', {
      success: false,
      error_kind: 'permission_denied',
      error: 'Permission denied',
    });
    await expect(pending).rejects.toMatchObject({
      name: 'AgentDirectoryError',
      kind: 'permission_denied',
    });
    release();
  });

  it('classifies a transport timeout as timeout, not as a missing directory', async () => {
    const surface = new MockPluginSurfaceImpl();
    const plugin = new AgentDirectoryPlugin();
    const release = plugin.install(surface);

    const pending = plugin.listDirectories('agent-a', '/srv/project');
    surface.rejectNext(
      'server.agent.directory.list',
      new RequestTimeoutError('server.agent.directory.list'),
    );
    await expect(pending).rejects.toMatchObject({ kind: 'timeout' });
    release();
  });

  it('refuses to invent a connection when the transport is unbound', async () => {
    const plugin = new AgentDirectoryPlugin();
    await expect(plugin.listDirectories('agent-a', '/srv/project')).rejects.toMatchObject({
      kind: 'offline',
    });
  });

  it('changes its connection key on reinstall and on a new physical socket', () => {
    const first = new MockPluginSurfaceImpl();
    const second = new MockPluginSurfaceImpl();
    const plugin = new AgentDirectoryPlugin();

    const releaseFirst = plugin.install(first);
    const initial = plugin.connectionKey();
    first.setPhysicalGeneration(4);
    expect(plugin.connectionKey()).not.toBe(initial);

    first.setPhysicalGeneration(1);
    const generation = plugin.connectionRevision();
    expect(plugin.connectionKey()).toBe(`${generation}:1`);

    releaseFirst();
    const releaseSecond = plugin.install(second);
    expect(plugin.connectionKey()).not.toBe(`${generation}:1`);
    releaseSecond();
    expect(plugin.connectionKey()).toBe('0:0');
  });

  it('wraps a non-refusal transport error as failed and keeps its message', async () => {
    const surface = new MockPluginSurfaceImpl();
    const plugin = new AgentDirectoryPlugin();
    const release = plugin.install(surface);

    const pending = plugin.listDirectories('agent-a', '/srv/project');
    surface.rejectNext('server.agent.directory.list', new Error('unexpected protocol shape'));
    await expect(pending).rejects.toBeInstanceOf(AgentDirectoryError);
    await expect(pending).rejects.toMatchObject({ kind: 'failed' });
    release();
  });
});
