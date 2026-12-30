import { describe, expect, it } from 'vitest';
import type { ObservedLogicalLine } from '@/platform/terminal-runtime/emulator';
import { parseObservedLines, stitchWrappedCandidates } from '../../parser';
import type { PathCandidateHints, UrlCandidateHints } from '../../types';

function makeRow(
  bufferLine: number,
  text: string,
  cols?: number,
): ObservedLogicalLine {
  return {
    buffer: 'normal',
    generation: 1,
    logicalLineId: `L${bufferLine}`,
    revision: 1,
    startBufferLine: bufferLine,
    endBufferLine: bufferLine,
    text,
    osc8Spans: [],
    visible: true,
    ...(cols !== undefined ? { cols } : {}),
  };
}

describe('TUI hard-wrap continuation stitcher (SC-02)', () => {
  it('stitches a box-bordered wrapped URL across 3 rows with exact per-row segments', () => {
    const rows = [
      makeRow(1, '│ https://github.com/BestNathan/nession/issues/5793/comments/ │'),
      makeRow(2, '│ 1234567890/details?tab=timeline&filter=active&sort=updated_ │'),
      makeRow(3, '│ at#issuecomment-999                                         │'),
    ];
    const parsed = parseObservedLines(rows);
    const urls = parsed.filter((c) => c.kind === 'url');
    expect(urls).toHaveLength(1);
    expect((urls[0]!.hints as UrlCandidateHints).url).toBe(
      'https://github.com/BestNathan/nession/issues/5793/comments/1234567890/details?tab=timeline&filter=active&sort=updated_at#issuecomment-999',
    );
    expect(urls[0]!.span.segments).toHaveLength(3);
    expect(urls[0]!.span.segments!.map((s) => s.logicalLineId)).toEqual(['L1', 'L2', 'L3']);
    // Slice back from source rows matches stitched URL losslessly.
    const reconstructed = urls[0]!.span.segments!
      .map((s) => rows.find((r) => r.logicalLineId === s.logicalLineId)!.text.slice(s.start, s.end))
      .join('');
    expect(reconstructed).toBe((urls[0]!.hints as UrlCandidateHints).url);
  });

  it('stitches an indented hard-wrapped path when row 1 reaches terminal cols', () => {
    const row1 = '  web/src/product/terminal/reference/';
    const row2 = '  parser/localPathDetector.ts:42:10';
    const rows = [makeRow(1, row1, 38), makeRow(2, row2, 38)];
    const stitched = stitchWrappedCandidates(rows);
    expect(stitched).toHaveLength(1);
    expect(stitched[0]!.kind).toBe('path');
    expect(stitched[0]!.hints as PathCandidateHints).toMatchObject({
      normalizedPath: 'web/src/product/terminal/reference/parser/localPathDetector.ts',
      line: 42,
      column: 10,
    });
    expect(stitched[0]!.span.segments).toHaveLength(2);
  });

  it('stitches left-bordered TUI panes without right border', () => {
    const rows = [
      makeRow(1, '│ https://docs.example.org/architecture/terminal-reference'),
      makeRow(2, '│ /wrap-stitching/details.html'),
    ];
    const stitched = stitchWrappedCandidates(rows);
    expect(stitched).toHaveLength(1);
    expect((stitched[0]!.hints as UrlCandidateHints).url).toBe(
      'https://docs.example.org/architecture/terminal-reference/wrap-stitching/details.html',
    );
  });

  it('caps stitching at 4 rows maximum', () => {
    const rows = [
      makeRow(1, '│ https://example.org/aaaaaaaaaaaaaaaaaaaa/ │'),
      makeRow(2, '│ bbbbbbbbbbbbbbbbbbbb/ccccccccccccccccccc/ │'),
      makeRow(3, '│ dddddddddddddddddddd/eeeeeeeeeeeeeeeeeee/ │'),
      makeRow(4, '│ ffffffffffffffffffff/ggggggggggggggggggg/ │'),
      makeRow(5, '│ hhhhhhhhhhhhhhhhhhhh                      │'),
    ];
    const stitched = stitchWrappedCandidates(rows);
    expect(stitched[0]!.span.segments).toHaveLength(4);
    expect((stitched[0]!.hints as UrlCandidateHints).url).not.toContain('hhhhhhhhhh');
  });

  it('refuses to stitch across empty lines, shell prompts, mismatched borders, dividers, or prose', () => {
    const emptyGap = [
      makeRow(1, '│ https://example.org/aaaaaaaaaaaaaaaaaaaaaaaa/ │'),
      makeRow(2, '│                                               │'),
      makeRow(3, '│ continuation                                  │'),
    ];
    expect(stitchWrappedCandidates(emptyGap)).toEqual([]);

    const prompt = [
      makeRow(1, '  https://example.org/aaaaaaaaaaaaaaaaaaaaaaaa/', 47),
      makeRow(2, '  $ echo next-command', 47),
    ];
    expect(stitchWrappedCandidates(prompt)).toEqual([]);

    const mismatchBorder = [
      makeRow(1, '│ https://example.org/aaaaaaaaaaaaaaaaaaaaaaaa/ │'),
      makeRow(2, '  │ continuation                                │'),
    ];
    expect(stitchWrappedCandidates(mismatchBorder)).toEqual([]);

    const divider = [
      makeRow(1, '│ https://example.org/aaaaaaaaaaaaaaaaaaaaaaaa/ │'),
      makeRow(2, '├───────────────────────────────────────────────┤'),
      makeRow(3, '│ continuation                                  │'),
    ];
    expect(stitchWrappedCandidates(divider)).toEqual([]);

    const prose = [
      makeRow(1, '│ https://example.org/aaaaaaaaaaaaaaaaaaaaaaaa/ │'),
      makeRow(2, '│ Next sentence continues here                  │'),
    ];
    expect(stitchWrappedCandidates(prose)).toEqual([]);
  });
});
