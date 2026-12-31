import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
  clearFilesVerificationCache,
  filesReferenceContribution,
  resolveTerminalFileReference,
  type FileEntry,
  type FileOps,
} from '../../index';
import type { ObservedLogicalLine } from '@/platform/terminal-runtime/emulator';
import {
  TerminalReferenceEngine,
  TerminalReferenceRegistry,
  type ReferenceContext,
  type ReferenceMatch,
} from '@/product/terminal/reference';

function makeFileOps(overrides: Partial<FileOps> = {}): FileOps {
  return {
    listDir: vi.fn(async () => ({ entries: [] })),
    readFile: vi.fn(async () => ({ path: '', content: btoa('hello world'), mime_type: 'text/plain' })),
    writeFile: vi.fn(async () => ({ path: '', written: 0 })),
    deleteFile: vi.fn(async () => ({ path: '', success: true })),
    createDir: vi.fn(async () => ({ path: '', success: true })),
    renameFile: vi.fn(async () => ({ from: '', to: '', success: true })),
    getCwd: vi.fn(async () => ({ path: 'src' })),
    uploadFile: vi.fn(async () => ({ path: '', written: 0 })),
    base64Decode: (s) => atob(s),
    base64Encode: (s) => btoa(s),
    ...overrides,
  };
}

function makeContext(fileOps?: FileOps): ReferenceContext {
  return {
    scope: {
      sessionId: 'sess-1',
      instanceId: 'inst-1',
      agentId: 'agent-1',
      sourceId: 'src-1',
      contextRevision: 1,
    },
    origin: 'live',
    services: fileOps ? { fileOps } : {},
  };
}

function makeMatch(data: unknown): ReferenceMatch {
  return {
    id: 'm1',
    capabilityId: 'files',
    viewId: 'files:preview',
    title: 'settings.json',
    evidence: [],
    data,
  };
}

function entry(path: string, isDir = false): FileEntry {
  const name = path.includes('/') ? path.slice(path.lastIndexOf('/') + 1) : path;
  return { name, path, full_path: path, is_dir: isDir, size: 12, modified: 0 };
}

