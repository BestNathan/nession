import { describe, expect, it, vi } from 'vitest';
import type { ObservedLogicalLine } from '@/platform/terminal-runtime/emulator';
import type { TerminalContentObserver } from '@/platform/terminal-runtime/TerminalContentObserver';
import {
  TerminalReferenceEngine,
  TerminalReferenceRegistry,
  urlReferenceContribution,
} from '../../index';
import { parseObservedLines } from '../../parser';
import { filesReferenceContribution, type FileOps } from '@/capabilities/files';
import { claudeCodeReferenceContribution } from '@/capabilities/claude-code';

function buildBurstLines(count: number): ObservedLogicalLine[] {
  const lines: ObservedLogicalLine[] = [];
  for (let i = 0; i < count; i += 1) {
    const isLong = i % 200 === 0;
    const text = isLong
      ? `LOG ${i} https://example.org/item/${i} ` + 'x'.repeat(20_000)
      : `build src/mod_${i}.ts:${(i % 90) + 1}:4 ~/.claude/settings.json https://example.org/p/${i}`;
    lines.push({
      buffer: 'normal',
      generation: 1,
      logicalLineId: `normal-1-L${i + 1}`,
      revision: 1,
      startBufferLine: i + 1,
      endBufferLine: i + 1,
      text,
      osc8Spans: [],
      visible: i >= count - 30,
    });
  }
  return lines;
}

const noopFileOps: FileOps = {
  listDir: async () => ({ entries: [] }),
  readFile: async () => ({ path: '', content: '', mime_type: 'text/plain' }),
  writeFile: async () => ({ path: '', written: 0 }),
  deleteFile: async () => ({ path: '', success: true }),
  createDir: async () => ({ path: '', success: true }),
  renameFile: async () => ({ from: '', to: '', success: true }),
  getCwd: async () => ({ path: '' }),
  uploadFile: async () => ({ path: '', written: 0 }),
  base64Decode: (s) => s,
  base64Encode: (s) => s,
};

