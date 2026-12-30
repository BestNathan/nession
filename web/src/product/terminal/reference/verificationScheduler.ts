import {
  buildScopeKey,
  type ReferenceContext,
  type ReferenceDiscovery,
  type ReferenceScope,
  type TerminalReferenceContribution,
  type VerificationResult,
} from './types';

export type VerificationPriority = 'explicit' | 'visible' | 'background';

export interface VerificationSchedulerOptions {
  maxConcurrency?: number;
  maxQueue?: number;
  positiveTtlMs?: number;
  rejectedTtlMs?: number;
  unknownTtlMs?: number;
  now?: () => number;
}

interface CacheEntry {
  result: VerificationResult;
  expiresAt: number;
}

interface VerificationWaiter {
  readonly context: ReferenceContext;
  readonly onSettled: (result: VerificationResult, context: ReferenceContext) => void;
}

interface QueuedJob {
  dedupKey: string;
  scopeKey: string;
  contextRevision: number;
  capabilityId: string;
  priority: VerificationPriority;
  contribution: TerminalReferenceContribution;
  discovery: ReferenceDiscovery;
  context: ReferenceContext;
  controller: AbortController;
  waiters: VerificationWaiter[];
}

const MAX_WAITERS_PER_JOB = 64;

const PRIORITY_RANK: Record<VerificationPriority, number> = {
  explicit: 3,
  visible: 2,
  background: 1,
};

/**
 * Bounded, cancellable, deduplicating verification scheduler (#4877).
 *
 * - Dedup key: `scopeKey|capabilityId|targetKey|contextRevision`
 * - Replay origin reads cache only and NEVER invokes network/service verifiers
 * - Unknown results remain distinct from rejected results
 * - Scope/revision changes abort in-flight work and fence stale completions
 */
export class VerificationScheduler {
  private readonly maxConcurrency: number;
  private readonly maxQueue: number;
  private readonly positiveTtlMs: number;
  private readonly rejectedTtlMs: number;
  private readonly unknownTtlMs: number;
  private readonly now: () => number;

  private activeScopeKey = '';
  private activeContextRevision = -1;
  private readonly cache = new Map<string, CacheEntry>();
  private readonly inflight = new Map<string, QueuedJob>();
  private readonly queue: QueuedJob[] = [];

  scheduledCount = 0;
  deduplicatedCount = 0;
  abortedCount = 0;

  constructor(options: VerificationSchedulerOptions = {}) {
    this.maxConcurrency = options.maxConcurrency ?? 2;
    this.maxQueue = options.maxQueue ?? 64;
    this.positiveTtlMs = options.positiveTtlMs ?? 60_000;
    this.rejectedTtlMs = options.rejectedTtlMs ?? 30_000;
    this.unknownTtlMs = options.unknownTtlMs ?? 15_000;
    this.now = options.now ?? (() => Date.now());
  }

  setScope(scope: ReferenceScope): void {
    const scopeKey = buildScopeKey(scope);
    if (scopeKey !== this.activeScopeKey || scope.contextRevision !== this.activeContextRevision) {
      this.abortAll();
      if (scopeKey !== this.activeScopeKey) {
        this.cache.clear();
      }
      this.activeScopeKey = scopeKey;
      this.activeContextRevision = scope.contextRevision;
    }
  }

