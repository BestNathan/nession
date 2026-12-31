import { describe, expect, it } from 'vitest';
import type { ObservedLogicalLine } from '@/platform/terminal-runtime/emulator';
import {
  decodeFileUri,
  parseLinkSuffix,
  parseObservedLine,
  trimTerminalUrl,
} from '../../parser';
import type { PathCandidateHints, ReferenceCandidate, UrlCandidateHints } from '../../types';

function makeLine(text: string, overrides: Partial<ObservedLogicalLine> = {}): ObservedLogicalLine {
  return {
    buffer: 'normal',
    generation: 1,
    logicalLineId: 'normal-1-L1',
    revision: 1,
    startBufferLine: 1,
    endBufferLine: 1,
    text,
    osc8Spans: [],
    visible: true,
    ...overrides,
  };
}

function pathHintsOf(candidate: ReferenceCandidate): PathCandidateHints {
  return candidate.hints as PathCandidateHints;
}

describe('Terminal Reference parser (SC-01)', () => {
  it('recognizes strict http(s) URLs with balanced parens and trims CJK, borders, and emphasis', () => {
    const wiki = 'See https://en.wikipedia.org/wiki/Rust_(programming_language) for details.';
    const wikiRes = parseObservedLine(makeLine(wiki));
    expect(wikiRes).toHaveLength(1);
    expect(wikiRes[0]!.kind).toBe('url');
    expect((wikiRes[0]!.hints as UrlCandidateHints).url).toBe(
      'https://en.wikipedia.org/wiki/Rust_(programming_language)',
    );

    expect(trimTerminalUrl('https://example.com/a/b，查看')).toBe('https://example.com/a/b');
    expect(trimTerminalUrl('https://example.com/a/b。')).toBe('https://example.com/a/b');
    expect(trimTerminalUrl('https://example.com/a/b）')).toBe('https://example.com/a/b');
    expect(trimTerminalUrl('https://example.com/a/b】')).toBe('https://example.com/a/b');
    expect(trimTerminalUrl('https://example.com/a/b│')).toBe('https://example.com/a/b');
    expect(trimTerminalUrl('https://example.com/a/b**')).toBe('https://example.com/a/b');
    expect(trimTerminalUrl('https://example.com/a/b~~')).toBe('https://example.com/a/b');
    expect(trimTerminalUrl('https://example.com/a/b`')).toBe('https://example.com/a/b');
    expect(trimTerminalUrl('https://example.com/a/b)')).toBe('https://example.com/a/b');
    expect(trimTerminalUrl('https://example.com/a_(b))')).toBe('https://example.com/a_(b)');

    // Wrapped markdown emphasis & parens inside prose.
    const md = '**https://docs.example.org/guide** and (https://example.org/x?a=1&b=2)';
    const mdUrls = parseObservedLine(makeLine(md)).filter((c) => c.kind === 'url');
    expect(mdUrls.map((c) => c.raw)).toEqual([
      'https://docs.example.org/guide',
      'https://example.org/x?a=1&b=2',
    ]);
  });

  it('rejects non-http(s) URL schemes and bare domains', () => {
    const text =
      'javascript:alert(1) data:text/html,hi vbscript:x ftp://files.example.com/a github.com crates.io';
    const results = parseObservedLine(makeLine(text));
    expect(results).toEqual([]);
  });

  it('decodes plain file:/// and OSC 8 file:// URIs as explicit path candidates and prioritizes OSC 8 over regex', () => {
    const plain = parseObservedLine(makeLine('open file:///Users/alice/app/main.ts#L12C4 now'));
    expect(plain).toHaveLength(1);
    expect(plain[0]!.kind).toBe('path');
    expect(pathHintsOf(plain[0]!)).toMatchObject({
      normalizedPath: '/Users/alice/app/main.ts',
      line: 12,
      column: 4,
      isAbsolute: true,
      confidence: 'explicit',
      sourceKind: 'file-uri',
    });

    // Malformed / NUL / relative file:// URIs rejected.
    expect(decodeFileUri('file:///tmp/a%00b.ts')).toBeNull();
    expect(decodeFileUri('file:///tmp/%ZZ.ts')).toBeNull();
    expect(decodeFileUri('file://localhost')).toBeNull();
    expect(decodeFileUri('https://example.com/a.ts')).toBeNull();

    // OSC 8 file:// wins over overlapping regex path span even when regex is longer.
    const line = makeLine('Click here for src/app.ts:42', {
      osc8Spans: [{ start: 15, end: 25, uri: 'file:///repo/src/app.ts#L42' }],
    });
    const res = parseObservedLine(line);
    const hit = res.find((c) => c.span.start === 15);
    expect(hit).toBeDefined();
    expect(pathHintsOf(hit!)).toMatchObject({
      normalizedPath: '/repo/src/app.ts',
      line: 42,
      confidence: 'explicit',
      sourceKind: 'osc8-file',
    });

    // OSC 8 http(s):// wins over overlapping shorter/longer heuristic span.
    const oscHttp = makeLine('Read docs/guide.md', {
      osc8Spans: [{ start: 5, end: 14, uri: 'https://docs.example.org/guide' }],
    });
    const oscRes = parseObservedLine(oscHttp);
    expect(oscRes.some((c) => c.kind === 'osc8' && c.span.start === 5 && c.span.end === 14)).toBe(true);
  });

  it('recognizes paths across expanded boundaries including Markdown, stack frames, CLI flags, box borders, and CJK', () => {
    const cases: Array<{ text: string; expectedPath: string; line?: number; column?: number }> = [
      { text: '[a](src/app.ts)', expectedPath: 'src/app.ts' },
      { text: 'at fn (src/app.tsx:42:10)', expectedPath: 'src/app.tsx', line: 42, column: 10 },
      { text: 'Updated src/app.ts.', expectedPath: 'src/app.ts' },
      { text: '--config=config/app.yaml', expectedPath: 'config/app.yaml' },
      { text: '查看src/app.ts，确认', expectedPath: 'src/app.ts' },
      { text: '查看src/app.ts确认', expectedPath: 'src/app.ts' },
      { text: '│src/app.ts│', expectedPath: 'src/app.ts' },
      { text: '• docs/设计方案.md', expectedPath: 'docs/设计方案.md' },
      { text: 'edit node_modules/@xterm/xterm/index.d.ts', expectedPath: 'node_modules/@xterm/xterm/index.d.ts' },
      { text: 'route app/[id]/page.tsx', expectedPath: 'app/[id]/page.tsx' },
      { text: 'route (auth)/login.tsx', expectedPath: '(auth)/login.tsx' },
      { text: 'file c++/foo.cpp', expectedPath: 'c++/foo.cpp' },
      { text: 'svelte src/+page.svelte', expectedPath: 'src/+page.svelte' },
      { text: 'open "docs/my notes.md" now', expectedPath: 'docs/my notes.md' },
      { text: 'File "/app/main.py", line 42', expectedPath: '/app/main.py', line: 42 },
    ];

    for (const tc of cases) {
      const paths = parseObservedLine(makeLine(tc.text)).filter((c) => c.kind === 'path');
      expect(paths.length, tc.text).toBeGreaterThanOrEqual(1);
      const match = paths.find((p) => pathHintsOf(p).normalizedPath === tc.expectedPath);
      expect(match, `${tc.text} -> ${JSON.stringify(paths)}`).toBeDefined();
      if (tc.line !== undefined) {
        expect(pathHintsOf(match!).line, tc.text).toBe(tc.line);
      }
      if (tc.column !== undefined) {
        expect(pathHintsOf(match!).column, tc.text).toBe(tc.column);
      }
    }
  });

  it('recognizes extensionless paths with /, well-known bare filenames, and git diff prefixes', () => {
    const line = makeLine(
      'Check /etc/hosts ./gates/run scripts/build Makefile Dockerfile CLAUDE.md AGENTS.md .mcp.json a/src/app.ts b/src/app.ts',
    );
    const paths = parseObservedLine(line)
      .filter((c) => c.kind === 'path')
      .map(pathHintsOf);
    const normalized = paths.map((h) => h.normalizedPath);
    expect(normalized).toContain('/etc/hosts');
    expect(normalized).toContain('gates/run');
    expect(normalized).toContain('scripts/build');
    expect(normalized).toContain('Makefile');
    expect(normalized).toContain('Dockerfile');
    expect(normalized).toContain('CLAUDE.md');
    expect(normalized).toContain('AGENTS.md');
    expect(normalized).toContain('.mcp.json');
    expect(paths.find((h) => h.normalizedPath === 'a/src/app.ts')?.diffPrefix).toBe('a');
    expect(paths.find((h) => h.normalizedPath === 'b/src/app.ts')?.diffPrefix).toBe('b');
    for (const h of paths) {
      expect(h.confidence).toBe('high');
    }
  });

  it('parses all VS Code-grade location suffix formats', () => {
    expect(parseLinkSuffix('src/a.ts:42', 8)).toEqual({ length: 3, line: 42 });
    expect(parseLinkSuffix('src/a.ts:42:', 8)).toEqual({ length: 3, line: 42 });
    expect(parseLinkSuffix('src/a.ts:42:10', 8)).toEqual({ length: 6, line: 42, column: 10 });
    expect(parseLinkSuffix('src/a.ts:42:10-45:2', 8)).toEqual({
      length: 11,
      line: 42,
      column: 10,
      endLine: 45,
      endColumn: 2,
    });
    expect(parseLinkSuffix('src/a.ts(42)', 8)).toEqual({ length: 4, line: 42 });
    expect(parseLinkSuffix('src/a.ts(42,10)', 8)).toEqual({ length: 7, line: 42, column: 10 });
    expect(parseLinkSuffix('src/a.ts(42, 10)', 8)).toEqual({ length: 8, line: 42, column: 10 });
    expect(parseLinkSuffix('src/a.ts[42, 10]', 8)).toEqual({ length: 8, line: 42, column: 10 });
    expect(parseLinkSuffix('src/a.ts#L10-L20', 8)).toEqual({ length: 8, line: 10, endLine: 20 });
    expect(parseLinkSuffix('src/a.ts#L10C2-L20C8', 8)).toEqual({
      length: 12,
      line: 10,
      column: 2,
      endLine: 20,
      endColumn: 8,
    });
    expect(parseLinkSuffix('src/a.ts#42', 8)).toEqual({ length: 3, line: 42 });
    expect(parseLinkSuffix('src/a.ts, line 42', 8)).toEqual({ length: 9, line: 42 });
    expect(parseLinkSuffix('src/a.ts, line 42, col 10', 8)).toEqual({
      length: 17,
      line: 42,
      column: 10,
    });
    expect(parseLinkSuffix('src/a.ts on line 42', 8)).toEqual({ length: 11, line: 42 });
  });

  it('rejects code member chains, bare domains, semver, ellipsis, IPv4, dates, and MIME pairs', () => {
    const noisy = [
      'console.log',
      'this.store',
      'process.env',
      'window.open',
      'std.io',
      '.filter',
      '.map',
      '.length',
      'github.com',
      'crates.io',
      'v1.0.0-alpha.beta',
      'v1.2.3-rc1',
      '1.2.3',
      '...done',
      '..foo',
      '127.0.0.1',
      'text/plain',
      'application/json',
      'yes/no',
      '2026/12/30',
      'foo.unknownextxyz',
    ].join(' ');
    expect(parseObservedLine(makeLine(noisy))).toEqual([]);
  });

  it('classifies bare allowlisted filenames as ambiguous', () => {
    const res = parseObservedLine(makeLine('Check config.ts and notes.md'));
    expect(res).toHaveLength(2);
    expect(pathHintsOf(res[0]!).confidence).toBe('ambiguous');
    expect(pathHintsOf(res[1]!).confidence).toBe('ambiguous');
  });

  it('recognizes trailing-slash directory hints, Windows drive paths, Rust traces, and space-fallback paths (#5828)', () => {
    const dirs = parseObservedLine(makeLine('ls crates/nession-mcp/ /etc/nginx/'));
    expect(dirs.map((d) => pathHintsOf(d))).toMatchObject([
      { normalizedPath: 'crates/nession-mcp', isDirectoryHint: true },
      { normalizedPath: '/etc/nginx', isDirectoryHint: true },
    ]);

    const win = parseObservedLine(makeLine('error C:\\Users\\dev\\app.ts:12:3'));
    expect(pathHintsOf(win[0]!)).toMatchObject({
      normalizedPath: 'C:/Users/dev/app.ts',
      pathKind: 'absolute_win',
      line: 12,
      column: 3,
    });

    const rust = parseObservedLine(makeLine(' --> crates/nession-agent/src/main.rs:88:5'));
    expect(pathHintsOf(rust[0]!)).toMatchObject({
      normalizedPath: 'crates/nession-agent/src/main.rs',
      line: 88,
      column: 5,
    });

    const spaced = parseObservedLine(makeLine('open /Users/admin/Library/Application Support/foo.json'));
    expect(spaced.some((c) => pathHintsOf(c).normalizedPath === '/Users/admin/Library/Application Support/foo.json')).toBe(true);
  });
});
