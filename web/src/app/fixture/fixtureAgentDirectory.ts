import { useEffect } from 'react';
import { manifestsOf, ProtocolDirectory } from '@/platform/protocol';
import type {
  ConnectionState,
  PluginSurface,
} from '@/platform/socket/types';
import {
  WIRE,
  type DirectoryListResponse,
  type FileEntry,
} from '@/generated/protocol/core/server-agent-directory-list/v1';
import { agentDirectoryApi } from '@/product/agent';
import { FIXTURE_AGENTS } from './fixtureData';

/**
 * Deterministic directory answers for the Project location picker (#4869).
 *
 * The route names an input, never a rendering:
 *
 *   /#/fixture/app?directories=offline     → every read is `offline`
 *   /#/fixture/app?directories=unsupported → every read is `unsupported`
 *   /#/fixture/app?directories=delayed     → reads are held until the Case
 *     calls `window.fixtureDirectoriesRelease()`
 *
 * Two Agents deliberately expose *different contents at the same absolute
 * path* (`/shared`), so a stale or unaddressed answer is observable.
 */
type FixtureDirectoriesWindow = Window & {
  fixtureDirectoriesPending?: () => number;
  fixtureDirectoriesRelease?: () => void;
};

type Tree = Record<string, string[]>;

const TREES: Record<string, Tree> = {
  macbook: {
    '': ['Users'],
    '/Users': ['nathan'],
    '/Users/nathan': ['code', 'Desktop'],
    '/Users/nathan/code': ['nession', 'scratch'],
    '/Users/nathan/code/nession': ['crates', 'docs', 'web'],
    '/Users/nathan/code/scratch': [],
    '/shared': ['macbook-project'],
    '/shared/macbook-project': [],
  },
  'devbox-01': {
    '': ['home', 'workspace'],
    '/home': ['devbox'],
    '/home/devbox': ['code', 'ops'],
    '/home/devbox/code': ['nession'],
    '/home/devbox/code/nession': ['crates', 'docs'],
    '/workspace': ['nession', 'infra'],
    '/shared': ['devbox-project'],
    '/shared/devbox-project': [],
  },
};

function fixturesTree(agentId: string): Tree {
  return TREES[agentId] ?? {};
}

function entry(parent: string, name: string): FileEntry {
  const fullPath = parent === '/' ? `/${name}` : `${parent}/${name}`;
  return {
    name,
    path: fullPath,
    full_path: fullPath,
    is_dir: true,
    size: 0,
    modified: 0,
    mime_type: 'inode/directory',
    is_binary: false,
  };
}

function refused(
  kind: DirectoryListResponse['error_kind'],
  message: string,
): DirectoryListResponse {
  return {
    success: false,
    entries: [],
    truncated: false,
    error: message,
    error_kind: kind,
  };
}

function answer(
  agentId: string,
  rawPath: string,
  rawLimit: number | undefined,
): DirectoryListResponse {
  const path = rawPath.trim();
  if (!fixturesTree(agentId)) {
    return refused('offline', `Agent '${agentId}' is not connected to this Server`);
  }
  if (path.includes('restricted')) {
    return refused('permission_denied', 'Permission denied');
  }
  if (path.endsWith('notes.txt')) {
    return refused('not_a_directory', 'Not a directory');
  }
  const children = fixturesTree(agentId)[path];
  if (!children) {
    return refused('not_found', 'Directory not found');
  }
  const limit = Math.min(Math.max(rawLimit ?? 200, 1), 500);
  const sorted = [...children].sort((left, right) => left.localeCompare(right));
  return {
    success: true,
    path,
    entries: sorted.slice(0, limit).map((name) => entry(path, name)),
    truncated: sorted.length > limit,
    error: null,
    error_kind: null,
  };
}

export function fixtureAgentDirectorySurface(search: string): PluginSurface {
  const scenario = new URLSearchParams(search).get('directories') ?? 'ready';
  const protocols = new ProtocolDirectory();
  protocols.publish(manifestsOf(FIXTURE_AGENTS));

  const stateListeners = new Set<(state: ConnectionState) => void>();
  const held: Array<{
    response: DirectoryListResponse;
    resolve: (response: DirectoryListResponse) => void;
  }> = [];

  if (typeof window !== 'undefined') {
    const controls = window as FixtureDirectoriesWindow;
    controls.fixtureDirectoriesPending = () => held.length;
    controls.fixtureDirectoriesRelease = () => {
      for (const request of held.splice(0)) {
        request.resolve(request.response);
      }
    };
  }

  return {
    connectionState: 'connected',
    physicalGeneration: 1,
    protocols,
    request<T>(
      type: string,
      payload: Record<string, unknown>,
    ): Promise<T> {
      if (type !== WIRE) {
        return Promise.reject(
          new Error(`fixture directory surface does not answer ${type}`),
        );
      }
      const agentId = String(payload.agent_id ?? '');
      const path = String(payload.path ?? '');
      const limit =
        typeof payload.limit === 'number' ? payload.limit : undefined;
      if (scenario === 'offline') {
        return Promise.resolve(
          refused('offline', `Agent '${agentId}' is offline`) as T,
        );
      }
      if (scenario === 'unsupported') {
        return Promise.resolve(
          refused(
            'unsupported',
            `Agent '${agentId}' does not support directory discovery`,
          ) as T,
        );
      }
      if (scenario === 'delayed') {
        return new Promise<T>((resolve) => {
          held.push({
            response: answer(agentId, path, limit),
            resolve: (response) => resolve(response as T),
          });
        });
      }
      return Promise.resolve(answer(agentId, path, limit) as T);
    },
    send(): void {},
    subscribe(): () => void {
      return () => {};
    },
    onBinary(): () => void {
      return () => {};
    },
    waitForConnection(): Promise<void> {
      return Promise.resolve();
    },
    onConnectionStateChange(listener: (state: ConnectionState) => void): () => void {
      stateListeners.add(listener);
      return () => {
        stateListeners.delete(listener);
      };
    },
  };
}

/** Bind the directory stub for a fixture route's lifetime. */
export function useFixtureAgentDirectory(search: string): void {
  useEffect(
    () => agentDirectoryApi.install(fixtureAgentDirectorySurface(search)),
    [search],
  );
}
