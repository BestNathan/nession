import type {
  ObservedLogicalLine,
  TerminalContentChange,
} from '@/platform/terminal-runtime/emulator';
import type { TerminalContentObserver } from '@/platform/terminal-runtime/TerminalContentObserver';
import { recognizeCommonCandidates } from './commonRecognizers';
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

function nowMs(): number {
  return typeof performance !== 'undefined' && typeof performance.now === 'function'
    ? performance.now()
    : Date.now();
}

/**
 * Orchestrates common + autonomous Terminal Reference discovery, bounded
 * verification, scoped aggregation, and plugin fault isolation (#4877).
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
      for (const [capId, prevState] of Object.entries(prevStates)) {
        if (prevState !== 'unavailable' && params.capabilityStates[capId] === 'unavailable') {
          this.scheduler.abortCapability(capId);
          this.store.revokeCapability(capId);
        }
      }
    }
    if (params.scope) {
      const prevKey = buildScopeKey(this.scope);
      const nextKey = buildScopeKey(params.scope);
      if (prevKey !== nextKey || params.scope.contextRevision !== this.scope.contextRevision) {
        this.scope = params.scope;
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
    this.scheduler.abortCapability(capabilityId);
    this.store.revokeCapability(capabilityId);
  }

  handleContentChange(change: TerminalContentChange): void {
    if (change.kind === 'clear' || change.kind === 'reset') {
      this.scheduler.abortAll();
      this.store.invalidateBuffer(change.buffer, change.generation);
      if (change.changedLines.length > 0) {
        this.scanLines(change.changedLines, change.origin, 'visible');
      }
      return;
    }
    if (change.kind === 'buffer-change') {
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
      this.scanLines(change.changedLines, change.origin, 'visible');
    }
  }

  /**
   * Synchronously scan one batch of logical lines with cooperative slice
   * yielding. Visible lines are always processed before background lines.
   */
  scanLines(
    lines: readonly ObservedLogicalLine[],
    origin: 'live' | 'replay',
    priority: VerificationPriority,
  ): void {
    const startMs = nowMs();
    const visible = lines.filter((line) => line.visible);
    const background = lines.filter((line) => !line.visible);
    const context = this.buildContext(origin);
    const eligible = this.eligibleContributions(context);

    for (const line of visible) {
      this.scanOneLine(line, eligible, context, priority);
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

  /** Passive on-demand hit test used by Web pointer hover (#4877 SC-04/SC-07). */
  hitTest(clientX: number, clientY: number): ReferenceHitResult | null {
    const hit = this.observer?.hitTestPoint(clientX, clientY);
    if (!hit || hit.offset < 0) {
      return null;
    }
    const context = this.buildContext('live');
    const eligible = this.eligibleContributions(context);
    this.scanOneLine(hit.line, eligible, context, 'explicit');

    const stored: StoreHitResult | null = this.store.findHit(hit.line, hit.offset);
    if (!stored) {
      return null;
    }
    return {
      ...stored,
      anchorRect: hit.anchorRect,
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

  private scanOneLine(
    line: ObservedLogicalLine,
    eligible: readonly TerminalReferenceContribution[],
    context: ReferenceContext,
    priority: VerificationPriority,
  ): void {
    this.metrics.linesScanned += 1;
    const candidates = recognizeCommonCandidates(line);
    this.metrics.candidatesEmitted += candidates.length;

    const candidateBySpan = new Map<string, ReferenceCandidate>();
    for (const c of candidates) {
      candidateBySpan.set(`${c.span.start}:${c.span.end}`, c);
    }

    for (const contribution of eligible) {
      const discoveries: { discovery: ReferenceDiscovery; raw: string; hints?: unknown }[] = [];
      this.collectCandidateMatches(contribution, candidates, context, discoveries);
      this.collectAutonomousDiscoveries(contribution, line, context, discoveries);
      for (const item of discoveries) {
        this.metrics.discoveriesEmitted += 1;
        this.processDiscovery({
          contribution,
          discovery: item.discovery,
          raw: item.raw,
          visible: line.visible,
          hints: item.hints,
          context,
          priority,
        });
      }
    }
    void candidateBySpan;
  }

  private collectCandidateMatches(
    contribution: TerminalReferenceContribution,
    candidates: readonly ReferenceCandidate[],
    context: ReferenceContext,
    out: { discovery: ReferenceDiscovery; raw: string; hints?: unknown }[],
  ): void {
    if (!contribution.match) { return; }
    for (const candidate of candidates) {
      try {
        const matched = contribution.match(candidate, context);
        for (const discovery of matched) {
          out.push({ discovery, raw: candidate.raw, hints: candidate.hints });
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
    out: { discovery: ReferenceDiscovery; raw: string; hints?: unknown }[],
  ): void {
    if (!contribution.recognize) { return; }
    try {
      const recognized = contribution.recognize(
        { line, osc8Spans: line.osc8Spans, origin: context.origin },
        context,
      );
      for (const discovery of recognized) {
        const raw = line.text.slice(discovery.span.start, discovery.span.end);
        out.push({ discovery, raw });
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
