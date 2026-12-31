import { describe, expect, it, vi } from 'vitest';
import type { ObservedLogicalLine } from '@/platform/terminal-runtime/emulator';
import type { TerminalContentObserver } from '@/platform/terminal-runtime/TerminalContentObserver';
import {
  createIssueFixtureContribution,
  isAllowedExternalUrl,
  recognizeCommonCandidates,
  SessionReferenceStore,
  TerminalReferenceEngine,
  TerminalReferenceRegistry,
  urlReferenceContribution,
  VerificationScheduler,
  type ReferenceScope,
  type TerminalReferenceContribution,
} from '../../index';
import { filesReferenceContribution, type FileOps } from '@/capabilities/files';
import { claudeCodeReferenceContribution } from '@/capabilities/claude-code';

function makeScope(overrides: Partial<ReferenceScope> = {}): ReferenceScope {
  return {
    sessionId: 'sess-1',
    instanceId: 'inst-1',
    agentId: 'agent-1',
    sourceId: 'source-1',
    repoKey: 'BestNathan/nession',
    contextRevision: 1,
    ...overrides,
  };
}

function makeLine(
  text: string,
  overrides: Partial<ObservedLogicalLine> = {},
): ObservedLogicalLine {
  return {
    buffer: 'normal',
    generation: 1,
    logicalLineId: 'normal-1-L1',
    revision: 1,
    startBufferLine: 1,
    endBufferLine: 1,
    text,
    osc8Spans: [],
    visible: true,
    ...overrides,
  };
}

