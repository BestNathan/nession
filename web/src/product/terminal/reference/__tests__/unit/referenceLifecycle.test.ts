import { afterEach, describe, expect, it, vi } from 'vitest';
import type { ObservedLogicalLine } from '@/platform/terminal-runtime/emulator';
import {
  ReferencePresentationController,
  SessionReferenceStore,
  TerminalReferenceRegistry,
  VerificationScheduler,
  type ReferenceContext,
  type ReferenceDiscovery,
  type ReferenceScope,
  type TerminalReferenceContribution,
} from '../../index';

const DummyView = () => null;

function makeScope(overrides: Partial<ReferenceScope> = {}): ReferenceScope {
  return {
    sessionId: 's-1',
    instanceId: 'i-1',
    agentId: 'a-1',
    sourceId: 'src-1',
    repoKey: 'BestNathan/nession',
    contextRevision: 1,
    ...overrides,
  };
}

function makeLine(text: string): ObservedLogicalLine {
  return {
    buffer: 'normal',
    generation: 1,
    logicalLineId: 'L1',
    revision: 1,
    startBufferLine: 0,
    endBufferLine: 0,
    text,
    osc8Spans: [],
    visible: true,
  };
}

function makeContext(origin: 'live' | 'replay' = 'live', scopeOverrides: Partial<ReferenceScope> = {}): ReferenceContext {
  return { scope: makeScope(scopeOverrides), origin, services: {} };
}

function makeDiscovery(capId: string, label: string, identity = label): ReferenceDiscovery {
  return {
    capabilityId: capId,
    source: 'candidate',
    target: { kind: 'file', identity, label, data: {} },
    span: {
      buffer: 'normal',
      generation: 1,
      logicalLineId: 'L1',
      revision: 1,
      startBufferLine: 0,
      endBufferLine: 0,
      start: 0,
      end: label.length,
    },
    viewId: `${capId}:v`,
    title: label,
    data: {},
    verification: 'confirmed',
  };
}

describe('TerminalReferenceRegistry validation', () => {
  it('rejects empty capabilityId, empty views, and duplicate view ids', () => {
    const registry = new TerminalReferenceRegistry();
    expect(() =>
      registry.register({ capabilityId: '  ', label: 'Bad', views: [{ id: 'x:v', render: DummyView }] }),
    ).toThrow(/non-empty/);
    expect(() =>
      registry.register({ capabilityId: 'empty', label: 'Empty', views: [] }),
    ).toThrow(/at least one view/);

    const first: TerminalReferenceContribution = {
      capabilityId: 'alpha',
      label: 'Alpha',
      views: [{ id: 'alpha:v', render: DummyView }],
    };
    const unregFirst = registry.register(first);
    expect(registry.has('alpha')).toBe(true);
    expect(registry.list()).toHaveLength(1);
    expect(registry.getContribution('alpha')).toBe(first);
    expect(registry.getView('alpha:v')?.contribution).toBe(first);

    unregFirst();
    expect(registry.has('alpha')).toBe(false);
    // Double unregister is a safe no-op.
    unregFirst();
    expect(registry.list()).toHaveLength(0);

    // Duplicate view id within a single registration throws cleanly.
    expect(() =>
      registry.register({
        capabilityId: 'dup',
        label: 'Dup',
        views: [
          { id: 'dup:same', render: DummyView },
          { id: 'dup:same', render: DummyView },
        ],
      }),
    ).toThrow(/Duplicate Reference view id/);
  });
});

