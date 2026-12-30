import type { ObservedLogicalLine } from '@/platform/terminal-runtime/emulator';
import type { ReferenceCandidate } from './types';
import {
  detectLocalPathCandidates,
  detectOsc8Candidates,
  detectPlainFileUris,
  detectUrlCandidates,
  MAX_COMMON_SCAN_CHARS,
  parseObservedLine,
  parseObservedLines,
} from './parser';

export { MAX_COMMON_SCAN_CHARS, parseObservedLine, parseObservedLines };

/** Tier 1 OSC 8 candidates (`http(s)://` and `file://`). */
export function recognizeOsc8(line: ObservedLogicalLine): ReferenceCandidate[] {
  return detectOsc8Candidates(line);
}

/** Tier 2 strict `http(s)://` URL candidates. */
export function recognizeUrls(line: ObservedLogicalLine): ReferenceCandidate[] {
  return detectUrlCandidates(line);
}

/** Tier 2/3/4 path candidates (plain `file:///`, anchored, bare, suffixed). */
export function recognizePaths(line: ObservedLogicalLine): ReferenceCandidate[] {
  return [
    ...detectPlainFileUris(line),
    ...detectLocalPathCandidates(line),
  ];
}

/**
 * Emit reusable common syntax candidates (`osc8`, `url`, `path`), resolving
 * overlaps strictly by tier priority first (`osc8 > url > high-path > ambiguous-path`).
 */
export function recognizeCommonCandidates(line: ObservedLogicalLine): ReferenceCandidate[] {
  return parseObservedLine(line);
}
