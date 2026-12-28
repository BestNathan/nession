import { describe, expect, it } from 'vitest';
import type { ObservedLogicalLine } from '@/platform/terminal-runtime/emulator';
import {
  TerminalReferenceEngine,
  TerminalReferenceRegistry,
  urlReferenceContribution,
} from '../../index';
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
});