describe('ReferencePresentationController lifecycle', () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it('handles hover enter/cancel/leave, pointerInPanel, pinning, back, and dismiss', () => {
    vi.useFakeTimers();
    const store = new SessionReferenceStore(makeScope());
    const line = makeLine('~/.claude/settings.json');
    store.upsertConfirmed(makeDiscovery('files', '~/.claude/settings.json', 'shared:settings'), '~/.claude/settings.json', true);
    store.upsertConfirmed(makeDiscovery('claude-code', '~/.claude/settings.json', 'shared:settings'), '~/.claude/settings.json', true);
    const rawHit = store.findHit(line, 4);
    expect(rawHit).not.toBeNull();
    const hit = {
      ...rawHit!,
      anchorRect: { left: 10, top: 20, right: 120, bottom: 36, width: 110, height: 16 },
    };

    const controller = new ReferencePresentationController(store, { hoverEnterMs: 300, hoverLeaveMs: 200 });
    const events: string[] = [];
    const unsub = controller.subscribe(() => {
      events.push(`${controller.snapshot.surface}:${controller.snapshot.phase}`);
    });

    // Hover highlight reveals immediately (0ms) ahead of the 300ms Picker delay.
    controller.scheduleHoverOpen(hit);
    expect(controller.snapshot.phase).toBeNull();
    expect(controller.snapshot.highlightRects).toEqual([hit.anchorRect]);
    expect(controller.snapshot.hoveredReferenceId).toBe(hit.reference.id);

    vi.advanceTimersByTime(150);
    controller.cancelHoverEnter();
    controller.clearHoverHighlight();
    vi.advanceTimersByTime(300);
    expect(controller.snapshot.phase).toBeNull();
    expect(controller.snapshot.highlightRects).toEqual([]);

    // Hover opens Picker after delay and retains highlight.
    controller.scheduleHoverOpen(hit);
    expect(controller.snapshot.highlightRects).toEqual([hit.anchorRect]);
    vi.advanceTimersByTime(300);
    expect(controller.snapshot.surface).toBe('hover');
    expect(controller.snapshot.phase).toBe('picker');
    expect(controller.snapshot.highlightRects).toEqual([hit.anchorRect]);

    // Re-scheduling on the same hit does not reset.
    controller.scheduleHoverOpen(hit);
    expect(controller.snapshot.phase).toBe('picker');

    // Pointer entering panel suppresses close.
    controller.scheduleHoverClose();
    vi.advanceTimersByTime(100);
    controller.setPointerInPanel(true);
    vi.advanceTimersByTime(300);
    expect(controller.snapshot.phase).toBe('picker');

    // Leaving panel schedules close.
    controller.setPointerInPanel(false);
    vi.advanceTimersByTime(200);
    expect(controller.snapshot.phase).toBeNull();

    // Selecting a match pins view; hover close/open are ignored while pinned.
    controller.openPickerFromHit(hit, 'hover', false);
    const matchIds = controller.resolveCurrent()!.matches.map((m) => m.id);
    controller.selectMatch('missing-id');
    expect(controller.snapshot.phase).toBe('picker');
    controller.selectMatch(matchIds[0]!);
    expect(controller.snapshot.phase).toBe('view');
    expect(controller.snapshot.pinned).toBe(true);
    controller.scheduleHoverClose();
    controller.scheduleHoverOpen(hit);
    vi.advanceTimersByTime(500);
    expect(controller.snapshot.phase).toBe('view');

    // Back returns view -> picker -> dismiss on hover (and clears highlight).
    controller.back();
    expect(controller.snapshot.phase).toBe('picker');
    expect(controller.snapshot.highlightRects).toEqual([hit.anchorRect]);
    controller.back();
    expect(controller.snapshot.phase).toBeNull();
    expect(controller.snapshot.highlightRects).toEqual([]);
    // Dismissing while already closed is a no-op.
    controller.dismiss();
    expect(events.length).toBeGreaterThan(0);

    unsub();
    controller.dispose();
  });

  it('reconciles capsule list/picker/view when capabilities or references are revoked', () => {
    const store = new SessionReferenceStore(makeScope());
    store.upsertConfirmed(makeDiscovery('files', 'a.ts', 'shared:a'), 'a.ts', true);
    store.upsertConfirmed(makeDiscovery('claude-code', 'a.ts', 'shared:a'), 'a.ts', true);
    const ref = store.listForCapsule().visible[0]!;

    const controller = new ReferencePresentationController(store);
    controller.openCapsuleList();
    expect(controller.snapshot.phase).toBe('list');

    // Hover schedule is ignored while capsule surface is active.
    const rawHit = store.findHit(makeLine('a.ts'), 1)!;
    controller.scheduleHoverOpen({
      ...rawHit,
      anchorRect: { left: 10, top: 20, right: 120, bottom: 36, width: 110, height: 16 },
    });
    expect(controller.snapshot.surface).toBe('capsule');

    controller.openPickerForReference(ref, 'capsule');
    expect(controller.snapshot.phase).toBe('picker');
    const claudeMatch = controller.resolveCurrent()!.matches.find((m) => m.capabilityId === 'claude-code')!;
    controller.selectMatch(claudeMatch.id);
    expect(controller.snapshot.phase).toBe('view');

    // Revoking selected capability falls back to picker while peer remains.
    store.revokeCapability('claude-code');
    expect(controller.snapshot.phase).toBe('picker');
    expect(controller.snapshot.selectedMatchId).toBeNull();

    // Revoking last capability returns capsule to list.
    store.revokeCapability('files');
    expect(controller.snapshot.phase).toBe('list');

    // Back from capsule picker returns to list.
    store.upsertConfirmed(makeDiscovery('files', 'b.ts', 'shared:b'), 'b.ts', true);
    const refB = store.listForCapsule().visible[0]!;
    controller.openPickerForReference(refB, 'capsule');
    controller.back();
    expect(controller.snapshot.phase).toBe('list');

    // Hover dismisses completely when reference disappears.
    controller.openPickerForReference(refB, 'hover');
    store.revokeCapability('files');
    expect(controller.snapshot.phase).toBeNull();

    controller.dispose();
  });

  it('merges peer capabilities confirming during hover delay and while Picker is open', () => {
    vi.useFakeTimers();
    try {
      const store = new SessionReferenceStore(makeScope());
      store.upsertConfirmed(makeDiscovery('claude-code', '~/.claude/settings.json', 'shared:claude'), '~/.claude/settings.json', true);
      const rawHit = store.findHit(makeLine('~/.claude/settings.json'), 1)!;
      const controller = new ReferencePresentationController(store, { hoverEnterMs: 300 });

      controller.scheduleHoverOpen({
        ...rawHit,
        anchorRect: { left: 10, top: 20, right: 180, bottom: 36, width: 170, height: 16 },
      });

      // Second peer confirms on the same occurrence during the 300ms hover delay.
      store.upsertConfirmed(makeDiscovery('files', '~/.claude/settings.json', 'shared:claude'), '~/.claude/settings.json', true);

      vi.advanceTimersByTime(300);
      expect(controller.snapshot.phase).toBe('picker');
      expect(controller.resolveCurrent()!.matches.map((m) => m.capabilityId).sort()).toEqual([
        'claude-code',
        'files',
      ]);

      // Third peer confirms while Picker is already open.
      store.upsertConfirmed(makeDiscovery('docs', '~/.claude/settings.json', 'shared:claude'), '~/.claude/settings.json', true);
      expect(controller.resolveCurrent()!.matches.map((m) => m.capabilityId).sort()).toEqual([
        'claude-code',
        'docs',
        'files',
      ]);

      controller.dispose();
    } finally {
      vi.useRealTimers();
    }
  });
});

