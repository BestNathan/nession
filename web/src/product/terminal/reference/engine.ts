import type {
  ObservedLogicalLine,
  TerminalClientRect,
  TerminalContentChange,
} from '@/platform/terminal-runtime/emulator';
import type { TerminalContentObserver } from '@/platform/terminal-runtime/TerminalContentObserver';
import { parseObservedLine, parseObservedLines } from './commonRecognizers';
import { MAX_STITCH_ROWS } from './parser/constants';
import { TerminalReferenceRegistry } from './registry';
import { SessionReferenceStore, type StoreHitResult } from './store';
import {
  buildScopeKey,
  type ReferenceCandidate,
  type ReferenceContext,
  type ReferenceDiagnostic,
  type ReferenceDiscovery,
  type ReferenceHitResult,
  type ReferencePerformanceMetrics,
  type ReferenceScope,
  type TerminalReferenceContribution,
  type VerificationResult,
} from './types';
import { VerificationScheduler, type VerificationPriority } from './verificationScheduler';

export interface TerminalReferenceEngineOptions {
  readonly scope: ReferenceScope;
  readonly registry: TerminalReferenceRegistry;
  readonly store?: SessionReferenceStore;
  readonly scheduler?: VerificationScheduler;
  readonly sliceBudgetMs?: number;
  readonly services?: Readonly<Record<string, unknown>>;
  readonly capabilityStates?: Readonly<Record<string, 'unavailable' | 'available' | 'relevant' | 'active'>>;
}

interface ScannedLineEntry {
  readonly revision: number;
  readonly contextRevision: number;
  readonly origin: 'live' | 'replay';
  readonly windowSignature: string;
}

const MAX_SCANNED_LINE_CACHE = 2000;
const STITCH_NEIGHBOR_RADIUS = MAX_STITCH_ROWS - 1;

function buildWindowSignature(lines: readonly ObservedLogicalLine[]): string {
  return [...lines]
    .sort((a, b) => a.startBufferLine - b.startBufferLine)
    .map((line) => `${line.logicalLineId}@${line.revision}`)
    .join('|');
}

/**
 * Compute the union bounding box across visible highlight rectangles so
 * downward popovers sit below the last wrapped segment and upward flips sit
 * above the first wrapped segment (#5828 SC-05).
 */
export function unionClientRects(
  rects: readonly TerminalClientRect[],
  fallback: TerminalClientRect,
): TerminalClientRect {
  if (rects.length === 0) {
    return fallback;
  }
  let left = rects[0]!.left;
  let top = rects[0]!.top;
  let right = rects[0]!.right;
  let bottom = rects[0]!.bottom;
  for (let i = 1; i < rects.length; i += 1) {
    const r = rects[i]!;
    if (r.left < left) { left = r.left; }
    if (r.top < top) { top = r.top; }
    if (r.right > right) { right = r.right; }
    if (r.bottom > bottom) { bottom = r.bottom; }
  }
  return {
    left,
    top,
    right,
    bottom,
    width: Math.max(0, right - left),
    height: Math.max(0, bottom - top),
  };
}

function nowMs(): number {
  return typeof performance !== 'undefined' && typeof performance.now === 'function'
    ? performance.now()
    : Date.now();
}

function lineCacheKey(line: ObservedLogicalLine): string {
  return `${line.buffer}:${line.generation}:${line.logicalLineId}`;
}

function rawTextForCandidate(
  candidate: ReferenceCandidate,
  lineMap: ReadonlyMap<string, ObservedLogicalLine>,
): string {
  if (candidate.span.segments && candidate.span.segments.length > 0) {
    return candidate.raw;
  }
  const source = lineMap.get(candidate.span.logicalLineId);
  return source ? source.text.slice(candidate.span.start, candidate.span.end) : candidate.raw;
}

/**
 * Orchestrates common + autonomous Terminal Reference discovery, bounded
 * wrap-stitching, verification, scoped aggregation, and plugin fault
 * isolation (#4877/#5793).
 *
 * Holds zero hardcoded capability names (no Claude/Git special cases).
 */
export class TerminalReferenceEngine {
  readonly registry: TerminalReferenceRegistry;
  readonly store: SessionReferenceStore;
  readonly scheduler: VerificationScheduler;
  private readonly sliceBudgetMs: number;
  private scope: ReferenceScope;
  private services: Readonly<Record<string, unknown>>;
  private capabilityStates: Readonly<Record<string, 'unavailable' | 'available' | 'relevant' | 'active'>>;
  private observerUnsub: (() => void) | null = null;
  private observer: TerminalContentObserver | null = null;
  private readonly diagnostics: ReferenceDiagnostic[] = [];
  private readonly scannedLines = new Map<string, ScannedLineEntry>();