function makeMockFileOps(overrides: Partial<FileOps> = {}): FileOps {
  return {
    listDir: vi.fn(async (dir: string) => {
      if (dir === '.claude' || dir === '/Users/alice/.claude') {
        return {
          entries: [{
            name: 'settings.json',
            path: '.claude/settings.json',
            full_path: '/Users/alice/.claude/settings.json',
            is_dir: false,
            size: 12,
            modified: 0,
          }],
        };
      }
      return { entries: [] };
    }),
    readFile: vi.fn(async () => ({ path: '', content: '', mime_type: 'text/plain' })),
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

const DummyView = () => null;

describe('Terminal Reference Engine (SC-01/02/03/08/10)', () => {
  it('SC-01: common path/URL/OSC 8 and autonomous #4899 produce peer Discoveries; Files and Claude coexist', async () => {
    const registry = new TerminalReferenceRegistry();
    registry.register(filesReferenceContribution);
    registry.register(claudeCodeReferenceContribution);
    registry.register(urlReferenceContribution);

    const line = makeLine(
      'Load ~/.claude/settings.json https://docs.example.org/guide Notes #4899',
      {
        osc8Spans: [{ start: 62, end: 67, uri: 'https://docs.example.org/releases' }],
      },
    );

    const candidates = recognizeCommonCandidates(line);
    expect(candidates.map((c) => c.kind)).toEqual(['path', 'url', 'osc8']);

    const engine = new TerminalReferenceEngine({
      scope: makeScope(),
      registry,
      services: { fileOps: makeMockFileOps() },
    });
    engine.scanLines([line], 'live', 'visible');

    const settingsStart = line.text.indexOf('~/.claude/settings.json');
    await vi.waitFor(() => {
      const hit = engine.store.findHit(line, settingsStart + 5);
      expect(hit).not.toBeNull();
      expect(hit!.matches.map((m) => m.capabilityId).sort()).toEqual(['claude-code', 'files']);
    });
    // Peer capabilities on ~/.claude/settings.json merge into ONE deduplicated Reference!
    expect(engine.store.listForCapsule().visible.filter((r) => r.target.label === '~/.claude/settings.json')).toHaveLength(1);
  });

  it('SC-01: registry rejects duplicate capabilityId, duplicate viewId, and un-namespaced views', () => {
    const registry = new TerminalReferenceRegistry();
    const contrib: TerminalReferenceContribution = {
      capabilityId: 'demo',
      label: 'Demo',
      views: [{ id: 'demo:view', render: DummyView }],
    };
    registry.register(contrib);
    expect(() => registry.register(contrib)).toThrow(/Duplicate/);
    expect(() =>
      registry.register({
        capabilityId: 'other',
        label: 'Other',
        views: [{ id: 'badview', render: DummyView }],
      }),
    ).toThrow(/namespaced/);
  });

  it('SC-02: merges confirmed same-resource occurrences and isolates across scopes / provisional CWDs', () => {
    const registry = new TerminalReferenceRegistry();
    registry.register(urlReferenceContribution);
    registry.register(filesReferenceContribution);

    const engine = new TerminalReferenceEngine({
      scope: makeScope(),
      registry,
      services: { fileOps: makeMockFileOps() },
    });

    const line1 = makeLine('See https://example.org/a and https://example.org/a', {
      logicalLineId: 'L1',
      startBufferLine: 1,
      endBufferLine: 1,
    });
    engine.scanLines([line1], 'live', 'visible');
    const urlRef = engine.store.get('id:url:https://example.org/a');
    expect(urlRef).toBeDefined();
    expect(urlRef!.occurrences).toHaveLength(2);

    // Changing session instance isolates store completely.
    engine.updateContext({ scope: makeScope({ instanceId: 'inst-2' }) });
    expect(engine.store.size).toBe(0);

    // Reflow updates coordinates (same revision) without dropping Reference identity; invalidated generation marks non-locatable.
    const reflowed = makeLine('See https://example.org/a', {
      logicalLineId: 'L2',
      startBufferLine: 1,
      endBufferLine: 1,
      revision: 1,
    });
    engine.scanLines([reflowed], 'live', 'visible');
    engine.store.syncVisibleLines(
      'normal',
      1,
      { start: 1, end: 10 },
      new Map([['L2', { startBufferLine: 5, endBufferLine: 6, revision: 1 }]]),
    );
    expect(engine.store.get('id:url:https://example.org/a')!.occurrences[0]!.span.startBufferLine).toBe(5);

    engine.store.invalidateBuffer('normal', 2);
    expect(engine.store.get('id:url:https://example.org/a')!.occurrences[0]!.locatable).toBe(false);
  });

  it('SC-03: evicts stale occurrences when logicalLineId advances revision and suppresses no-op emits', () => {
    const registry = new TerminalReferenceRegistry();
    registry.register(urlReferenceContribution);
    const engine = new TerminalReferenceEngine({
      scope: makeScope(),
      registry,
    });
    const emitListener = vi.fn();
    engine.store.subscribe(emitListener);

    const rev1 = makeLine('https://example.org/first', {
      logicalLineId: 'L-stream',
      revision: 1,
      startBufferLine: 1,
      endBufferLine: 1,
    });
    engine.scanLines([rev1], 'live', 'visible');
    expect(engine.store.findHit(rev1, 4)).not.toBeNull();
    const emitsAfterFirst = emitListener.mock.calls.length;

    // Identical rescan must not emit redundant store updates.
    engine.scanLines([rev1], 'live', 'visible');
    expect(emitListener).toHaveBeenCalledTimes(emitsAfterFirst);

    // Overwrite line with revision 2 -> rev1 ghost occurrence MUST be evicted.
    const rev2 = makeLine('https://example.org/second', {
      logicalLineId: 'L-stream',
      revision: 2,
      startBufferLine: 1,
      endBufferLine: 1,
    });
    engine.handleContentChange({
      kind: 'lines',
      buffer: 'normal',
      generation: 1,
      origin: 'live',
      visibleStartLine: 1,
      visibleEndLine: 10,
      changedLines: [rev2],
    });

    // Old revision line cannot hit anything.
    expect(engine.store.findHit(rev1, 4)).toBeNull();
    expect(engine.store.get('id:url:https://example.org/first')).toBeUndefined();
    // New revision hits the updated reference.
    const hit2 = engine.store.findHit(rev2, 4);
    expect(hit2).not.toBeNull();
    expect(hit2!.reference.id).toBe('id:url:https://example.org/second');
  });

  it('SC-03: #4899 domain fixture publishes only on confirmed single-repo verification and fences stale scopes', async () => {
    const calls: { repoKey: string; issueNumber: number }[] = [];
    let resolvePending!: (val: { status: 'confirmed'; kind: 'issue'; title: string; state: string }) => void;
    const verifier = vi.fn(async (req: { repoKey: string; issueNumber: number }) => {
      calls.push(req);
      if (req.issueNumber === 4899) {
        return new Promise<{ status: 'confirmed'; kind: 'issue'; title: string; state: string }>((res) => {
          resolvePending = res;
        });
      }
      if (req.issueNumber === 404) {
        return { status: 'rejected' as const, reason: 'not found' };
      }
      return { status: 'unknown' as const, reason: 'network error' };
    });

    const registry = new TerminalReferenceRegistry();
    registry.register(createIssueFixtureContribution(verifier, DummyView));

    // Ambiguous / missing repo -> participates returns false, 0 verifier calls.
    const noRepoEngine = new TerminalReferenceEngine({
      scope: makeScope({ repoKey: undefined }),
      registry,
    });
    noRepoEngine.scanLines([makeLine('Fix #4899')], 'live', 'visible');
    await Promise.resolve();
    expect(calls).toHaveLength(0);
    expect(noRepoEngine.store.size).toBe(0);

    // Single repo -> pending does NOT enter store until confirmed.
    const engine = new TerminalReferenceEngine({
      scope: makeScope({ repoKey: 'BestNathan/nession' }),
      registry,
      scheduler: new VerificationScheduler({ maxConcurrency: 2 }),
    });
    engine.scanLines([makeLine('Fix #4899 #4899 #404 #500')], 'live', 'visible');
    expect(engine.store.size).toBe(0);

    await vi.waitFor(() => expect(calls.length).toBeGreaterThanOrEqual(2));
    // Verify raw terminal line text was NEVER passed to verifier (SC-10).
    expect(Object.keys(calls[0]!).sort()).toEqual(['issueNumber', 'repoKey']);

    // Stale scope change before #4899 resolves -> late response must be dropped.
    engine.updateContext({ scope: makeScope({ sessionId: 'sess-2', instanceId: 'inst-2' }) });
    resolvePending({ status: 'confirmed', kind: 'issue', title: 'Stale issue', state: 'open' });
    await new Promise((r) => setTimeout(r, 20));
    expect(engine.store.size).toBe(0);
  });

  it('SC-08: plugin disable revokes matches and throwing plugins never break peers', async () => {
    const registry = new TerminalReferenceRegistry();
    registry.register(filesReferenceContribution);
    registry.register(claudeCodeReferenceContribution);
    registry.register({
      capabilityId: 'broken',
      label: 'Broken',
      participates() { throw new Error('boom participates'); },
      recognize() { throw new Error('boom recognize'); },
      match() { throw new Error('boom match'); },
      views: [{ id: 'broken:v', render: DummyView }],
    });

    const engine = new TerminalReferenceEngine({
      scope: makeScope(),
      registry,
      services: { fileOps: makeMockFileOps() },
    });
    const line = makeLine('Edit ~/.claude/settings.json');
    engine.scanLines([line], 'live', 'visible');

    expect(engine.getDiagnostics().length).toBeGreaterThanOrEqual(1);
    await vi.waitFor(() => {
      const hitBefore = engine.store.findHit(line, 10);
      expect(hitBefore!.matches.map((m) => m.capabilityId).sort()).toEqual(['claude-code', 'files']);
    });

    engine.disableCapability('claude-code');
    const hitAfter = engine.store.findHit(line, 10);
    expect(hitAfter!.matches.map((m) => m.capabilityId)).toEqual(['files']);
  });

  it('#5828 SC-04/SC-05: stitches split-batch streaming rows via neighbor window and computes union anchorRect', () => {
    const registry = new TerminalReferenceRegistry();
    registry.register(urlReferenceContribution);
    const engine = new TerminalReferenceEngine({
      scope: makeScope({ sessionId: 'sess-stream', instanceId: 'inst-stream' }),
      registry,
    });

    const row1 = makeLine('│ https://docs.example.org/architecture/terminal-reference/ │', {
      logicalLineId: 'L1',
      startBufferLine: 1,
      endBufferLine: 1,
    });
    const row2 = makeLine('│ wrap-stitching/details-section-5828                       │', {
      logicalLineId: 'L2',
      startBufferLine: 2,
      endBufferLine: 2,
    });

    let rows: ObservedLogicalLine[] = [row1];
    const observer = {
      subscribe: () => () => {},
      snapshotVisibleLines: () => rows,
      readLogicalRange: (start: number, end: number) =>
        rows.filter((r) => r.startBufferLine >= start && r.startBufferLine <= end),
      readLogicalWindow: (center: number, radius = 7) =>
        rows.filter((r) => r.startBufferLine >= center - radius && r.startBufferLine <= center + radius),
      hitTestPoint: () => ({
        line: row1,
        offset: 10,
        anchorRect: { left: 10, top: 20, right: 18, bottom: 36, width: 8, height: 16 },
      }),
      spanClientRects: (span: { segments?: readonly { startBufferLine: number }[] }) =>
        span.segments && span.segments.length >= 2
          ? [
              { left: 10, top: 20, right: 200, bottom: 36, width: 190, height: 16 },
              { left: 10, top: 36, right: 140, bottom: 52, width: 130, height: 16 },
            ]
          : [{ left: 10, top: 20, right: 200, bottom: 36, width: 190, height: 16 }],
    } as unknown as TerminalContentObserver;

    engine.attachObserver(observer);
    // Batch 1 only has row1 -> truncated URL.
    expect(engine.store.get('id:url:https://docs.example.org/architecture/terminal-reference/wrap-stitching/details-section-5828')).toBeUndefined();

    // Batch 2 arrives with row2 -> streaming neighbor window stitches row1+row2 and supersedes truncated row1.
    rows = [row1, row2];
    engine.handleContentChange({
      kind: 'lines',
      buffer: 'normal',
      generation: 1,
      origin: 'live',
      visibleStartLine: 1,
      visibleEndLine: 10,
      changedLines: [row2],
    });

    const stitchedRef = engine.store.get('id:url:https://docs.example.org/architecture/terminal-reference/wrap-stitching/details-section-5828');
    expect(stitchedRef).toBeDefined();
    expect(engine.store.get('id:url:https://docs.example.org/architecture/terminal-reference/')).toBeUndefined();

    // hitTest uses union bounding box of both highlightRects, not single cell.
    const hit = engine.hitTest(12, 24);
    expect(hit).not.toBeNull();
    expect(hit!.highlightRects).toHaveLength(2);
    expect(hit!.anchorRect).toEqual({
      left: 10,
      top: 20,
      right: 200,
      bottom: 52,
      width: 190,
      height: 32,
    });
  });

  it('SC-10: rejects unsafe URL schemes and never calls verify() during replay', async () => {
    expect(isAllowedExternalUrl('https://example.com')).toBe(true);
    expect(isAllowedExternalUrl('http://localhost:3000')).toBe(true);
    expect(isAllowedExternalUrl('javascript:alert(1)')).toBe(false);
    expect(isAllowedExternalUrl('data:text/html,<script>x</script>')).toBe(false);
    expect(isAllowedExternalUrl('file:///etc/passwd')).toBe(false);

    const line = makeLine('bad javascript:alert(1) data:text/plain,hi file:///etc/passwd https://ok.example/x');
    const candidates = recognizeCommonCandidates(line);
    const urls = candidates.filter((c) => c.kind === 'url').map((c) => c.raw);
    expect(urls).toEqual(['https://ok.example/x']);

    const verifier = vi.fn(async () => ({
      status: 'confirmed' as const,
      kind: 'issue' as const,
      title: 'Should not run on replay',
      state: 'open',
    }));
    const registry = new TerminalReferenceRegistry();
    registry.register(createIssueFixtureContribution(verifier, DummyView));

    const engine = new TerminalReferenceEngine({
      scope: makeScope(),
      registry,
    });
    engine.scanLines([makeLine('Historical #4899')], 'replay', 'visible');
    await new Promise((r) => setTimeout(r, 20));
    expect(verifier).not.toHaveBeenCalled();

    // Bounded recent store cap (SC-09).
    const store = new SessionReferenceStore(makeScope(), { maxRecent: 200 });
    for (let i = 0; i < 250; i += 1) {
      store.upsertConfirmed(
        {
          capabilityId: 'url',
          source: 'candidate',
          target: { kind: 'url', identity: `https://example.com/${i}`, label: `u${i}`, data: {} },
          span: {
            buffer: 'normal',
            generation: 1,
            logicalLineId: `L${i}`,
            revision: 1,
            startBufferLine: i + 1,
            endBufferLine: i + 1,
            start: 0,
            end: 5,
          },
          viewId: 'url:inspect',
          title: `u${i}`,
          data: {},
          verification: 'confirmed',
        },
        `https://example.com/${i}`,
        false,
      );
    }
    expect(store.size).toBe(200);
    expect(store.recentEvictions).toBe(50);
  });
});