describe('Terminal Reference performance & budget measurement (#4877 SC-09)', () => {
  it('measures baseline vs candidate burst throughput, yields on budget, bounds store, and drops zero visible lines', () => {
    const totalLines = 2_000;
    const burst = buildBurstLines(totalLines);

    // Baseline: plain buffer line iteration without Reference discovery.
    const baseStart = performance.now();
    let baseCount = 0;
    for (const line of burst) {
      if (line.text.length > 0) { baseCount += 1; }
    }
    const baselineMs = performance.now() - baseStart;

    // Candidate: full engine with Files + Claude + URL and 4ms cooperative slice budget.
    const registry = new TerminalReferenceRegistry();
    registry.register(filesReferenceContribution);
    registry.register(claudeCodeReferenceContribution);
    registry.register(urlReferenceContribution);

    const engine = new TerminalReferenceEngine({
      scope: {
        sessionId: 'perf-session',
        instanceId: 'perf-inst',
        agentId: 'perf-agent',
        sourceId: 'perf-source',
        contextRevision: 1,
      },
      registry,
      services: { fileOps: noopFileOps },
      sliceBudgetMs: 4,
    });

    const candStart = performance.now();
    engine.scanLines(burst, 'live', 'visible');
    const candidateMs = performance.now() - candStart;

    const metrics = engine.getPerformanceMetrics();
    const visibleRefs = engine.store.listForCapsule().visible;
    const recentRefs = engine.store.listForCapsule().recent;

    // Structured measurement log for PR / Issue #4877 evidence.
    console.info(
      '[SC-09 PERF]',
      JSON.stringify({
        totalLines,
        baselineMs: Number(baselineMs.toFixed(3)),
        candidateMs: Number(candidateMs.toFixed(3)),
        sliceYields: metrics.sliceYields,
        linesScanned: metrics.linesScanned,
        visibleRefs: visibleRefs.length,
        recentRefs: recentRefs.length,
        totalStored: metrics.referencesStored,
        evictions: metrics.recentEvictions,
      }),
    );

    expect(baseCount).toBe(totalLines);
    // All visible lines (last 30) must be scanned without drop.
    expect(metrics.linesScanned).toBeGreaterThanOrEqual(30);
    expect(visibleRefs.length).toBeGreaterThan(0);
    // Cooperative slice budget must yield before scanning all 1,970 background lines.
    expect(metrics.sliceYields).toBeGreaterThanOrEqual(1);
    // Bounded recent store cap respected.
    expect(recentRefs.length).toBeLessThanOrEqual(200);
  });

  it('SC-07: scans adversarial 16 KiB lines in linear time without backtracking', () => {
    const adversarial: ObservedLogicalLine[] = [
      {
        buffer: 'normal',
        generation: 1,
        logicalLineId: 'adv-1',
        revision: 1,
        startBufferLine: 1,
        endBufferLine: 1,
        text: 'a.'.repeat(8_000),
        osc8Spans: [],
        visible: true,
      },
      {
        buffer: 'normal',
        generation: 1,
        logicalLineId: 'adv-2',
        revision: 1,
        startBufferLine: 2,
        endBufferLine: 2,
        text: '('.repeat(4_000) + 'https://example.com/' + 'a'.repeat(8_000),
        osc8Spans: [],
        visible: true,
      },
      {
        buffer: 'normal',
        generation: 1,
        logicalLineId: 'adv-3',
        revision: 1,
        startBufferLine: 3,
        endBufferLine: 3,
        text: './'.repeat(8_000),
        osc8Spans: [],
        visible: true,
      },
      ...Array.from({ length: 4 }, (_, idx) => ({
        buffer: 'normal' as const,
        generation: 1,
        logicalLineId: `adv-tui-${idx}`,
        revision: 1,
        startBufferLine: 10 + idx,
        endBufferLine: 10 + idx,
        text: `│ https://example.org/${'x'.repeat(3_900)} │`,
        osc8Spans: [],
        visible: true,
      })),
    ];

    const start = performance.now();
    const results = parseObservedLines(adversarial);
    const elapsedMs = performance.now() - start;

    console.info('[SC-07 ADVERSARIAL]', JSON.stringify({ elapsedMs: Number(elapsedMs.toFixed(3)), count: results.length }));
    expect(elapsedMs).toBeLessThan(500);
  });

  it('SC-07: repeated pointermove hitTest calls trigger zero redundant rescans or store emits', () => {
    const registry = new TerminalReferenceRegistry();
    registry.register(urlReferenceContribution);
    const engine = new TerminalReferenceEngine({
      scope: {
        sessionId: 'hover-perf',
        instanceId: 'hover-inst',
        agentId: 'hover-agent',
        sourceId: 'hover-source',
        contextRevision: 1,
      },
      registry,
    });

    const line: ObservedLogicalLine = {
      buffer: 'normal',
      generation: 1,
      logicalLineId: 'L1',
      revision: 1,
      startBufferLine: 1,
      endBufferLine: 1,
      text: 'open https://docs.example.org/reference',
      osc8Spans: [],
      visible: true,
    };
    const fakeObserver = {
      subscribe: () => () => {},
      snapshotVisibleLines: () => [line],
      readLogicalWindow: () => [line],
      hitTestPoint: () => ({
        line,
        offset: 10,
        anchorRect: { left: 10, top: 10, right: 18, bottom: 26, width: 8, height: 16 },
      }),
      spanClientRects: () => [{ left: 40, top: 10, right: 200, bottom: 26, width: 160, height: 16 }],
    } as unknown as TerminalContentObserver;

    engine.attachObserver(fakeObserver);
    const storeEmits = vi.fn();
    engine.store.subscribe(storeEmits);
    const scannedBefore = engine.getPerformanceMetrics().linesScanned;

    // First hover upgrades origin from replay -> live and caches it.
    expect(engine.hitTest(10, 10)).not.toBeNull();
    const scannedAfterWarmup = engine.getPerformanceMetrics().linesScanned;
    const emitsAfterWarmup = storeEmits.mock.calls.length;

    // 100 subsequent pointermove hitTests on same (logicalLineId, revision).
    for (let i = 0; i < 100; i += 1) {
      expect(engine.hitTest(10 + (i % 5), 10)).not.toBeNull();
    }

    expect(scannedAfterWarmup).toBeGreaterThanOrEqual(scannedBefore);
    expect(engine.getPerformanceMetrics().linesScanned).toBe(scannedAfterWarmup);
    expect(storeEmits).toHaveBeenCalledTimes(emitsAfterWarmup);
  });
});