  private readonly metrics = {
    batchesScanned: 0,
    linesScanned: 0,
    candidatesEmitted: 0,
    discoveriesEmitted: 0,
    maxScanDurationMs: 0,
    lastScanDurationMs: 0,
    sliceYields: 0,
  };

  constructor(options: TerminalReferenceEngineOptions) {
    this.registry = options.registry;
    this.scope = options.scope;
    this.store = options.store ?? new SessionReferenceStore(options.scope);
    this.scheduler = options.scheduler ?? new VerificationScheduler();
    this.scheduler.setScope(options.scope);
    this.sliceBudgetMs = options.sliceBudgetMs ?? 4;
    this.services = options.services ?? {};
    this.capabilityStates = options.capabilityStates ?? {};
  }

  get currentScope(): ReferenceScope {
    return this.scope;
  }

  getDiagnostics(): readonly ReferenceDiagnostic[] {
    return this.diagnostics;
  }

  getPerformanceMetrics(): ReferencePerformanceMetrics {
    return {
      ...this.metrics,
      verificationsScheduled: this.scheduler.scheduledCount,
      verificationsDeduplicated: this.scheduler.deduplicatedCount,
      verificationsAborted: this.scheduler.abortedCount,
      referencesStored: this.store.size,
      recentEvictions: this.store.recentEvictions,
    };
  }

  attachObserver(observer: TerminalContentObserver): () => void {
    this.detachObserver();
    this.observer = observer;
    this.observerUnsub = observer.subscribe((change) => this.handleContentChange(change));
    const initial = observer.snapshotVisibleLines();
    if (initial.length > 0) {
      this.scanLines(initial, 'replay', 'visible');
    }
    return () => this.detachObserver();
  }

  detachObserver(): void {
    this.observerUnsub?.();
    this.observerUnsub = null;
    this.observer = null;
  }

  dispose(): void {
    this.detachObserver();
    this.scheduler.abortAll();
    this.scannedLines.clear();
  }

  updateContext(params: {
    scope?: ReferenceScope;
    services?: Readonly<Record<string, unknown>>;
    capabilityStates?: Readonly<Record<string, 'unavailable' | 'available' | 'relevant' | 'active'>>;
  }): void {
    const prevStates = this.capabilityStates;
    if (params.services) {
      this.services = params.services;
    }
    if (params.capabilityStates) {
      this.capabilityStates = params.capabilityStates;
      let stateChanged = false;
      for (const [capId, prevState] of Object.entries(prevStates)) {
        if (prevState !== 'unavailable' && params.capabilityStates[capId] === 'unavailable') {
          this.scheduler.abortCapability(capId);
          this.store.revokeCapability(capId);
          stateChanged = true;
        }
      }
      if (stateChanged) {
        this.scannedLines.clear();
      }
    }
    if (params.scope) {
      const prevKey = buildScopeKey(this.scope);
      const nextKey = buildScopeKey(params.scope);
      if (prevKey !== nextKey || params.scope.contextRevision !== this.scope.contextRevision) {
        this.scope = params.scope;
        this.scannedLines.clear();
        this.scheduler.setScope(params.scope);
        this.store.resetScope(params.scope);
        const visible = this.observer?.snapshotVisibleLines() ?? [];
        if (visible.length > 0) {
          this.scanLines(visible, 'replay', 'visible');
        }
      }
    }
  }

  disableCapability(capabilityId: string): void {
    this.capabilityStates = { ...this.capabilityStates, [capabilityId]: 'unavailable' };
    this.scannedLines.clear();
    this.scheduler.abortCapability(capabilityId);
    this.store.revokeCapability(capabilityId);
  }

  handleContentChange(change: TerminalContentChange): void {
    if (change.kind === 'clear' || change.kind === 'reset') {
      this.scannedLines.clear();
      this.scheduler.abortAll();
      this.store.invalidateBuffer(change.buffer, change.generation);
      if (change.changedLines.length > 0) {
        this.scanLines(change.changedLines, change.origin, 'visible');
      }
      return;
    }
    if (change.kind === 'buffer-change') {
      this.scannedLines.clear();
      this.store.invalidateBuffer(change.buffer, change.generation);
    }
    const reflowed = new Map<string, { startBufferLine: number; endBufferLine: number; revision: number }>();
    for (const line of change.changedLines) {
      reflowed.set(line.logicalLineId, {
        startBufferLine: line.startBufferLine,
        endBufferLine: line.endBufferLine,
        revision: line.revision,
      });
    }
    this.store.syncVisibleLines(
      change.buffer,
      change.generation,
      { start: change.visibleStartLine, end: change.visibleEndLine },
      reflowed,
    );
    if (change.changedLines.length > 0) {
      const expanded = this.expandStitchWindow(change.changedLines);
      this.scanLines(expanded, change.origin, 'visible');
    }
  }

