import {
  buildScopeKey,
  type ContentSpan,
  type ReferenceDiscovery,
  type ReferenceMatch,
  type ReferenceOccurrence,
  type ReferenceScope,
  type TerminalReference,
} from './types';

export interface SessionReferenceStoreOptions {
  maxRecent?: number;
  recentTtlMs?: number;
  now?: () => number;
}

export interface CapsuleReferenceList {
  readonly visible: readonly TerminalReference[];
  readonly recent: readonly TerminalReference[];
}

export interface StoreHitResult {
  readonly reference: TerminalReference;
  readonly occurrence: ReferenceOccurrence;
  readonly matches: readonly ReferenceMatch[];
}

const DEFAULT_MAX_RECENT = 200;
const DEFAULT_RECENT_TTL_MS = 30 * 60 * 1000;

function spanOverlaps(a: ContentSpan, b: ContentSpan): boolean {
  return (
    a.buffer === b.buffer &&
    a.generation === b.generation &&
    a.logicalLineId === b.logicalLineId &&
    a.start < b.end &&
    b.start < a.end
  );
}

function spanContainsOffset(span: ContentSpan, line: { buffer: string; generation: number; logicalLineId: string }, offset: number): boolean {
  return (
    span.buffer === line.buffer &&
    span.generation === line.generation &&
    span.logicalLineId === line.logicalLineId &&
    offset >= span.start &&
    offset < span.end
  );
}

function referenceKeyFor(discovery: ReferenceDiscovery): string {
  // Only authoritative normalized identities merge across occurrences (#4877 SC-02).
  // Provisional targets (e.g., unresolved relative paths) stay scoped to their raw span.
  if (discovery.target.identity && !discovery.target.provisional) {
    return `id:${discovery.target.kind}:${discovery.target.identity}`;
  }
  return `prov:${discovery.target.kind}:${discovery.target.label}`;
}

function occurrenceKeyFor(discovery: ReferenceDiscovery): string {
  const s = discovery.span;
  return `${s.buffer}:${s.generation}:${s.logicalLineId}:${s.start}:${s.end}`;
}

function matchKeyFor(discovery: ReferenceDiscovery): string {
  return `${discovery.capabilityId}|${discovery.viewId}|${referenceKeyFor(discovery)}`;
}

function sameLineRange(a: ContentSpan, b: ContentSpan): boolean {
  return (
    a.buffer === b.buffer &&
    a.generation === b.generation &&
    a.logicalLineId === b.logicalLineId &&
    a.start === b.start &&
    a.end === b.end
  );
}

/**
 * Bounded, frontend-derived Session-scoped Reference Store (#4877).
 *
 * - Strictly isolated by `buildScopeKey(scope)` (session/instance/agent/source/sandbox/repo)
 * - Only confirmed discoveries become published `Match`es; a Reference enters
 *   the store only when it carries at least one displayable Match
 * - Deduplicates confirmed canonical targets within the same scope while
 *   retaining per-occurrence evidence and navigation hints
 * - Enforces bounded recent capacity (200 / 30 min) evicting oldest non-visible first
 */
export class SessionReferenceStore {
  private readonly maxRecent: number;
  private readonly recentTtlMs: number;
  private readonly now: () => number;
  private scope: ReferenceScope;
  private scopeKey: string;
  private references = new Map<string, TerminalReference>();
  private listeners = new Set<() => void>();
  private cachedCapsuleList: CapsuleReferenceList | null = null;
  recentEvictions = 0;

  constructor(initialScope: ReferenceScope, options: SessionReferenceStoreOptions = {}) {
    this.maxRecent = options.maxRecent ?? DEFAULT_MAX_RECENT;
    this.recentTtlMs = options.recentTtlMs ?? DEFAULT_RECENT_TTL_MS;
    this.now = options.now ?? (() => Date.now());
    this.scope = initialScope;
    this.scopeKey = buildScopeKey(initialScope);
  }

  get currentScope(): ReferenceScope {
    return this.scope;
  }

  get size(): number {
    return this.references.size;
  }

