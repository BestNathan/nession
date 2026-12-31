import {
  buildScopeKey,
  type ContentSpan,
  type ContentSpanSegment,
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

function spanSegmentsOf(span: ContentSpan): readonly ContentSpanSegment[] {
  if (span.segments && span.segments.length > 0) {
    return span.segments;
  }
  return [{
    logicalLineId: span.logicalLineId,
    revision: span.revision,
    startBufferLine: span.startBufferLine,
    endBufferLine: span.endBufferLine,
    start: span.start,
    end: span.end,
  }];
}

function spanOverlaps(a: ContentSpan, b: ContentSpan): boolean {
  if (a.buffer !== b.buffer || a.generation !== b.generation) {
    return false;
  }
  const segsA = spanSegmentsOf(a);
  const segsB = spanSegmentsOf(b);
  for (const sa of segsA) {
    for (const sb of segsB) {
      if (
        sa.logicalLineId === sb.logicalLineId &&
        sa.revision === sb.revision &&
        sa.start < sb.end &&
        sb.start < sa.end
      ) {
        return true;
      }
    }
  }
  return false;
}

function spanContainsOffset(
  span: ContentSpan,
  line: { buffer: string; generation: number; logicalLineId: string; revision: number },
  offset: number,
): boolean {
  if (span.buffer !== line.buffer || span.generation !== line.generation) {
    return false;
  }
  if (span.segments && span.segments.length > 0) {
    return span.segments.some(
      (seg) =>
        seg.logicalLineId === line.logicalLineId &&
        seg.revision === line.revision &&
        offset >= seg.start &&
        offset < seg.end,
    );
  }
  return (
    span.logicalLineId === line.logicalLineId &&
    span.revision === line.revision &&
    offset >= span.start &&
    offset < span.end
  );
}

function isSpanStaleForRevisions(
  span: ContentSpan,
  buffer: 'normal' | 'alternate',
  generation: number,
  revisions: ReadonlyMap<string, number>,
): boolean {
  if (span.buffer !== buffer || span.generation !== generation) {
    return false;
  }
  if (span.segments && span.segments.length > 0) {
    return span.segments.some((seg) => {
      const latest = revisions.get(seg.logicalLineId);
      return latest !== undefined && latest > seg.revision;
    });
  }
  const latest = revisions.get(span.logicalLineId);
  return latest !== undefined && latest > span.revision;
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
  if (s.segments && s.segments.length > 0) {
    const segKey = s.segments
      .map((seg) => `${seg.logicalLineId}@${seg.revision}:${seg.start}-${seg.end}`)
      .join('+');
    return `${s.buffer}:${s.generation}:stitched:${segKey}`;
  }
  return `${s.buffer}:${s.generation}:${s.logicalLineId}:${s.start}:${s.end}`;
}

function matchKeyFor(discovery: ReferenceDiscovery): string {
  return `${discovery.capabilityId}|${discovery.viewId}|${referenceKeyFor(discovery)}`;
}

function totalSpanLength(span: ContentSpan): number {
  if (span.segments && span.segments.length > 0) {
    let total = 0;
    for (const seg of span.segments) {
      total += Math.max(0, seg.end - seg.start);
    }
    return total;
  }
  return Math.max(0, span.end - span.start);
}

function sameLineRange(a: ContentSpan, b: ContentSpan): boolean {
  if (
    a.buffer !== b.buffer ||
    a.generation !== b.generation ||
    a.logicalLineId !== b.logicalLineId ||
    a.revision !== b.revision ||
    a.start !== b.start ||
    a.end !== b.end
  ) {
    return false;
  }
  const segsA = a.segments ?? [];
  const segsB = b.segments ?? [];
  if (segsA.length !== segsB.length) {
    return false;
  }
  for (let i = 0; i < segsA.length; i += 1) {
    const sa = segsA[i]!;
    const sb = segsB[i]!;
    if (
      sa.logicalLineId !== sb.logicalLineId ||
      sa.revision !== sb.revision ||
      sa.start !== sb.start ||
      sa.end !== sb.end
    ) {
      return false;
    }
  }
  return true;
}

/**
 * Bounded, frontend-derived Session-scoped Reference Store (#4877/#5793).
 *
 * - Strictly isolated by `buildScopeKey(scope)` (session/instance/agent/source/sandbox/repo)
 * - Only confirmed discoveries become published `Match`es; a Reference enters
 *   the store only when it carries at least one displayable Match
 * - Deduplicates confirmed canonical targets within the same scope while
 *   retaining per-occurrence evidence and navigation hints
 * - Evicts stale occurrences when a `logicalLineId` advances `revision`
 * - Avoids redundant `emit()` / `lastSeenAt` churn on identical re-scans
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
    const refKey = referenceKeyFor(discovery);
    const occId = occurrenceKeyFor(discovery);
    const matchId = matchKeyFor(discovery);
    const existing = this.references.get(refKey);

    if (
      existing &&
      this.isIdenticalDiscovery({ existing, discovery, occId, matchId, raw, visible })
    ) {
      return existing;
    }

    const ts = this.now();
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
    if (discovery.span.segments && discovery.span.segments.length >= 2) {
      this.pruneSupersededSingleRowOccurrences(refKey, discovery.span);
    }
    this.pruneRecent(ts);
    this.emit();
    return updated;
  }

  private pruneSupersededSingleRowOccurrences(
    winningRefKey: string,
    stitchedSpan: ContentSpan,
  ): void {
    for (const [key, ref] of this.references.entries()) {
      if (key === winningRefKey) {
        continue;
      }
      const keptOccs = ref.occurrences.filter(
        (occ) => (occ.span.segments && occ.span.segments.length >= 2) || !spanOverlaps(occ.span, stitchedSpan),
      );
      if (keptOccs.length === ref.occurrences.length) {
        continue;
      }
      if (keptOccs.length === 0) {
        this.references.delete(key);
      } else {
        this.references.set(key, { ...ref, occurrences: keptOccs });
      }
    }
  }

  /**
   * Evict stale occurrences and evidence spans belonging to older revisions of
   * updated logical lines (#5793 SC-03).
   */
  evictStaleLineRevisions(
    buffer: 'normal' | 'alternate',
    generation: number,
    revisions: ReadonlyMap<string, number>,
  ): void {
    if (revisions.size === 0 || this.references.size === 0) {
      return;
    }
    let changed = false;
    for (const [key, ref] of this.references.entries()) {
      const keptOccs = ref.occurrences.filter(
        (occ) => !isSpanStaleForRevisions(occ.span, buffer, generation, revisions),
      );
      let matchesChanged = false;
      const nextMatches = ref.matches.map((m) => {
        const keptEvidence = m.evidence.filter(
          (ev) => !isSpanStaleForRevisions(ev, buffer, generation, revisions),
        );
        if (keptEvidence.length === m.evidence.length) {
          return m;
        }
        matchesChanged = true;
        return { ...m, evidence: keptEvidence };
      });
      if (keptOccs.length === ref.occurrences.length && !matchesChanged) {
        continue;
      }
      changed = true;
      if (keptOccs.length === 0) {
        this.references.delete(key);
      } else {
        this.references.set(key, {
          ...ref,
          occurrences: keptOccs,
          matches: matchesChanged ? nextMatches : ref.matches,
        });
      }
    }
    if (changed) {
      this.emit();
    }
  }

  /**
   * Update visibility and reflowed coordinates for one active buffer generation.
   * Occurrences whose `logicalLineId` advanced to a newer `revision` are evicted
   * instead of stamping the newer revision onto stale spans (#5793 SC-03).
   */
  syncVisibleLines(
    buffer: 'normal' | 'alternate',
    generation: number,
    visibleRange: { start: number; end: number },
    reflowedLines: ReadonlyMap<string, { startBufferLine: number; endBufferLine: number; revision: number }>,
  ): void {
    let changed = false;
    const revMap = new Map<string, number>();
    for (const [lineId, info] of reflowedLines.entries()) {
      revMap.set(lineId, info.revision);
    }

    for (const [key, ref] of this.references.entries()) {
      const nextOccurrences: ReferenceOccurrence[] = [];
      let refChanged = false;

      for (const occ of ref.occurrences) {
        if (occ.span.buffer !== buffer || occ.span.generation !== generation) {
          if (occ.visible || occ.locatable) {
            refChanged = true;
            nextOccurrences.push({ ...occ, visible: false, locatable: false });
          } else {
            nextOccurrences.push(occ);
          }
          continue;
        }
        if (isSpanStaleForRevisions(occ.span, buffer, generation, revMap)) {
          refChanged = true;
          continue;
        }
        const reflowed = reflowedLines.get(occ.span.logicalLineId);
        const startLine = reflowed?.startBufferLine ?? occ.span.startBufferLine;
        const endLine = reflowed?.endBufferLine ?? occ.span.endBufferLine;
        const visible = endLine >= visibleRange.start && startLine <= visibleRange.end;
        if (
          occ.visible === visible &&
          occ.span.startBufferLine === startLine &&
          occ.span.endBufferLine === endLine
        ) {
          nextOccurrences.push(occ);
          continue;
        }
        refChanged = true;
        nextOccurrences.push({
          ...occ,
          visible,
          span: { ...occ.span, startBufferLine: startLine, endBufferLine: endLine },
        });
      }

      if (!refChanged) {
        continue;
      }
      changed = true;
      if (nextOccurrences.length === 0) {
        this.references.delete(key);
      } else {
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
      let refChanged = false;
      const nextOccs = ref.occurrences.map((occ) => {
        if (occ.span.buffer !== buffer || occ.span.generation !== activeGeneration) {
          if (occ.visible || occ.locatable) {
            refChanged = true;
            return { ...occ, visible: false, locatable: false };
          }
        }
        return occ;
      });
      if (refChanged) {
        changed = true;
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
   * Enforces revision agreement so ghost occurrences from overwritten lines
   * never hijack hits (#5793 SC-03).
   */
  findHit(
    line: { buffer: string; generation: number; logicalLineId: string; revision: number },
    offset: number,
  ): StoreHitResult | null {
    const hits: { reference: TerminalReference; occurrence: ReferenceOccurrence; matches: ReferenceMatch[]; spanLen: number }[] = [];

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
      hits.push({ reference: ref, occurrence: occ, matches, spanLen: totalSpanLength(occ.span) });
    }
    if (hits.length === 0) {
      return null;
    }
    hits.sort((a, b) => b.spanLen - a.spanLen);
    const primary = hits[0]!;
    const aggregated: ReferenceMatch[] = [];
    const seenMatchIds = new Set<string>();
    for (const item of hits) {
      if (item.reference.id !== primary.reference.id && !spanOverlaps(item.occurrence.span, primary.occurrence.span)) {
        continue;
      }
      for (const match of item.matches) {
        if (!seenMatchIds.has(match.id)) {
          seenMatchIds.add(match.id);
          aggregated.push(match);
        }
      }
    }
    return {
      reference: primary.reference,
      occurrence: primary.occurrence,
      matches: aggregated,
    };
  }

  private isIdenticalDiscovery(params: {
    existing: TerminalReference;
    discovery: ReferenceDiscovery;
    occId: string;
    matchId: string;
    raw: string;
    visible: boolean;
  }): boolean {
    const { existing, discovery, occId, matchId, raw, visible } = params;
    if (!existing.target.identity && discovery.target.identity) {
      return false;
    }
    const existingMatch = existing.matches.find((m) => m.id === matchId);
    if (!existingMatch) {
      return false;
    }
    if (
      existingMatch.title !== discovery.title ||
      existingMatch.summary !== discovery.summary ||
      !existingMatch.evidence.some((e) => sameLineRange(e, discovery.span))
    ) {
      return false;
    }
    const existingOcc = existing.occurrences.find((o) => o.id === occId);
    if (!existingOcc) {
      return false;
    }
    return (
      existingOcc.raw === raw &&
      existingOcc.visible === visible &&
      existingOcc.locatable === true &&
      existingOcc.matchIds.includes(matchId) &&
      sameLineRange(existingOcc.span, discovery.span)
    );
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
