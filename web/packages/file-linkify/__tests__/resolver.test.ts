import { describe, expect, it, vi } from 'vitest';
import {
  resolveFileLink,
  type FileSystemEntry,
  type FileSystemProbe,
} from '../src';

function entry(path: string, fullPath: string, isDir = false, size = 42): FileSystemEntry {
  const clean = path.endsWith('/') ? path.slice(0, -1) : path;
  const slash = clean.lastIndexOf('/');
  const name = slash >= 0 ? clean.slice(slash + 1) : clean;
  return { name, path: clean, full_path: fullPath, is_dir: isDir, size };
}

function makeProbe(
  tree: Record<string, readonly FileSystemEntry[]>,
  cwd: string,
  extras: Partial<Pick<FileSystemProbe, 'fsRoot' | 'homeDir' | 'workspaceRoot' | 'worktreeRoot'>> = {},
): FileSystemProbe {
  return {
    listDir: vi.fn(async (dir: string) => {
      if (dir in tree) {
        return { entries: tree[dir]! };
      }
      throw new Error(`not_found: ${dir}`);
    }),
    getCwd: vi.fn(async () => ({ path: cwd })),
    ...extras,
  };
}

describe('@nession/file-linkify coordinate-unified resolver (#5828 SC-03/SC-06)', () => {
  it('unifies Agent root-relative CWD with absolute workspaceRoot for subdirectory repo-root paths', async () => {
    const probe = makeProbe(
      {
        '': [entry('workspace', '/Users/admin/workspace', true)],
        'workspace/learn/nession': [
          entry('workspace/learn/nession/.git', '/Users/admin/workspace/learn/nession/.git', true),
          entry('workspace/learn/nession/web', '/Users/admin/workspace/learn/nession/web', true),
        ],
        'workspace/learn/nession/web': [
          entry('workspace/learn/nession/web/src', '/Users/admin/workspace/learn/nession/web/src', true),
        ],
        'workspace/learn/nession/web/src': [
          entry('workspace/learn/nession/web/src/App.tsx', '/Users/admin/workspace/learn/nession/web/src/App.tsx', false, 100),
        ],
      },
      'workspace/learn/nession/web',
      { workspaceRoot: '/Users/admin/workspace/learn/nession' },
    );

    const res = await resolveFileLink(probe, {
      path: 'web/src/App.tsx',
      sessionId: 's1',
      line: 12,
      column: 4,
    });
    expect(res).toEqual({
      ok: true,
      target: {
        entryKind: 'file',
        path: 'workspace/learn/nession/web/src/App.tsx',
        fullPath: '/Users/admin/workspace/learn/nession/web/src/App.tsx',
        name: 'App.tsx',
        size: 100,
        line: 12,
        column: 4,
        resolutionSource: 'worktree',
      },
    });
  });

  it('resolves git worktree and crate/package-relative compiler outputs', async () => {
    const wt = '/Users/admin/.nession/worktrees/wt-5828';
    const probe = makeProbe(
      {
        '': [entry('.nession', '/Users/admin/.nession', true)],
        '.nession/worktrees/wt-5828': [
          entry('.nession/worktrees/wt-5828/crates', `${wt}/crates`, true),
          entry('.nession/worktrees/wt-5828/web', `${wt}/web`, true),
        ],
        '.nession/worktrees/wt-5828/crates': [
          entry('.nession/worktrees/wt-5828/crates/nession-mcp', `${wt}/crates/nession-mcp`, true),
        ],
        '.nession/worktrees/wt-5828/crates/nession-mcp/src': [
          entry('.nession/worktrees/wt-5828/crates/nession-mcp/src/tool.rs', `${wt}/crates/nession-mcp/src/tool.rs`, false, 55),
        ],
      },
      '.nession/worktrees/wt-5828',
      { worktreeRoot: wt },
    );

    const res = await resolveFileLink(probe, {
      path: 'src/tool.rs',
      sessionId: 's1',
      line: 42,
    });
    expect(res).toMatchObject({
      ok: true,
      target: {
        entryKind: 'file',
        path: '.nession/worktrees/wt-5828/crates/nession-mcp/src/tool.rs',
        line: 42,
        resolutionSource: 'package',
      },
    });
  });

  it('rejects ambiguous package-prefix fallback when two packages contain the same relative file', async () => {
    const probe = makeProbe(
      {
        '': [entry('repo', '/Users/admin/repo', true)],
        repo: [
          entry('repo/pkg-a', '/Users/admin/repo/pkg-a', true),
          entry('repo/pkg-b', '/Users/admin/repo/pkg-b', true),
        ],
        'repo/pkg-a/src': [entry('repo/pkg-a/src/index.ts', '/Users/admin/repo/pkg-a/src/index.ts')],
        'repo/pkg-b/src': [entry('repo/pkg-b/src/index.ts', '/Users/admin/repo/pkg-b/src/index.ts')],
      },
      'repo',
    );
    const res = await resolveFileLink(probe, {
      path: 'src/index.ts',
      sessionId: 's1',
      line: 1,
    });
    expect(res.ok).toBe(false);
  });

  it('matches macOS /tmp <-> /private/tmp and /var <-> /private/var symlink aliases', async () => {
    const probe = makeProbe(
      {
        '/private/tmp/work': [entry('/private/tmp/work/out.log', '/private/tmp/work/out.log', false, 8)],
        '/var/log': [entry('/private/var/log/app.log', '/private/var/log/app.log', false, 16)],
      },
      '',
    );

    const tmpRes = await resolveFileLink(probe, { path: '/tmp/work/out.log' });
    expect(tmpRes).toMatchObject({
      ok: true,
      target: { entryKind: 'file', fullPath: '/private/tmp/work/out.log' },
    });

    const varRes = await resolveFileLink(probe, { path: '/private/var/log/app.log' });
    expect(varRes).toMatchObject({
      ok: true,
      target: { entryKind: 'file', fullPath: '/private/var/log/app.log' },
    });
  });

  it('preserves #3414: raw CWD at / never falls back to workspaceRoot or source root', async () => {
    const probe = makeProbe(
      {
        '': [entry('src', '/Users/admin/repo/src', true)],
        src: [entry('src/app.ts', '/Users/admin/repo/src/app.ts')],
        '/Users/admin/repo/src': [entry('/Users/admin/repo/src/app.ts', '/Users/admin/repo/src/app.ts')],
      },
      '/',
      { workspaceRoot: '/Users/admin/repo' },
    );
    const res = await resolveFileLink(probe, {
      path: 'src/app.ts',
      sessionId: 's1',
      workspaceRoot: '/Users/admin/repo',
    });
    expect(res).toMatchObject({
      ok: false,
      reason: expect.stringContaining('/src/app.ts'),
    });
  });

  it('classifies directories with childCount and sorted previewEntries and rejects file when directory hinted', async () => {
    const probe = makeProbe(
      {
        '': [entry('crates', '/Users/admin/repo/crates', true)],
        crates: [
          entry('crates/nession-mcp', '/Users/admin/repo/crates/nession-mcp', true),
          entry('crates/Cargo.toml', '/Users/admin/repo/crates/Cargo.toml', false, 10),
        ],
        'crates/nession-mcp': [
          entry('crates/nession-mcp/Cargo.toml', '/Users/admin/repo/crates/nession-mcp/Cargo.toml', false, 10),
          entry('crates/nession-mcp/src', '/Users/admin/repo/crates/nession-mcp/src', true),
        ],
      },
      '',
    );

    const dirRes = await resolveFileLink(probe, {
      path: 'crates/nession-mcp',
      isDirectoryHint: true,
      sessionId: 's1',
    });
    expect(dirRes).toEqual({
      ok: true,
      target: {
        entryKind: 'directory',
        path: 'crates/nession-mcp',
        fullPath: '/Users/admin/repo/crates/nession-mcp',
        name: 'nession-mcp',
        size: 0,
        childCount: 2,
        previewEntries: [
          { name: 'src', isDir: true },
          { name: 'Cargo.toml', isDir: false },
        ],
        resolutionSource: 'cwd',
      },
    });

    const mismatch = await resolveFileLink(probe, {
      path: 'crates/Cargo.toml',
      isDirectoryHint: true,
      sessionId: 's1',
    });
    expect(mismatch).toMatchObject({
      ok: false,
      reason: expect.stringContaining('not a directory'),
    });
  });
});