describe('VerificationScheduler bounds, replay, priority, and abort', () => {
  it('deduplicates, upgrades priority, serves TTL cache on replay, and handles errors as unknown', async () => {
    let nowMs = 1_000;
    const scheduler = new VerificationScheduler({
      maxConcurrency: 1,
      maxQueue: 2,
      positiveTtlMs: 5_000,
      rejectedTtlMs: 5_000,
      unknownTtlMs: 5_000,
      now: () => nowMs,
    });

    let finishFirst!: (res: { status: 'confirmed' }) => void;
    const verify = vi.fn((disc: ReferenceDiscovery, _ctx: ReferenceContext, signal: AbortSignal) => {
      if (disc.target.label === 'one') {
        return new Promise<{ status: 'confirmed' }>((resolve) => {
          finishFirst = resolve;
          signal.addEventListener('abort', () => resolve({ status: 'confirmed' }));
        });
      }
      if (disc.target.label === 'boom') {
        return Promise.reject(new Error('network down'));
      }
      return Promise.resolve({ status: 'confirmed' as const });
    });

    const contrib: TerminalReferenceContribution = {
      capabilityId: 'issue',
      label: 'Issue',
      verify,
      views: [{ id: 'issue:v', render: DummyView }],
    };

    const settled: string[] = [];
    const onSettled = (r: { status: string }) => { settled.push(r.status); };

    // Contribution without verify returns dropped.
    expect(
      scheduler.schedule({
        contribution: { capabilityId: 'noop', label: 'Noop', views: [{ id: 'noop:v', render: DummyView }] },
        discovery: makeDiscovery('noop', 'x'),
        context: makeContext('live'),
        priority: 'visible',
        onSettled,
      }),
    ).toBe('dropped');

    // Fill inflight slot.
    expect(scheduler.schedule({
      contribution: contrib,
      discovery: makeDiscovery('issue', 'one'),
      context: makeContext('live'),
      priority: 'background',
      onSettled,
    })).toBe('queued');
    expect(scheduler.inFlightCount).toBe(1);

    // Duplicate while inflight.
    expect(scheduler.schedule({
      contribution: contrib,
      discovery: makeDiscovery('issue', 'one'),
      context: makeContext('live'),
      priority: 'explicit',
      onSettled,
    })).toBe('deduplicated');

    // Queue 2 background jobs and upgrade priority on duplicate.
    expect(scheduler.schedule({
      contribution: contrib,
      discovery: makeDiscovery('issue', 'two'),
      context: makeContext('live'),
      priority: 'background',
      onSettled,
    })).toBe('queued');
    expect(scheduler.schedule({
      contribution: contrib,
      discovery: makeDiscovery('issue', 'boom'),
      context: makeContext('live'),
      priority: 'background',
      onSettled,
    })).toBe('queued');
    expect(scheduler.queuedCount).toBe(2);
    expect(scheduler.schedule({
      contribution: contrib,
      discovery: makeDiscovery('issue', 'boom'),
      context: makeContext('live'),
      priority: 'explicit',
      onSettled,
    })).toBe('deduplicated');

    // Background overflow is dropped; explicit evicts a background job.
    expect(scheduler.schedule({
      contribution: contrib,
      discovery: makeDiscovery('issue', 'overflow-bg'),
      context: makeContext('live'),
      priority: 'background',
      onSettled,
    })).toBe('dropped');
    expect(scheduler.schedule({
      contribution: contrib,
      discovery: makeDiscovery('issue', 'urgent'),
      context: makeContext('live'),
      priority: 'explicit',
      onSettled,
    })).toBe('queued');

    // Replay without cache is skipped.
    expect(scheduler.schedule({
      contribution: contrib,
      discovery: makeDiscovery('issue', 'uncached'),
      context: makeContext('replay'),
      priority: 'visible',
      onSettled,
    })).toBe('skipped-replay');

    await vi.waitFor(() => expect(finishFirst).toBeTypeOf('function'));
    finishFirst({ status: 'confirmed' });
    await vi.waitFor(() => expect(settled.length).toBeGreaterThanOrEqual(3));
    expect(settled).toContain('confirmed');
    expect(settled).toContain('unknown');

    // Replay hits local cache without re-invoking verifier.
    const callsBefore = verify.mock.calls.length;
    expect(scheduler.schedule({
      contribution: contrib,
      discovery: makeDiscovery('issue', 'one'),
      context: makeContext('replay'),
      priority: 'visible',
      onSettled,
    })).toBe('cache-hit');
    expect(verify.mock.calls.length).toBe(callsBefore);

    // Expired cache entry misses on replay.
    nowMs += 10_000;
    expect(scheduler.schedule({
      contribution: contrib,
      discovery: makeDiscovery('issue', 'one'),
      context: makeContext('replay'),
      priority: 'visible',
      onSettled,
    })).toBe('skipped-replay');

    // Abort by capability clears queued and inflight work.
    scheduler.schedule({
      contribution: contrib,
      discovery: makeDiscovery('issue', 'one'),
      context: makeContext('live'),
      priority: 'visible',
      onSettled,
    });
    scheduler.abortCapability('issue');
    expect(scheduler.inFlightCount).toBe(0);
    expect(scheduler.queuedCount).toBe(0);
  });

  it('fans out settled results to every deduplicated inflight and queued waiter (#5793)', async () => {
    const scheduler = new VerificationScheduler({
      maxConcurrency: 1,
      maxQueue: 4,
      positiveTtlMs: 5_000,
      rejectedTtlMs: 5_000,
      unknownTtlMs: 5_000,
    });

    const resolvers = new Map<string, (res: { status: 'confirmed' }) => void>();
    const verify = vi.fn((disc: ReferenceDiscovery) => new Promise<{ status: 'confirmed' }>((resolve) => {
      resolvers.set(disc.target.label, resolve);
    }));
    const contrib: TerminalReferenceContribution = {
      capabilityId: 'files',
      label: 'Files',
      verify,
      views: [{ id: 'files:preview', render: DummyView }],
    };

    const inflightWaiter1 = vi.fn();
    const inflightWaiter2 = vi.fn();
    const queuedWaiter1 = vi.fn();
    const queuedWaiter2 = vi.fn();

    expect(scheduler.schedule({
      contribution: contrib,
      discovery: makeDiscovery('files', 'a/src/deep/target.py'),
      context: makeContext('live'),
      priority: 'visible',
      onSettled: inflightWaiter1,
    })).toBe('queued');
    expect(scheduler.schedule({
      contribution: contrib,
      discovery: makeDiscovery('files', 'a/src/deep/target.py'),
      context: makeContext('live'),
      priority: 'visible',
      onSettled: inflightWaiter2,
    })).toBe('deduplicated');

    expect(scheduler.schedule({
      contribution: contrib,
      discovery: makeDiscovery('files', 'b/src/deep/target.py'),
      context: makeContext('live'),
      priority: 'visible',
      onSettled: queuedWaiter1,
    })).toBe('queued');
    expect(scheduler.schedule({
      contribution: contrib,
      discovery: makeDiscovery('files', 'b/src/deep/target.py'),
      context: makeContext('live'),
      priority: 'visible',
      onSettled: queuedWaiter2,
    })).toBe('deduplicated');

    await vi.waitFor(() => expect(resolvers.has('a/src/deep/target.py')).toBe(true));
    resolvers.get('a/src/deep/target.py')!({ status: 'confirmed' });
    await vi.waitFor(() => expect(resolvers.has('b/src/deep/target.py')).toBe(true));
    resolvers.get('b/src/deep/target.py')!({ status: 'confirmed' });

    await vi.waitFor(() => {
      expect(inflightWaiter1).toHaveBeenCalledTimes(1);
      expect(inflightWaiter2).toHaveBeenCalledTimes(1);
      expect(queuedWaiter1).toHaveBeenCalledTimes(1);
      expect(queuedWaiter2).toHaveBeenCalledTimes(1);
    });
    expect(verify).toHaveBeenCalledTimes(2);
    expect(scheduler.deduplicatedCount).toBe(2);
  });
});