  private expandStitchWindow(changedLines: readonly ObservedLogicalLine[]): readonly ObservedLogicalLine[] {
    if (!this.observer) {
      return changedLines;
    }
    const visibleChanged = changedLines.filter((line) => line.visible);
    if (visibleChanged.length === 0) {
      return changedLines;
    }
    let minStart = visibleChanged[0]!.startBufferLine;
    let maxEnd = visibleChanged[0]!.endBufferLine;
    for (const line of visibleChanged) {
      if (line.startBufferLine < minStart) { minStart = line.startBufferLine; }
      if (line.endBufferLine > maxEnd) { maxEnd = line.endBufferLine; }
    }
    const rangeStart = Math.max(1, minStart - STITCH_NEIGHBOR_RADIUS);
    const rangeEnd = maxEnd + STITCH_NEIGHBOR_RADIUS;
    const neighborLines = this.observer.readLogicalRange
      ? this.observer.readLogicalRange(rangeStart, rangeEnd)
      : this.observer.readLogicalWindow
        ? this.observer.readLogicalWindow(
            Math.floor((minStart + maxEnd) / 2),
            STITCH_NEIGHBOR_RADIUS + Math.ceil((maxEnd - minStart) / 2),
          )
        : [];
    if (neighborLines.length === 0) {
      return changedLines;
    }
    const merged = new Map<string, ObservedLogicalLine>();
    for (const line of neighborLines) {
      merged.set(line.logicalLineId, line);
    }
    for (const line of changedLines) {
      merged.set(line.logicalLineId, line);
    }
    return [...merged.values()];
  }

  /**
   * Synchronously scan one batch of logical lines with TUI hard-wrap stitching
   * and cooperative slice yielding. Visible lines are always processed before
   * background lines.
   */
  scanLines(
    lines: readonly ObservedLogicalLine[],
    origin: 'live' | 'replay',
    priority: VerificationPriority,
  ): void {
    const startMs = nowMs();
    this.evictRevisionsForLines(lines);

    const visible = lines.filter((line) => line.visible);
    const background = lines.filter((line) => !line.visible);
    const context = this.buildContext(origin);
    const eligible = this.eligibleContributions(context);

    if (visible.length > 0) {
      this.scanVisibleBatch(visible, eligible, context, priority);
    }
    for (const line of background) {
      if (nowMs() - startMs >= this.sliceBudgetMs) {
        this.metrics.sliceYields += 1;
        break;
      }
      this.scanOneLine(line, eligible, context, 'background');
    }

    const duration = nowMs() - startMs;
    this.metrics.batchesScanned += 1;
    this.metrics.maxScanDurationMs = Math.max(this.metrics.maxScanDurationMs, duration);
    this.metrics.lastScanDurationMs = duration;
  }

  /**
   * Passive on-demand hit test used by Web pointer hover (#4877/#5793).
   * Reuses cached scans for already-scanned `(logicalLineId, revision)` so
   * repeated `pointermove` events trigger zero redundant rescans or store emits.
   */
  hitTest(clientX: number, clientY: number): ReferenceHitResult | null {
    const hit = this.observer?.hitTestPoint(clientX, clientY);
    if (!hit || hit.offset < 0) {
      return null;
    }
    const windowLines =
      this.observer?.readLogicalWindow?.(hit.line.startBufferLine, STITCH_NEIGHBOR_RADIUS) ?? [hit.line];
    const windowSig = buildWindowSignature(windowLines);
    const cached = this.scannedLines.get(lineCacheKey(hit.line));
    const alreadyScanned =
      cached !== undefined &&
      cached.revision === hit.line.revision &&
      cached.contextRevision === this.scope.contextRevision &&
      cached.origin === 'live' &&
      cached.windowSignature === windowSig;

    if (!alreadyScanned) {
      this.evictRevisionsForLines(windowLines);
      const context = this.buildContext('live');
      const eligible = this.eligibleContributions(context);
      this.scanVisibleBatch(windowLines, eligible, context, 'explicit');
    }

    const stored: StoreHitResult | null = this.store.findHit(hit.line, hit.offset);
    if (!stored) {
      return null;
    }
    const rects = this.observer?.spanClientRects?.(stored.occurrence.span);
    const highlightRects = rects && rects.length > 0 ? rects : [hit.anchorRect];
    const anchorRect = unionClientRects(highlightRects, hit.anchorRect);
    return {
      ...stored,
      anchorRect,
      highlightRects,
    };
  }