describe('filesReferenceContribution', () => {
  const view = filesReferenceContribution.views[0]!;

  beforeEach(() => {
    clearFilesVerificationCache();
  });

  it('participates only when fileOps service is present', () => {
    expect(filesReferenceContribution.participates?.(makeContext())).toBe(false);
    expect(filesReferenceContribution.participates?.(makeContext(makeFileOps()))).toBe(true);
  });

  it('returns unavailable when fileOps or match data is missing', async () => {
    const controller = new AbortController();
    const res = await view.resolve!(makeMatch({}), makeContext(), controller.signal);
    expect(res).toEqual({
      status: 'unavailable',
      reason: 'No authorized Files source is available for this Session.',
    });
  });

  it('resolves home-relative references strictly via parent listDir without basename scan', async () => {
    const controller = new AbortController();
    const fileOps = makeFileOps({
      listDir: vi.fn(async (dir) => {
        if (dir === '.claude') {
          return { entries: [entry('.claude/settings.json')] };
        }
        return { entries: [] };
      }),
    });

    const ok = await view.resolve!(
      makeMatch({
        rawPath: '~/.claude/settings.json',
        normalizedPath: '~/.claude/settings.json',
        isAbsolute: false,
        isHomePath: true,
        line: 3,
      }),
      makeContext(fileOps),
      controller.signal,
    );
    expect(ok).toMatchObject({
      status: 'ready',
      resolvedPath: '.claude/settings.json',
      line: 3,
      snippet: 'hello world',
    });

    // Directory target resolves cleanly as entryKind: 'directory' (#5828 SC-06).
    const dirOps = makeFileOps({
      listDir: vi.fn(async (dir) => {
        if (dir === '.claude/sub') {
          return { entries: [entry('.claude/sub/a.json')] };
        }
        return { entries: [entry('.claude/sub', true)] };
      }),
    });
    const dirRes = await view.resolve!(
      makeMatch({ rawPath: '~/.claude/sub', normalizedPath: '~/.claude/sub', isAbsolute: false, isHomePath: true }),
      makeContext(dirOps),
      controller.signal,
    );
    expect(dirRes).toMatchObject({
      status: 'ready',
      entryKind: 'directory',
      resolvedPath: '.claude/sub',
      childCount: 1,
      previewEntries: [{ name: 'a.json', isDir: false }],
    });

    // Missing entry, ambiguous entries, and listDir failure all fail closed.
    const missingRes = await view.resolve!(
      makeMatch({ rawPath: '~/nope.txt', normalizedPath: '~/nope.txt', isAbsolute: false, isHomePath: true }),
      makeContext(makeFileOps({ listDir: vi.fn(async () => ({ entries: [] })) })),
      controller.signal,
    );
    expect(missingRes).toMatchObject({ status: 'unavailable', reason: expect.stringContaining('moved or deleted') });

    const ambigRes = await view.resolve!(
      makeMatch({ rawPath: '~/dup.txt', normalizedPath: '~/dup.txt', isAbsolute: false, isHomePath: true }),
      makeContext(makeFileOps({ listDir: vi.fn(async () => ({ entries: [entry('dup.txt'), entry('dup.txt')] })) })),
      controller.signal,
    );
    expect(ambigRes).toMatchObject({ status: 'unavailable', reason: expect.stringContaining('ambiguous') });

    const errRes = await view.resolve!(
      makeMatch({ rawPath: '~/err.txt', normalizedPath: '~/err.txt', isAbsolute: false, isHomePath: true }),
      makeContext(makeFileOps({ listDir: vi.fn(async () => { throw new Error('boom'); }) })),
      controller.signal,
    );
    expect(errRes).toMatchObject({ status: 'unavailable' });
  });

  it('degrades snippet gracefully on readFile failure and honours AbortSignal', async () => {
    const fileOps = makeFileOps({
      listDir: vi.fn(async () => ({ entries: [entry('src/app.ts')] })),
      readFile: vi.fn(async () => { throw new Error('unreadable'); }),
    });
    const res = await view.resolve!(
      makeMatch({
        rawPath: 'app.ts',
        normalizedPath: 'app.ts',
        isAbsolute: false,
        isHomePath: false,
      }),
      makeContext(fileOps),
      new AbortController().signal,
    );
    expect(res).toMatchObject({ status: 'ready', resolvedPath: 'src/app.ts', snippet: '' });

    const aborted = new AbortController();
    aborted.abort();
    const abortedRes = await view.resolve!(
      makeMatch({
        rawPath: 'app.ts',
        normalizedPath: 'app.ts',
        isAbsolute: false,
        isHomePath: false,
      }),
      makeContext(fileOps),
      aborted.signal,
    );
    expect(abortedRes).toEqual({ status: 'unavailable', reason: 'Cancelled.' });
  });

  it('skips CWD join when resolveTerminalFileReference receives resolved: true', async () => {
    const getCwd = vi.fn(async () => ({ path: 'src/deep' }));
    const fileOps = makeFileOps({
      getCwd,
      listDir: vi.fn(async (dir) => (dir === 'src/deep' ? { entries: [entry('src/deep/target.py')] } : { entries: [] })),
    });
    const res = await resolveTerminalFileReference(fileOps, 'sess-1', {
      path: 'src/deep/target.py',
      line: 7,
      column: 3,
      resolved: true,
    });
    expect(getCwd).not.toHaveBeenCalled();
    expect(res).toEqual({
      ok: true,
      target: {
        entryKind: 'file',
        path: 'src/deep/target.py',
        fullPath: 'src/deep/target.py',
        name: 'target.py',
        size: 12,
        line: 7,
        column: 3,
        resolutionSource: 'absolute',
      },
    });
  });

  it('SC-04: gates ambiguous and unverified relative paths via verify() with parent-dir caching and zero replay calls', async () => {
    const listDir = vi.fn(async (dir: string) => {
      if (dir === 'src') {
        return { entries: [entry('src/real.ts'), entry('src/other.ts')] };
      }
      return { entries: [] };
    });
    const getCwd = vi.fn(async () => ({ path: '' }));
    const fileOps = makeFileOps({ listDir, getCwd });

    const registry = new TerminalReferenceRegistry();
    registry.register(filesReferenceContribution);
    const engine = new TerminalReferenceEngine({
      scope: {
        sessionId: 'sess-verify',
        instanceId: 'inst-1',
        agentId: 'agent-1',
        sourceId: 'src-verify',
        contextRevision: 1,
      },
      registry,
      services: { fileOps },
    });

    const line: ObservedLogicalLine = {
      buffer: 'normal',
      generation: 1,
      logicalLineId: 'L1',
      revision: 1,
      startBufferLine: 1,
      endBufferLine: 1,
      text: 'Check src/real.ts src/other.ts src/missing.ts fake.ts',
      osc8Spans: [],
      visible: true,
    };

    // Replay must issue zero network/service calls.
    engine.scanLines([line], 'replay', 'visible');
    await new Promise((r) => setTimeout(r, 20));
    expect(listDir).not.toHaveBeenCalled();
    expect(engine.store.size).toBe(0);

    // Live scan schedules verification; nothing enters store until confirmed.
    engine.scanLines([line], 'live', 'visible');
    expect(engine.store.size).toBe(0);

    await vi.waitFor(() => expect(engine.store.size).toBe(2));
    const labels = engine.store.listAll().map((r) => r.target.label).sort();
    expect(labels).toEqual(['src/other.ts', 'src/real.ts']);
    // All 3 files under src/ share ONE cached listDir('src') call!
    expect(listDir.mock.calls.filter((args) => args[0] === 'src')).toHaveLength(1);
    engine.dispose();
  });

  it('SC-04: resolves git diff a/ b/ fallback and home-relative ~/ paths on workspace-rooted fileOps', async () => {
    const fileOps = makeFileOps({
      getCwd: vi.fn(async () => ({ path: '/Users/alice/repo/sub' })),
      listDir: vi.fn(async (dir: string) => {
        if (dir === '/Users/alice/repo') {
          return { entries: [entry('/Users/alice/repo/app.ts')] };
        }
        if (dir === '/Users/alice/.claude') {
          return { entries: [entry('/Users/alice/.claude/settings.json')] };
        }
        if (dir === '/Users/alice/repo/sub/src') {
          return { entries: [entry('/Users/alice/repo/sub/src/diff.ts')] };
        }
        return { entries: [] };
      }),
    });

    const diffRes = await resolveTerminalFileReference(fileOps, 'sess-1', {
      path: 'a/src/diff.ts',
      diffPrefix: 'a',
    });
    expect(diffRes).toMatchObject({ ok: true, target: { path: '/Users/alice/repo/sub/src/diff.ts' } });

    const wsFallback = await resolveTerminalFileReference(fileOps, 'sess-1', {
      path: 'app.ts',
      workspaceRoot: '/Users/alice/repo',
    });
    expect(wsFallback).toMatchObject({ ok: true, target: { path: '/Users/alice/repo/app.ts' } });

    // #3414: cwd at '/' must NEVER fall back to workspaceRoot!
    const rootOps = makeFileOps({
      getCwd: vi.fn(async () => ({ path: '/' })),
      listDir: vi.fn(async (dir: string) => {
        if (dir === '/Users/alice/repo') {
          return { entries: [entry('/Users/alice/repo/app.ts')] };
        }
        return { entries: [] };
      }),
    });
    const rootRes = await resolveTerminalFileReference(rootOps, 'sess-1', {
      path: 'app.ts',
      workspaceRoot: '/Users/alice/repo',
    });
    expect(rootRes).toMatchObject({ ok: false, reason: expect.stringContaining('/app.ts') });

    // ~/ resolves against inferred POSIX home root when source is workspace-rooted.
    const homeRes = await filesReferenceContribution.views[0]!.resolve!(
      makeMatch({
        rawPath: '~/.claude/settings.json',
        normalizedPath: '~/.claude/settings.json',
        isAbsolute: false,
        isHomePath: true,
      }),
      makeContext(fileOps),
      new AbortController().signal,
    );
    expect(homeRes).toMatchObject({
      status: 'ready',
      resolvedPath: '/Users/alice/.claude/settings.json',
    });
  });

  it('SC-04: confirms duplicate echo and output occurrences of a git-diff path in the same batch', async () => {
    const listDir = vi.fn(async (dir: string) => {
      if (dir === 'a/src/deep') {
        throw new Error('not_found: a/src/deep');
      }
      if (dir === 'src/deep') {
        return { entries: [entry('src/deep/target.py')] };
      }
      return { entries: [] };
    });
    const getCwd = vi.fn(async () => ({ path: '' }));
    const fileOps = makeFileOps({ listDir, getCwd });

    const registry = new TerminalReferenceRegistry();
    registry.register(filesReferenceContribution);
    const engine = new TerminalReferenceEngine({
      scope: {
        sessionId: 'sess-diff-dup',
        instanceId: 'inst-1',
        agentId: 'agent-1',
        sourceId: 'src-diff-dup',
        contextRevision: 1,
      },
      registry,
      services: { fileOps },
    });

    const echoLine: ObservedLogicalLine = {
      buffer: 'normal',
      generation: 1,
      logicalLineId: 'L1',
      revision: 1,
      startBufferLine: 1,
      endBufferLine: 1,
      text: "runner:~$ printf ' %s\\n' 'a/src/deep/target.py'",
      osc8Spans: [],
      visible: true,
    };
    const outputLine: ObservedLogicalLine = {
      buffer: 'normal',
      generation: 1,
      logicalLineId: 'L2',
      revision: 1,
      startBufferLine: 2,
      endBufferLine: 2,
      text: ' a/src/deep/target.py',
      osc8Spans: [],
      visible: true,
    };

    engine.scanLines([echoLine, outputLine], 'live', 'visible');

    await vi.waitFor(() => {
      expect(engine.store.findHit(echoLine, echoLine.text.indexOf('a/src/deep/target.py') + 2)).not.toBeNull();
      expect(engine.store.findHit(outputLine, 3)).not.toBeNull();
    });
    expect(listDir.mock.calls.filter((args) => args[0] === 'a/src/deep')).toHaveLength(1);
    expect(listDir.mock.calls.filter((args) => args[0] === 'src/deep')).toHaveLength(1);
    engine.dispose();
  });

  it('#5828 SC-02: rejects unverified absolute HTTP route tokens while confirming real absolute files and explicit file:// URIs', async () => {
    const listDir = vi.fn(async (dir: string) => {
      if (dir === '/etc') {
        return { entries: [{ ...entry('/etc/hosts'), full_path: '/etc/hosts' }] };
      }
      throw new Error(`not_found: ${dir}`);
    });
    const fileOps = makeFileOps({ listDir, getCwd: vi.fn(async () => ({ path: '' })) });
    const registry = new TerminalReferenceRegistry();
    registry.register(filesReferenceContribution);
    const engine = new TerminalReferenceEngine({
      scope: {
        sessionId: 'sess-abs-gate',
        instanceId: 'inst-1',
        agentId: 'agent-1',
        sourceId: 'src-abs-gate',
        contextRevision: 1,
      },
      registry,
      services: { fileOps },
    });

    const line: ObservedLogicalLine = {
      buffer: 'normal',
      generation: 1,
      logicalLineId: 'L-abs',
      revision: 1,
      startBufferLine: 1,
      endBufferLine: 1,
      text: 'Routes /api/v1/sessions /v2/manifests /mcp /ws Real /etc/hosts Explicit file:///virtual/doc.md',
      osc8Spans: [],
      visible: true,
    };

    engine.scanLines([line], 'live', 'visible');
    // Immediately after scan: ONLY explicit file:// is confirmed; /api, /v2, /mcp, /ws, and /etc/hosts are pending.
    expect(engine.store.listAll().map((r) => r.target.label)).toEqual(['/virtual/doc.md']);

    await vi.waitFor(() => expect(engine.store.size).toBe(2));
    const labels = engine.store.listAll().map((r) => r.target.label).sort();
    expect(labels).toEqual(['/etc/hosts', '/virtual/doc.md']);
    engine.dispose();
  });

  it('#5828 SC-06: verifies directories and serves preview from cached listDir without extra RPC', async () => {
    const listDir = vi.fn(async (dir: string) => {
      if (dir === 'crates') {
        return { entries: [entry('crates/nession-mcp', true)] };
      }
      if (dir === 'crates/nession-mcp') {
        return { entries: [entry('crates/nession-mcp/Cargo.toml'), entry('crates/nession-mcp/src', true)] };
      }
      return { entries: [] };
    });
    const fileOps = makeFileOps({ listDir, getCwd: vi.fn(async () => ({ path: '' })) });
    const registry = new TerminalReferenceRegistry();
    registry.register(filesReferenceContribution);
    const engine = new TerminalReferenceEngine({
      scope: {
        sessionId: 'sess-dir',
        instanceId: 'inst-1',
        agentId: 'agent-1',
        sourceId: 'src-dir',
        contextRevision: 1,
      },
      registry,
      services: { fileOps },
    });

    const line: ObservedLogicalLine = {
      buffer: 'normal',
      generation: 1,
      logicalLineId: 'L-dir',
      revision: 1,
      startBufferLine: 1,
      endBufferLine: 1,
      text: 'Inspect crates/nession-mcp/',
      osc8Spans: [],
      visible: true,
    };

    engine.scanLines([line], 'live', 'visible');
    await vi.waitFor(() => expect(engine.store.size).toBe(1));
    const ref = engine.store.listAll()[0]!;
    expect(ref.target.kind).toBe('directory');

    const callsBeforeView = listDir.mock.calls.length;
    const resolved = await view.resolve!(ref.matches[0]!, engine.buildContext('live'), new AbortController().signal);
    expect(resolved).toMatchObject({
      status: 'ready',
      entryKind: 'directory',
      resolvedPath: 'crates/nession-mcp',
      childCount: 2,
    });
    // Zero extra RPC calls when directory cache is warm!
    expect(listDir).toHaveBeenCalledTimes(callsBeforeView);
    engine.dispose();
  });
});
