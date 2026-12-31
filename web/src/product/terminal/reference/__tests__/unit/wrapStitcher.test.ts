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

describe('TUI hard-wrap continuation stitcher (SC-02, #5828 SC-04)', () => {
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

  it('stitches CJK lines using display column width instead of UTF-16 length (#5828)', () => {
    // 10 CJK chars (20 cols) + " web/src/components/" (20 chars) = 40 display cols (30 UTF-16 chars).
    const row1 = '中文说明内容测试一下 web/src/components/';
    const row2 = 'TerminalReferenceHoverPopover.tsx:12';
    const rows = [makeRow(1, row1, 40), makeRow(2, row2, 40)];
    const stitched = stitchWrappedCandidates(rows);
    expect(stitched).toHaveLength(1);
    expect(stitched[0]!.hints as PathCandidateHints).toMatchObject({
      normalizedPath: 'web/src/components/TerminalReferenceHoverPopover.tsx',
      line: 12,
    });
  });

  it('stitches tmux col-0 wrap from bullet-indented line and narrow TUI panels below terminal.cols', () => {
    const bulletRows = [
      makeRow(1, '  ● web/src/product/terminal/reference/', 80),
      makeRow(2, 'parser/wrapStitcher.ts:88:4', 80),
    ];
    const bulletStitched = stitchWrappedCandidates(bulletRows);
    expect(bulletStitched).toHaveLength(1);
    expect(bulletStitched[0]!.hints as PathCandidateHints).toMatchObject({
      normalizedPath: 'web/src/product/terminal/reference/parser/wrapStitcher.ts',
      line: 88,
      column: 4,
    });

    const narrowTui = [
      makeRow(1, '  crates/nession-agent/src/server/', 120),
      makeRow(2, '    websocket.rs:4259', 120),
    ];
    const narrowStitched = stitchWrappedCandidates(narrowTui);
    expect(narrowStitched).toHaveLength(1);
    expect(narrowStitched[0]!.hints as PathCandidateHints).toMatchObject({
      normalizedPath: 'crates/nession-agent/src/server/websocket.rs',
      line: 4259,
    });
  });

  it('stitches paths split before slash and across :line:col suffixes', () => {
    const splitSlash = [
      makeRow(1, '  crates/nession-mcp/src/handler', 80),
      makeRow(2, '  /tool_runner.rs:14', 80),
    ];
    const slashRes = stitchWrappedCandidates(splitSlash);
    expect(slashRes).toHaveLength(1);
    expect(slashRes[0]!.hints as PathCandidateHints).toMatchObject({
      normalizedPath: 'crates/nession-mcp/src/handler/tool_runner.rs',
      line: 14,
    });

    const splitLoc = [
      makeRow(1, '  web/packages/file-linkify/src/resolver.ts', 44),
      makeRow(2, '  :128:15', 44),
    ];
    const locRes = stitchWrappedCandidates(splitLoc);
    expect(locRes).toHaveLength(1);
    expect(locRes[0]!.hints as PathCandidateHints).toMatchObject({
      normalizedPath: 'web/packages/file-linkify/src/resolver.ts',
      line: 128,
      column: 15,
    });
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

  it('supports up to 8 stitched rows and caps at 8 (#5828)', () => {
    const rows = [
      makeRow(1, '│ https://example.org/aaaaaaaaaaaaaaaaaaaa/ │'),
      makeRow(2, '│ bbbbbbbbbbbbbbbbbbbb/ccccccccccccccccccc/ │'),
      makeRow(3, '│ dddddddddddddddddddd/eeeeeeeeeeeeeeeeeee/ │'),
      makeRow(4, '│ ffffffffffffffffffff/ggggggggggggggggggg/ │'),
      makeRow(5, '│ hhhhhhhhhhhhhhhhhhhh/iiiiiiiiiiiiiiiiiii/ │'),
      makeRow(6, '│ jjjjjjjjjjjjjjjjjjjj/kkkkkkkkkkkkkkkkkkk/ │'),
      makeRow(7, '│ llllllllllllllllllll/mmmmmmmmmmmmmmmmmmm/ │'),
      makeRow(8, '│ nnnnnnnnnnnnnnnnnnnn/ooooooooooooooooooo/ │'),
      makeRow(9, '│ pppppppppppppppppppp                      │'),
    ];
    const stitched = stitchWrappedCandidates(rows);
    expect(stitched[0]!.span.segments).toHaveLength(8);
    expect((stitched[0]!.hints as UrlCandidateHints).url).toContain('ooooooooooooooooooo');
    expect((stitched[0]!.hints as UrlCandidateHints).url).not.toContain('pppppppppp');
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

  it('does not stitch complete standalone paths with subsequent shell prompts or paths', () => {
    const withBashPrompt = [
      makeRow(1, ' ~/.claude/settings.json', 80),
      makeRow(2, 'bash-5.2$ printf "%s\\n" "__DONE__"', 80),
    ];
    expect(stitchWrappedCandidates(withBashPrompt)).toEqual([]);
    const parsedBash = parseObservedLines(withBashPrompt);
    const homePaths = parsedBash.filter((c) => c.kind === 'path');
    expect(homePaths).toHaveLength(1);
    expect((homePaths[0]!.hints as PathCandidateHints).normalizedPath).toBe('~/.claude/settings.json');

    const withUserHostPrompt = [
      makeRow(1, ' ~/.claude/settings.json', 80),
      makeRow(2, 'runner@host:~$ echo ok', 80),
    ];
    expect(stitchWrappedCandidates(withUserHostPrompt)).toEqual([]);

    const withOtherPath = [
      makeRow(1, ' ~/.claude/settings.json', 80),
      makeRow(2, 'src/other.ts', 80),
    ];
    expect(stitchWrappedCandidates(withOtherPath)).toEqual([]);

    const consecutiveDotRelative = [
      makeRow(1, '  web/src/components/Foo.tsx', 80),
      makeRow(2, '  ./src/bar.ts', 80),
    ];
    expect(stitchWrappedCandidates(consecutiveDotRelative)).toEqual([]);

    const consecutiveHome = [
      makeRow(1, '  web/src/components/Foo.tsx', 80),
      makeRow(2, '  ~/docs/readme.md', 80),
    ];
    expect(stitchWrappedCandidates(consecutiveHome)).toEqual([]);
  });
});