  subscribe(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  resetScope(nextScope: ReferenceScope): void {
    const nextKey = buildScopeKey(nextScope);
    if (nextKey === this.scopeKey && nextScope.contextRevision === this.scope.contextRevision) {
      return;
    }
    this.scope = nextScope;
    this.scopeKey = nextKey;
    this.references.clear();
    this.emit();
  }

  clear(): void {
    if (this.references.size === 0) { return; }
    this.references.clear();
    this.emit();
  }

  /**
   * Publish one confirmed discovery into the store. Pending, rejected, or
   * unknown discoveries are ignored and never produce a published Match.
   */
  upsertConfirmed(
    discovery: ReferenceDiscovery,
    raw: string,
    visible: boolean,
    hints?: unknown,
  ): TerminalReference | null {
    if (discovery.verification !== 'confirmed') {
      return null;
    }
    const ts = this.now();
    const refKey = referenceKeyFor(discovery);
    const occId = occurrenceKeyFor(discovery);
    const matchId = matchKeyFor(discovery);
    const existing = this.references.get(refKey);

    const nextMatch = this.buildNextMatch(existing, matchId, discovery);
    const nextOccurrence: ReferenceOccurrence = {
      id: occId,
      span: discovery.span,
      raw,
      visible,
      locatable: true,
      ...(hints !== undefined ? { hints } : {}),
      matchIds: [matchId],
    };

    const updated: TerminalReference = existing
      ? this.mergeIntoExisting({ existing, discovery, nextMatch, nextOccurrence, ts })
      : {
          id: refKey,
          scope: this.scope,
          target: discovery.target,
          occurrences: [nextOccurrence],
          matches: [nextMatch],
          firstSeenAt: ts,
          lastSeenAt: ts,
        };

    this.references.set(refKey, updated);
    this.pruneRecent(ts);
    this.emit();
    return updated;
  }

  /** Update visibility and reflowed coordinates for one active buffer generation. */
  syncVisibleLines(
    buffer: 'normal' | 'alternate',
    generation: number,
    visibleRange: { start: number; end: number },
    reflowedLines: ReadonlyMap<string, { startBufferLine: number; endBufferLine: number; revision: number }>,
  ): void {
    let changed = false;
    for (const [key, ref] of this.references.entries()) {
      const nextOccurrences = ref.occurrences.map((occ) => {
        if (occ.span.buffer !== buffer || occ.span.generation !== generation) {
          if (occ.visible || occ.locatable) {
            changed = true;
            return { ...occ, visible: false, locatable: false };
          }
          return occ;
        }
        const reflowed = reflowedLines.get(occ.span.logicalLineId);
        const startLine = reflowed?.startBufferLine ?? occ.span.startBufferLine;
        const endLine = reflowed?.endBufferLine ?? occ.span.endBufferLine;
        const revision = reflowed?.revision ?? occ.span.revision;
        const visible = endLine >= visibleRange.start && startLine <= visibleRange.end;
        if (
          occ.visible === visible &&
          occ.span.startBufferLine === startLine &&
          occ.span.endBufferLine === endLine &&
          occ.span.revision === revision
        ) {
          return occ;
        }
        changed = true;
        return {
          ...occ,
          visible,
          span: { ...occ.span, startBufferLine: startLine, endBufferLine: endLine, revision },
        };
      });
      if (nextOccurrences !== ref.occurrences) {
        this.references.set(key, { ...ref, occurrences: nextOccurrences });
      }
    }
    if (changed) {
      this.emit();
    }
  }

  /** Mark occurrences from superseded buffers or cleared screens non-locatable. */
  invalidateBuffer(buffer: 'normal' | 'alternate', activeGeneration: number): void {
    let changed = false;
    for (const [key, ref] of this.references.entries()) {
      const nextOccs = ref.occurrences.map((occ) => {
        if (occ.span.buffer !== buffer || occ.span.generation !== activeGeneration) {
          if (occ.visible || occ.locatable) {
            changed = true;
            return { ...occ, visible: false, locatable: false };
          }
        }
        return occ;
      });
      if (changed) {
        this.references.set(key, { ...ref, occurrences: nextOccs });
      }
    }
    if (changed) {
      this.emit();
    }
  }

  /** Revoke all matches belonging to a disabled/removed capability. */
  revokeCapability(capabilityId: string): void {
    let changed = false;
    for (const [key, ref] of this.references.entries()) {
      const keptMatches = ref.matches.filter((m) => m.capabilityId !== capabilityId);
      if (keptMatches.length === ref.matches.length) { continue; }
      changed = true;
      if (keptMatches.length === 0) {
        this.references.delete(key);
        continue;
      }
      const keptIds = new Set(keptMatches.map((m) => m.id));
      const nextOccurrences = ref.occurrences
        .map((occ) => ({ ...occ, matchIds: occ.matchIds.filter((id) => keptIds.has(id)) }))
        .filter((occ) => occ.matchIds.length > 0);
      if (nextOccurrences.length === 0) {
        this.references.delete(key);
      } else {
        this.references.set(key, { ...ref, matches: keptMatches, occurrences: nextOccurrences });
      }
    }
    if (changed) {
      this.emit();
    }
  }

  get(referenceId: string): TerminalReference | undefined {
    return this.references.get(referenceId);
  }

  listAll(): readonly TerminalReference[] {
    return [...this.references.values()];
  }

  listForCapsule(): CapsuleReferenceList {
    const evictedBefore = this.recentEvictions;
    this.pruneRecent(this.now());
    if (this.cachedCapsuleList && this.recentEvictions === evictedBefore) {
      return this.cachedCapsuleList;
    }
    const visible: TerminalReference[] = [];
    const recent: TerminalReference[] = [];
    for (const ref of this.references.values()) {
      if (ref.occurrences.some((occ) => occ.visible && occ.locatable)) {
        visible.push(ref);
      } else {
        recent.push(ref);
      }
    }
    visible.sort((a, b) => b.lastSeenAt - a.lastSeenAt);
    recent.sort((a, b) => b.lastSeenAt - a.lastSeenAt);
    this.cachedCapsuleList = { visible, recent };
    return this.cachedCapsuleList;
  }

  /**
   * Return the reference and peer matches supported by a specific pointer hit.
   * Aggregates matches across ALL locatable references covering `(line, offset)`
   * so an independent autonomous discovery overlapping a span is never shadowed.
   */
  findHit(
    line: { buffer: string; generation: number; logicalLineId: string },
    offset: number,
  ): StoreHitResult | null {
    let primary: { reference: TerminalReference; occurrence: ReferenceOccurrence } | null = null;
    const aggregated: ReferenceMatch[] = [];
    const seenMatchIds = new Set<string>();

    for (const ref of this.references.values()) {
      const occ = ref.occurrences.find((item) =>
        item.locatable && spanContainsOffset(item.span, line, offset),
      );
      if (!occ) { continue; }
      const matchSet = new Set(occ.matchIds);
      const matches = ref.matches.filter(
        (m) => matchSet.has(m.id) || m.evidence.some((e) => spanOverlaps(e, occ.span)),
      );
      if (matches.length === 0) { continue; }
      if (!primary) {
        primary = { reference: ref, occurrence: occ };
      }
      for (const match of matches) {
        if (!seenMatchIds.has(match.id)) {
          seenMatchIds.add(match.id);
          aggregated.push(match);
        }
      }
    }
    if (!primary || aggregated.length === 0) {
      return null;
    }
    return {
      reference: primary.reference,
      occurrence: primary.occurrence,
      matches: aggregated,
    };
  }

  private buildNextMatch(
    existing: TerminalReference | undefined,
    matchId: string,
    discovery: ReferenceDiscovery,
  ): ReferenceMatch {
    const prev = existing?.matches.find((m) => m.id === matchId);
    const evidence = prev
      ? (prev.evidence.some((e) => sameLineRange(e, discovery.span))
          ? prev.evidence
          : [...prev.evidence, discovery.span])
      : [discovery.span];
    return {
      id: matchId,
      capabilityId: discovery.capabilityId,
      viewId: discovery.viewId,
      title: discovery.title,
      ...(discovery.summary !== undefined ? { summary: discovery.summary } : {}),
      data: discovery.data,
      evidence,
    };
  }

  private mergeIntoExisting(params: {
    existing: TerminalReference;
    discovery: ReferenceDiscovery;
    nextMatch: ReferenceMatch;
    nextOccurrence: ReferenceOccurrence;
    ts: number;
  }): TerminalReference {
    const { existing, discovery, nextMatch, nextOccurrence, ts } = params;
    const matches = existing.matches.some((m) => m.id === nextMatch.id)
      ? existing.matches.map((m) => (m.id === nextMatch.id ? nextMatch : m))
      : [...existing.matches, nextMatch];

    const existingOcc = existing.occurrences.find((o) => o.id === nextOccurrence.id);
    const occurrences = existingOcc
      ? existing.occurrences.map((o) => {
          if (o.id !== nextOccurrence.id) { return o; }
          const mergedMatchIds = o.matchIds.includes(nextMatch.id)
            ? o.matchIds
            : [...o.matchIds, nextMatch.id];
          return {
            ...o,
            visible: nextOccurrence.visible,
            locatable: true,
            span: nextOccurrence.span,
            hints: nextOccurrence.hints ?? o.hints,
            matchIds: mergedMatchIds,
          };
        })
      : [...existing.occurrences, nextOccurrence];

    const target = !existing.target.identity && discovery.target.identity
      ? discovery.target
      : existing.target;

    return {
      ...existing,
      target,
      matches,
      occurrences,
      lastSeenAt: ts,
    };
  }

  private pruneRecent(now: number): void {
    for (const [key, ref] of this.references.entries()) {
      const isVisible = ref.occurrences.some((occ) => occ.visible && occ.locatable);
      if (!isVisible && now - ref.lastSeenAt > this.recentTtlMs) {
        this.references.delete(key);
        this.recentEvictions += 1;
      }
    }
    const nonVisible = [...this.references.entries()]
      .filter(([, ref]) => !ref.occurrences.some((occ) => occ.visible && occ.locatable))
      .sort((a, b) => a[1].lastSeenAt - b[1].lastSeenAt);

    while (nonVisible.length > this.maxRecent) {
      const [evictKey] = nonVisible.shift()!;
      this.references.delete(evictKey);
      this.recentEvictions += 1;
    }
  }

  private emit(): void {
    this.cachedCapsuleList = null;
    for (const listener of this.listeners) {
      listener();
    }
  }
}
