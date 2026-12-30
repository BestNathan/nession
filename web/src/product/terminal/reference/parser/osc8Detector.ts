import type { ObservedLogicalLine } from '@/platform/terminal-runtime/emulator';
import type { Osc8CandidateHints, ReferenceCandidate } from '../types';
import { MAX_COMMON_SCAN_CHARS, spanOf } from './constants';
import { decodeFileUri } from './fileUri';

function parseHttpUrl(raw: string): { url: string; protocol: 'http:' | 'https:'; hostname: string } | null {
  try {
    const parsed = new URL(raw);
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
      return null;
    }
    if (!parsed.hostname) {
      return null;
    }
    return {
      url: raw,
      protocol: parsed.protocol,
      hostname: parsed.hostname,
    };
  } catch {
    return null;
  }
}

/**
 * Tier 1 detector: explicit sender-declared OSC 8 hyperlinks (`http(s)://` and
 * `file://`). Unsafe schemes (`javascript:`, `data:`, `vbscript:`) and
 * malformed URIs are discarded.
 */
export function detectOsc8Candidates(line: ObservedLogicalLine): ReferenceCandidate[] {
  const limit = Math.min(line.text.length, MAX_COMMON_SCAN_CHARS);
  const candidates: ReferenceCandidate[] = [];
  for (const osc of line.osc8Spans) {
    if (osc.start < 0 || osc.end <= osc.start || osc.start >= limit) {
      continue;
    }
    const end = Math.min(osc.end, limit);
    const raw = line.text.slice(osc.start, end);
    if (/^file:\/\//i.test(osc.uri)) {
      const fileHints = decodeFileUri(osc.uri, 'osc8-file');
      if (!fileHints) { continue; }
      candidates.push({
        kind: 'path',
        raw,
        span: spanOf(line, osc.start, end),
        hints: fileHints,
      });
      continue;
    }
    const parsed = parseHttpUrl(osc.uri);
    if (!parsed) {
      continue;
    }
    const hints: Osc8CandidateHints = {
      uri: parsed.url,
      protocol: parsed.protocol,
      hostname: parsed.hostname,
      ...(osc.id ? { id: osc.id } : {}),
    };
    candidates.push({
      kind: 'osc8',
      raw,
      span: spanOf(line, osc.start, end),
      hints,
    });
  }
  return candidates;
}