  buildContext(origin: 'live' | 'replay'): ReferenceContext {
    return {
      scope: this.scope,
      origin,
      capabilityStates: this.capabilityStates,
      services: this.services,
    };
  }

  private evictRevisionsForLines(lines: readonly ObservedLogicalLine[]): void {
    const groups = new Map<string, { buffer: 'normal' | 'alternate'; generation: number; revisions: Map<string, number> }>();
    for (const line of lines) {
      const groupKey = `${line.buffer}:${line.generation}`;
      let group = groups.get(groupKey);
      if (!group) {
        group = { buffer: line.buffer, generation: line.generation, revisions: new Map() };
        groups.set(groupKey, group);
      }
      const prev = group.revisions.get(line.logicalLineId);
      if (prev === undefined || line.revision > prev) {
        group.revisions.set(line.logicalLineId, line.revision);
      }
    }
    for (const group of groups.values()) {
      this.store.evictStaleLineRevisions(group.buffer, group.generation, group.revisions);
    }
  }

  private recordScannedLine(
    line: ObservedLogicalLine,
    origin: 'live' | 'replay',
    windowSignature: string,
  ): void {
    const key = lineCacheKey(line);
    const prev = this.scannedLines.get(key);
    const mergedOrigin =
      prev &&
      prev.revision === line.revision &&
      prev.contextRevision === this.scope.contextRevision &&
      prev.origin === 'live' &&
      prev.windowSignature === windowSignature
        ? 'live'
        : origin;
    this.scannedLines.set(key, {
      revision: line.revision,
      contextRevision: this.scope.contextRevision,
      origin: mergedOrigin,
      windowSignature,
    });
    if (this.scannedLines.size > MAX_SCANNED_LINE_CACHE) {
      const dropCount = this.scannedLines.size - Math.floor(MAX_SCANNED_LINE_CACHE / 2);
      let dropped = 0;
      for (const mapKey of this.scannedLines.keys()) {
        this.scannedLines.delete(mapKey);
        dropped += 1;
        if (dropped >= dropCount) { break; }
      }
    }
  }

  private eligibleContributions(context: ReferenceContext): TerminalReferenceContribution[] {
    const eligible: TerminalReferenceContribution[] = [];
    for (const contribution of this.registry.list()) {
      const explicitState = context.capabilityStates?.[contribution.capabilityId];
      if (explicitState === 'unavailable') {
        continue;
      }
      if (!contribution.participates) {
        eligible.push(contribution);
        continue;
      }
      try {
        if (contribution.participates(context)) {
          eligible.push(contribution);
        }
      } catch (error) {
        this.recordDiagnostic(contribution.capabilityId, 'participates', error);
      }
    }
    return eligible;
  }

  private scanVisibleBatch(
    lines: readonly ObservedLogicalLine[],
    eligible: readonly TerminalReferenceContribution[],
    context: ReferenceContext,
    priority: VerificationPriority,
  ): void {
    const lineMap = new Map<string, ObservedLogicalLine>();
    for (const line of lines) {
      lineMap.set(line.logicalLineId, line);
      this.metrics.linesScanned += 1;
    }
    const candidates = parseObservedLines(lines);
    this.metrics.candidatesEmitted += candidates.length;

    for (const contribution of eligible) {
      const discoveries: { discovery: ReferenceDiscovery; raw: string; visible: boolean; hints?: unknown }[] = [];
      this.collectCandidateMatches({ contribution, candidates, lineMap, context, out: discoveries });
      for (const line of lines) {
        this.collectAutonomousDiscoveries(contribution, line, context, discoveries);
      }
      for (const item of discoveries) {
        this.metrics.discoveriesEmitted += 1;
        this.processDiscovery({
          contribution,
          discovery: item.discovery,
          raw: item.raw,
          visible: item.visible,
          hints: item.hints,
          context,
          priority,
        });
      }
    }
    const windowSig = buildWindowSignature(lines);
    for (const line of lines) {
      this.recordScannedLine(line, context.origin, windowSig);
    }
  }

