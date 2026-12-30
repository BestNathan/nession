import type { ObservedLogicalLine } from '@/platform/terminal-runtime/emulator';
import type { PathCandidateHints, ReferenceCandidate } from '../types';
import { arbitrateCandidates } from './arbitrateCandidates';
import { detectLocalPathCandidates } from './localPathDetector';
import { detectOsc8Candidates } from './osc8Detector';
import { detectPlainFileUris, detectUrlCandidates } from './uriDetector';
import { stitchWrappedCandidates } from './wrapStitcher';

export { MAX_COMMON_SCAN_CHARS, MAX_STITCH_CHARS, MAX_STITCH_ROWS } from './constants';
export { normalizeTerminalFilePath } from './pathNormalize';
export { decodeFileUri } from './fileUri';
export { parseLinkSuffix, type ParsedLinkSuffix } from './linkSuffixParser';
export { detectOsc8Candidates } from './osc8Detector';
export { detectUrlCandidates, detectPlainFileUris, trimTerminalUrl } from './uriDetector';
export { detectLocalPathCandidates } from './localPathDetector';
export { stitchWrappedCandidates } from './wrapStitcher';
export { arbitrateCandidates } from './arbitrateCandidates';

/**
 * Parse one observed logical line through all tiers with strict priority-first
 * overlap arbitration (#5793).
 */
export function parseObservedLine(line: ObservedLogicalLine): ReferenceCandidate[] {
  const all = [
    ...detectOsc8Candidates(line),
    ...detectUrlCandidates(line),
    ...detectPlainFileUris(line),
    ...detectLocalPathCandidates(line),
  ];
  return arbitrateCandidates(all);
}

/**
 * Parse a consecutive batch of observed logical lines including bounded TUI
 * hard-wrap continuation stitching (up to 4 rows, max 16 KiB) and strict
 * tier-first overlap arbitration (#5793 SC-01/SC-02).
 */
export function parseObservedLines(lines: readonly ObservedLogicalLine[]): ReferenceCandidate[] {
  if (lines.length === 0) {
    return [];
  }
  const ordered = [...lines].sort((a, b) => a.startBufferLine - b.startBufferLine);
  const all: ReferenceCandidate[] = [];
  for (const line of ordered) {
    all.push(
      ...detectOsc8Candidates(line),
      ...detectUrlCandidates(line),
      ...detectPlainFileUris(line),
      ...detectLocalPathCandidates(line),
    );
  }
  all.push(...stitchWrappedCandidates(ordered));
  return arbitrateCandidates(all);
}

/**
 * Single-owner convenience extractor for plain-text callers such as
 * `workspaceFileLinks.ts`. Returns arbitrated `path` candidates only.
 */
export function extractPathCandidatesFromText(text: string): ReferenceCandidate[] {
  const syntheticLine: ObservedLogicalLine = {
    buffer: 'normal',
    generation: 1,
    logicalLineId: 'text',
    revision: 1,
    startBufferLine: 1,
    endBufferLine: 1,
    text,
    osc8Spans: [],
    visible: true,
  };
  return parseObservedLine(syntheticLine).filter((c) => {
    if (c.kind !== 'path') { return false; }
    const hints = c.hints as PathCandidateHints;
    return hints.sourceKind !== 'file-uri' && hints.sourceKind !== 'osc8-file';
  });
}
