import type {
  ContentSpan,
  ContentSpanSegment,
  PathCandidateHints,
  ReferenceCandidate,
} from '../types';

function candidateTier(candidate: ReferenceCandidate): number {
  if (candidate.kind === 'osc8') {
    return 4;
  }
  if (candidate.kind === 'path') {
    const hints = candidate.hints as PathCandidateHints;
    if (hints.sourceKind === 'osc8-file') { return 4; }
    if (hints.sourceKind === 'file-uri') { return 3; }
    return hints.confidence === 'ambiguous' ? 1 : 2;
  }
  return 3;
}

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

function spansOverlap(a: ContentSpan, b: ContentSpan): boolean {
  if (a.buffer !== b.buffer || a.generation !== b.generation) {
    return false;
  }
  const segsA = spanSegmentsOf(a);
  const segsB = spanSegmentsOf(b);
  for (const sa of segsA) {
    for (const sb of segsB) {
      if (sa.logicalLineId === sb.logicalLineId && sa.start < sb.end && sb.start < sa.end) {
        return true;
      }
    }
  }
  return false;
}

/**
 * Deterministic overlap arbitration (#5793).
 *
 * Strictly enforces tier priority FIRST:
 *   osc8 / osc8-file (4) > url / file-uri (3) > path(explicit|high) (2) > path(ambiguous) (1)
 *
 * Within the same tier, prefers longest total span (so a stitched multi-row
 * candidate beats its truncated per-row fragment), then earliest buffer line
 * and start offset.
 */
export function arbitrateCandidates(candidates: readonly ReferenceCandidate[]): ReferenceCandidate[] {
  const ordered = [...candidates].sort((a, b) => {
    const tierDiff = candidateTier(b) - candidateTier(a);
    if (tierDiff !== 0) { return tierDiff; }
    const lenDiff = totalSpanLength(b.span) - totalSpanLength(a.span);
    if (lenDiff !== 0) { return lenDiff; }
    const lineDiff = a.span.startBufferLine - b.span.startBufferLine;
    if (lineDiff !== 0) { return lineDiff; }
    return a.span.start - b.span.start;
  });

  const accepted: ReferenceCandidate[] = [];
  for (const candidate of ordered) {
    if (accepted.some((existing) => spansOverlap(existing.span, candidate.span))) {
      continue;
    }
    accepted.push(candidate);
  }
  accepted.sort((a, b) => {
    const lineDiff = a.span.startBufferLine - b.span.startBufferLine;
    if (lineDiff !== 0) { return lineDiff; }
    return a.span.start - b.span.start;
  });
  return accepted;
}
