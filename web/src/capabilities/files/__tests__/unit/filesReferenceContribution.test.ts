import { describe, expect, it, vi } from 'vitest';
import {
  filesReferenceContribution,
  resolveTerminalFileReference,
  type FileEntry,
  type FileOps,
} from '../../index';
import type { ReferenceContext, ReferenceMatch } from '@/product/terminal/reference';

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

    // Directory target is rejected.
    const dirOps = makeFileOps({
      listDir: vi.fn(async () => ({ entries: [entry('.claude/sub', true)] })),
    });
    const dirRes = await view.resolve!(
      makeMatch({ rawPath: '~/.claude/sub', normalizedPath: '~/.claude/sub', isAbsolute: false, isHomePath: true }),
      makeContext(dirOps),
      controller.signal,
    );
    expect(dirRes).toMatchObject({ status: 'unavailable', reason: expect.stringContaining('directory') });

    // Trailing slash, missing entry, ambiguous entries, and listDir failure all fail closed.
    const slashRes = await view.resolve!(
      makeMatch({ rawPath: '~/.claude/', normalizedPath: '~/.claude/', isAbsolute: false, isHomePath: true }),
      makeContext(fileOps),
      controller.signal,
    );
    expect(slashRes).toMatchObject({ status: 'unavailable' });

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
      target: { path: 'src/deep/target.py', name: 'target.py', size: 12, line: 7, column: 3 },
    });
  });
});