  private scanOneLine(
    line: ObservedLogicalLine,
    eligible: readonly TerminalReferenceContribution[],
    context: ReferenceContext,
    priority: VerificationPriority,
  ): void {
    this.metrics.linesScanned += 1;
    const candidates = parseObservedLine(line);
    this.metrics.candidatesEmitted += candidates.length;
    const lineMap = new Map<string, ObservedLogicalLine>([[line.logicalLineId, line]]);

    for (const contribution of eligible) {
      const discoveries: { discovery: ReferenceDiscovery; raw: string; visible: boolean; hints?: unknown }[] = [];
      this.collectCandidateMatches({ contribution, candidates, lineMap, context, out: discoveries });
      this.collectAutonomousDiscoveries(contribution, line, context, discoveries);
      for (const item of discoveries) {
        this.metrics.discoveriesEmitted += 1;
        this.processDiscovery({
          contribution,
          discovery: item.discovery,
          raw: item.raw,
          visible: item.visible,
          hints: item.hints,
          context,
          priority,
        });
      }
    }
    this.recordScannedLine(line, context.origin, buildWindowSignature([line]));
  }

  private collectCandidateMatches(params: {
    contribution: TerminalReferenceContribution;
    candidates: readonly ReferenceCandidate[];
    lineMap: ReadonlyMap<string, ObservedLogicalLine>;
    context: ReferenceContext;
    out: { discovery: ReferenceDiscovery; raw: string; visible: boolean; hints?: unknown }[];
  }): void {
    const { contribution, candidates, lineMap, context, out } = params;
    if (!contribution.match) { return; }
    for (const candidate of candidates) {
      try {
        const matched = contribution.match(candidate, context);
        const sourceLine = lineMap.get(candidate.span.logicalLineId);
        const visible = sourceLine ? sourceLine.visible : true;
        const raw = rawTextForCandidate(candidate, lineMap);
        for (const discovery of matched) {
          out.push({ discovery, raw, visible, hints: candidate.hints });
        }
      } catch (error) {
        this.recordDiagnostic(contribution.capabilityId, 'match', error);
      }
    }
  }

  private collectAutonomousDiscoveries(
    contribution: TerminalReferenceContribution,
    line: ObservedLogicalLine,
    context: ReferenceContext,
    out: { discovery: ReferenceDiscovery; raw: string; visible: boolean; hints?: unknown }[],
  ): void {
    if (!contribution.recognize) { return; }
    try {
      const recognized = contribution.recognize(
        { line, osc8Spans: line.osc8Spans, origin: context.origin },
        context,
      );
      for (const discovery of recognized) {
        const raw = line.text.slice(discovery.span.start, discovery.span.end);
        out.push({ discovery, raw, visible: line.visible });
      }
    } catch (error) {
      this.recordDiagnostic(contribution.capabilityId, 'recognize', error);
    }
  }

  private processDiscovery(params: {
    contribution: TerminalReferenceContribution;
    discovery: ReferenceDiscovery;
    raw: string;
    visible: boolean;
    hints: unknown;
    context: ReferenceContext;
    priority: VerificationPriority;
  }): void {
    const { contribution, discovery, raw, visible, hints, context, priority } = params;
    if (discovery.verification === 'confirmed') {
      this.store.upsertConfirmed(discovery, raw, visible, hints);
      return;
    }
    if (discovery.verification !== 'pending' || !contribution.verify) {
      return;
    }
    const scopeKey = buildScopeKey(context.scope);
    const scopeRev = context.scope.contextRevision;
    this.scheduler.schedule({
      contribution,
      discovery,
      context,
      priority,
      onSettled: (result: VerificationResult) => {
        if (
          buildScopeKey(this.scope) !== scopeKey ||
          this.scope.contextRevision !== scopeRev ||
          this.capabilityStates[contribution.capabilityId] === 'unavailable'
        ) {
          return;
        }
        if (result.status !== 'confirmed') {
          return;
        }
        this.store.upsertConfirmed(
          {
            ...discovery,
            target: result.target ?? discovery.target,
            title: result.title ?? discovery.title,
            summary: result.summary ?? discovery.summary,
            data: result.data ?? discovery.data,
            verification: 'confirmed',
          },
          raw,
          visible,
          hints,
        );
      },
    });
  }

  private recordDiagnostic(
    capabilityId: string,
    phase: ReferenceDiagnostic['phase'],
    error: unknown,
  ): void {
    const message = error instanceof Error ? error.message : String(error);
    this.diagnostics.push({ capabilityId, phase, message, timestamp: Date.now() });
    if (this.diagnostics.length > 100) {
      this.diagnostics.shift();
    }
  }
}