  schedule(params: {
    contribution: TerminalReferenceContribution;
    discovery: ReferenceDiscovery;
    context: ReferenceContext;
    priority: VerificationPriority;
    onSettled: (result: VerificationResult, context: ReferenceContext) => void;
  }): 'cache-hit' | 'deduplicated' | 'queued' | 'skipped-replay' | 'dropped' {
    const { contribution, discovery, context, priority, onSettled } = params;
    if (!contribution.verify) {
      return 'dropped';
    }
    const scopeKey = buildScopeKey(context.scope);
    this.setScope(context.scope);
    const targetKey = discovery.target.identity ?? `${discovery.target.kind}:${discovery.target.label}`;
    const dedupKey = `${scopeKey}|${contribution.capabilityId}|${targetKey}|${context.scope.contextRevision}`;

    const cached = this.cache.get(dedupKey);
    if (cached && cached.expiresAt > this.now()) {
      this.deduplicatedCount += 1;
      onSettled(cached.result, context);
      return 'cache-hit';
    }
    if (cached) {
      this.cache.delete(dedupKey);
    }

    // Security invariant (SC-10): replay reads local cache only, zero external side effects.
    if (context.origin === 'replay') {
      return 'skipped-replay';
    }

    const active = this.inflight.get(dedupKey);
    if (active) {
      if (active.waiters.length < MAX_WAITERS_PER_JOB) {
        active.waiters.push({ context, onSettled });
      }
      this.deduplicatedCount += 1;
      return 'deduplicated';
    }

    const queued = this.queue.find((job) => job.dedupKey === dedupKey);
    if (queued) {
      if (PRIORITY_RANK[priority] > PRIORITY_RANK[queued.priority]) {
        queued.priority = priority;
        this.sortQueue();
      }
      if (queued.waiters.length < MAX_WAITERS_PER_JOB) {
        queued.waiters.push({ context, onSettled });
      }
      this.deduplicatedCount += 1;
      return 'deduplicated';
    }

    if (this.queue.length >= this.maxQueue) {
      const dropIndex = this.queue.findIndex((job) => job.priority === 'background');
      if (dropIndex < 0 || priority === 'background') {
        return 'dropped';
      }
      const [dropped] = this.queue.splice(dropIndex, 1);
      dropped?.controller.abort();
      this.abortedCount += 1;
    }

    const job: QueuedJob = {
      dedupKey,
      scopeKey,
      contextRevision: context.scope.contextRevision,
      capabilityId: contribution.capabilityId,
      priority,
      contribution,
      discovery,
      context,
      controller: new AbortController(),
      waiters: [{ context, onSettled }],
    };
    this.queue.push(job);
    this.scheduledCount += 1;
    this.sortQueue();
    this.drain();
    return 'queued';
  }

  abortCapability(capabilityId: string): void {
    for (let i = this.queue.length - 1; i >= 0; i -= 1) {
      if (this.queue[i]!.capabilityId === capabilityId) {
        this.queue[i]!.controller.abort();
        this.queue.splice(i, 1);
        this.abortedCount += 1;
      }
    }
    for (const [key, job] of this.inflight.entries()) {
      if (job.capabilityId === capabilityId) {
        job.controller.abort();
        this.inflight.delete(key);
        this.abortedCount += 1;
      }
    }
    this.drain();
  }

  abortAll(): void {
    for (const job of this.queue) {
      job.controller.abort();
      this.abortedCount += 1;
    }
    this.queue.length = 0;
    for (const job of this.inflight.values()) {
      job.controller.abort();
      this.abortedCount += 1;
    }
    this.inflight.clear();
  }

  get inFlightCount(): number {
    return this.inflight.size;
  }

  get queuedCount(): number {
    return this.queue.length;
  }

  private sortQueue(): void {
    this.queue.sort((a, b) => PRIORITY_RANK[b.priority] - PRIORITY_RANK[a.priority]);
  }

  private drain(): void {
    while (this.inflight.size < this.maxConcurrency && this.queue.length > 0) {
      const job = this.queue.shift()!;
      this.startJob(job);
    }
  }

  private startJob(job: QueuedJob): void {
    this.inflight.set(job.dedupKey, job);
    const verify = job.contribution.verify;
    if (!verify) {
      this.inflight.delete(job.dedupKey);
      return;
    }
    Promise.resolve()
      .then(() => verify(job.discovery, job.context, job.controller.signal))
      .then(
        (result) => this.finishJob(job, result),
        () => this.finishJob(job, { status: 'unknown' }),
      );
  }

  private finishJob(job: QueuedJob, result: VerificationResult): void {
    if (this.inflight.get(job.dedupKey) === job) {
      this.inflight.delete(job.dedupKey);
    }
    // Fence stale/cancelled results so they never pollute a new scope or cache.
    if (
      job.controller.signal.aborted ||
      job.scopeKey !== this.activeScopeKey ||
      job.contextRevision !== this.activeContextRevision
    ) {
      this.drain();
      return;
    }
    const ttl =
      result.status === 'confirmed'
        ? this.positiveTtlMs
        : result.status === 'rejected'
          ? this.rejectedTtlMs
          : this.unknownTtlMs;
    this.cache.set(job.dedupKey, {
      result,
      expiresAt: this.now() + ttl,
    });
    if (this.cache.size > 400) {
      const firstKey = this.cache.keys().next().value;
      if (firstKey !== undefined) {
        this.cache.delete(firstKey);
      }
    }
    for (const waiter of job.waiters) {
      waiter.onSettled(result, waiter.context);
    }
    this.drain();
  }
}
