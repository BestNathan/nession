import { describe, expect, it } from 'vitest';
import {
  createFileLinkifier,
  displayWidthOf,
  matchFileLinks,
  type FileLinkMatch,
} from '../src';

const PACKAGE_SOURCES = import.meta.glob('../src/*.ts', {
  query: '?raw',
  import: 'default',
  eager: true,
}) as Record<string, string>;

interface PositiveCase {
  readonly id: string;
  readonly text: string;
  readonly expectedPath: string;
  readonly pathKind?: FileLinkMatch['pathKind'];
  readonly isDirectoryHint?: boolean;
  readonly line?: number;
  readonly column?: number;
  readonly confidence?: FileLinkMatch['confidence'];
  readonly sourceKind?: FileLinkMatch['sourceKind'];
  readonly diffPrefix?: 'a' | 'b';
  readonly verificationGated?: boolean;
}

interface NegativeCase {
  readonly id: string;
  readonly text: string;
}

const POSITIVE_CORPUS: readonly PositiveCase[] = [
  // 1-10: POSIX absolute paths & files
  { id: 'pos-001', text: 'open /etc/hosts', expectedPath: '/etc/hosts', pathKind: 'absolute_posix' },
  { id: 'pos-002', text: 'cat /Users/admin/workspace/README.md', expectedPath: '/Users/admin/workspace/README.md', pathKind: 'absolute_posix' },
  { id: 'pos-003', text: 'tail -f /var/log/system.log', expectedPath: '/var/log/system.log', pathKind: 'absolute_posix' },
  { id: 'pos-004', text: 'ls /tmp/build-output/', expectedPath: '/tmp/build-output', pathKind: 'absolute_posix', isDirectoryHint: true },
  { id: 'pos-005', text: 'cd /etc/nginx/', expectedPath: '/etc/nginx', pathKind: 'absolute_posix', isDirectoryHint: true },
  { id: 'pos-006', text: 'error at /app/src/index.ts:14:9', expectedPath: '/app/src/index.ts', line: 14, column: 9 },
  { id: 'pos-007', text: 'load /opt/homebrew/bin/node', expectedPath: '/opt/homebrew/bin/node', pathKind: 'absolute_posix' },
  { id: 'pos-008', text: 'stat /private/tmp/demo.txt', expectedPath: '/private/tmp/demo.txt', pathKind: 'absolute_posix' },
  { id: 'pos-009', text: 'GET /api/v1/sessions', expectedPath: '/api/v1/sessions', pathKind: 'absolute_posix', verificationGated: true },
  { id: 'pos-010', text: 'route /v2/manifests', expectedPath: '/v2/manifests', pathKind: 'absolute_posix', verificationGated: true },
  // 11-20: file:// URIs & Windows drive paths
  { id: 'pos-011', text: 'see file:///Users/alice/app/main.ts#L12C4', expectedPath: '/Users/alice/app/main.ts', line: 12, column: 4, confidence: 'explicit', sourceKind: 'file-uri', verificationGated: false },
  { id: 'pos-012', text: 'dir file:///Users/alice/repo/src/', expectedPath: '/Users/alice/repo/src', isDirectoryHint: true, confidence: 'explicit', sourceKind: 'file-uri', verificationGated: false },
  { id: 'pos-013', text: 'file:///tmp/my%20file.txt', expectedPath: '/tmp/my file.txt', confidence: 'explicit', sourceKind: 'file-uri', verificationGated: false },
  { id: 'pos-014', text: 'error in C:\\Users\\dev\\app.ts:12:3', expectedPath: 'C:/Users/dev/app.ts', pathKind: 'absolute_win', line: 12, column: 3 },
  { id: 'pos-015', text: 'open D:/proj/src/main.rs:88', expectedPath: 'D:/proj/src/main.rs', pathKind: 'absolute_win', line: 88 },
  { id: 'pos-016', text: 'dir C:\\Program Files\\App\\', expectedPath: 'C:/Program Files/App', pathKind: 'absolute_win', isDirectoryHint: true },
  { id: 'pos-017', text: 'edit "C:\\Users\\Alice Smith\\notes.md"', expectedPath: 'C:/Users/Alice Smith/notes.md', pathKind: 'absolute_win' },
  { id: 'pos-018', text: 'E:\\work\\src\\lib.rs(42,10)', expectedPath: 'E:/work/src/lib.rs', pathKind: 'absolute_win', line: 42, column: 10 },
  { id: 'pos-019', text: 'file:///etc/hosts', expectedPath: '/etc/hosts', confidence: 'explicit', sourceKind: 'file-uri', verificationGated: false },
  { id: 'pos-020', text: 'file:///var/log/app.log:99:2', expectedPath: '/var/log/app.log', line: 99, column: 2, confidence: 'explicit', sourceKind: 'file-uri', verificationGated: false },
  // 21-30: Home-relative & dot-relative
  { id: 'pos-021', text: 'cat ~/.claude/settings.json', expectedPath: '~/.claude/settings.json', pathKind: 'home_relative' },
  { id: 'pos-022', text: 'ls ~/.nession/worktrees/', expectedPath: '~/.nession/worktrees', pathKind: 'home_relative', isDirectoryHint: true },
  { id: 'pos-023', text: 'open ~/Documents/notes.md:5', expectedPath: '~/Documents/notes.md', pathKind: 'home_relative', line: 5 },
  { id: 'pos-024', text: 'run ./scripts/build.sh', expectedPath: 'scripts/build.sh', pathKind: 'dot_relative' },
  { id: 'pos-025', text: 'cd ./web/', expectedPath: 'web', pathKind: 'dot_relative', isDirectoryHint: true },
  { id: 'pos-026', text: 'read ../shared/config.toml', expectedPath: '../shared/config.toml', pathKind: 'dot_relative' },
  { id: 'pos-027', text: 'ls ../../crates/', expectedPath: '../../crates', pathKind: 'dot_relative', isDirectoryHint: true },
  { id: 'pos-028', text: 'exec ./gates/run', expectedPath: 'gates/run', pathKind: 'dot_relative' },
  { id: 'pos-029', text: 'edit ~/My Projects/app/main.ts', expectedPath: '~/My Projects/app/main.ts', pathKind: 'home_relative', verificationGated: true },
  { id: 'pos-030', text: 'check ~/.zshrc', expectedPath: '~/.zshrc', pathKind: 'home_relative' },
  // 31-42: Git status / diff
  { id: 'pos-031', text: 'diff --git a/src/app.ts b/src/app.ts', expectedPath: 'a/src/app.ts', pathKind: 'git_diff', diffPrefix: 'a' },
  { id: 'pos-032', text: '+++ b/crates/nession-mcp/src/main.rs', expectedPath: 'b/crates/nession-mcp/src/main.rs', pathKind: 'git_diff', diffPrefix: 'b' },
  { id: 'pos-033', text: '--- a/web/src/App.tsx', expectedPath: 'a/web/src/App.tsx', pathKind: 'git_diff', diffPrefix: 'a' },
  { id: 'pos-034', text: 'modified:   web/src/product/terminal/reference/engine.ts', expectedPath: 'web/src/product/terminal/reference/engine.ts', pathKind: 'bare_relative' },
  { id: 'pos-035', text: 'renamed:    src/old.ts -> src/new.ts', expectedPath: 'src/new.ts', pathKind: 'bare_relative' },
  { id: 'pos-036', text: 'untracked:  crates/nession-mcp/', expectedPath: 'crates/nession-mcp', pathKind: 'bare_relative', isDirectoryHint: true },
  { id: 'pos-037', text: 'deleted:    docs/obsolete.md', expectedPath: 'docs/obsolete.md', pathKind: 'bare_relative' },
  { id: 'pos-038', text: 'a/src/deep/target.py', expectedPath: 'a/src/deep/target.py', pathKind: 'git_diff', diffPrefix: 'a' },
  { id: 'pos-039', text: 'b/src/deep/target.py', expectedPath: 'b/src/deep/target.py', pathKind: 'git_diff', diffPrefix: 'b' },
  { id: 'pos-040', text: 'branch origin/main', expectedPath: 'origin/main', pathKind: 'bare_relative', verificationGated: true },
  { id: 'pos-041', text: 'checkout feat/5828-file-linkify', expectedPath: 'feat/5828-file-linkify', pathKind: 'bare_relative', verificationGated: true },
  { id: 'pos-042', text: 'branch refs/heads/main', expectedPath: 'refs/heads/main', pathKind: 'bare_relative', verificationGated: true },
  // 43-54: Compiler / runtime trace grammars (cargo, tsc, vitest, pytest, python, msbuild)
  { id: 'pos-043', text: ' --> crates/nession-agent/src/main.rs:120:5', expectedPath: 'crates/nession-agent/src/main.rs', line: 120, column: 5 },
  { id: 'pos-044', text: '  File "/app/main.py", line 42', expectedPath: '/app/main.py', line: 42 },
  { id: 'pos-045', text: '  File "/Users/alice/my project/app.py", line 17, in run', expectedPath: '/Users/alice/my project/app.py', line: 17 },
  { id: 'pos-046', text: 'src/app.tsx(42,10): error TS2322', expectedPath: 'src/app.tsx', line: 42, column: 10 },
  { id: 'pos-047', text: 'src/app.ts(42): warning TS6133', expectedPath: 'src/app.ts', line: 42 },
  { id: 'pos-048', text: 'src/app.ts[15, 3]', expectedPath: 'src/app.ts', line: 15, column: 3 },
  { id: 'pos-049', text: 'docs/spec.md#L10-L20', expectedPath: 'docs/spec.md', line: 10 },
  { id: 'pos-050', text: 'docs/spec.md#L10C2-L20C8', expectedPath: 'docs/spec.md', line: 10, column: 2 },
  { id: 'pos-051', text: 'at render (web/src/App.tsx:101:12)', expectedPath: 'web/src/App.tsx', line: 101, column: 12 },
  { id: 'pos-052', text: 'FAIL  src/__tests__/unit/parser.test.ts:55:7', expectedPath: 'src/__tests__/unit/parser.test.ts', line: 55, column: 7 },
  { id: 'pos-053', text: 'src/tool.rs:42:10-45:2', expectedPath: 'src/tool.rs', line: 42, column: 10 },
  { id: 'pos-054', text: 'src/index.ts, line 42, col 10', expectedPath: 'src/index.ts', line: 42, column: 10 },
  // 55-66: Quoted, flag-attached, space-fallback, special route dirs
  { id: 'pos-055', text: 'open "docs/my notes.md" now', expectedPath: 'docs/my notes.md' },
  { id: 'pos-056', text: "cat 'src/hello world.ts':9:1", expectedPath: 'src/hello world.ts', line: 9, column: 1 },
  { id: 'pos-057', text: 'see `web/src/App.tsx`', expectedPath: 'web/src/App.tsx' },
  { id: 'pos-058', text: '--config=config/app.yaml', expectedPath: 'config/app.yaml' },
  { id: 'pos-059', text: '-f=scripts/deploy.sh', expectedPath: 'scripts/deploy.sh' },
  { id: 'pos-060', text: 'CFG=/Users/admin/Library/Application Support/foo.json', expectedPath: '/Users/admin/Library/Application Support/foo.json', verificationGated: true },
  { id: 'pos-061', text: 'route app/[id]/page.tsx', expectedPath: 'app/[id]/page.tsx' },
  { id: 'pos-062', text: 'route (auth)/login.tsx', expectedPath: '(auth)/login.tsx' },
  { id: 'pos-063', text: 'edit node_modules/@xterm/xterm/index.d.ts', expectedPath: 'node_modules/@xterm/xterm/index.d.ts' },
  { id: 'pos-064', text: 'file c++/foo.cpp', expectedPath: 'c++/foo.cpp' },
  { id: 'pos-065', text: 'svelte src/+page.svelte', expectedPath: 'src/+page.svelte' },
  { id: 'pos-066', text: '[guide](docs/architecture/web.md)', expectedPath: 'docs/architecture/web.md' },
  // 67-76: CJK, TUI box borders, bullets, bare well-known files, ambiguous bare files
  { id: 'pos-067', text: '查看src/app.ts，确认修改', expectedPath: 'src/app.ts' },
  { id: 'pos-068', text: '查看src/app.ts确认', expectedPath: 'src/app.ts' },
  { id: 'pos-069', text: '│src/app.ts│', expectedPath: 'src/app.ts' },
  { id: 'pos-070', text: '• docs/设计方案.md', expectedPath: 'docs/设计方案.md' },
  { id: 'pos-071', text: '● crates/nession-mcp/', expectedPath: 'crates/nession-mcp', isDirectoryHint: true },
  { id: 'pos-072', text: 'Read Makefile and Cargo.toml', expectedPath: 'Makefile', pathKind: 'bare_filename', confidence: 'high' },
  { id: 'pos-073', text: 'Edit CLAUDE.md', expectedPath: 'CLAUDE.md', pathKind: 'bare_filename', confidence: 'high' },
  { id: 'pos-074', text: 'Check AGENTS.md', expectedPath: 'AGENTS.md', pathKind: 'bare_filename', confidence: 'high' },
  { id: 'pos-075', text: 'config .mcp.json', expectedPath: '.mcp.json', pathKind: 'bare_filename', confidence: 'high' },
  { id: 'pos-076', text: 'open target.py:7:3', expectedPath: 'target.py', line: 7, column: 3, pathKind: 'bare_filename', confidence: 'high' },
  { id: 'pos-077', text: 'ls package.json', expectedPath: 'package.json', pathKind: 'bare_filename', confidence: 'high' },
  { id: 'pos-078', text: 'edit notes.md', expectedPath: 'notes.md', pathKind: 'bare_filename', confidence: 'ambiguous' },
  { id: 'pos-079', text: 'tree web/packages/file-linkify/', expectedPath: 'web/packages/file-linkify', isDirectoryHint: true },
  { id: 'pos-080', text: 'Updated src/app.ts.', expectedPath: 'src/app.ts' },
];

const NEGATIVE_CORPUS: readonly NegativeCase[] = [
  { id: 'neg-001', text: '2026/12/31' },
  { id: 'neg-002', text: '2026-12-31' },
  { id: 'neg-003', text: 'ratio 3/4 and 100/200' },
  { id: 'neg-004', text: 'v1.0.0-alpha.beta' },
  { id: 'neg-005', text: 'v1.2.3-rc1' },
  { id: 'neg-006', text: 'version 1.2.3' },
  { id: 'neg-007', text: '127.0.0.1' },
  { id: 'neg-008', text: '192.168.1.10' },
  { id: 'neg-009', text: 'Content-Type: text/plain' },
  { id: 'neg-010', text: 'application/json' },
  { id: 'neg-011', text: 'application/octet-stream' },
  { id: 'neg-012', text: 'image/png' },
  { id: 'neg-013', text: 'HTTP/1.1 HTTP/2 HTTP/3' },
  { id: 'neg-014', text: 'yes/no and/or true/false on/off' },
  { id: 'neg-015', text: 'ui/ux ci/cd read/write tcp/ip' },
  { id: 'neg-016', text: 'console.log process.env window.open' },
  { id: 'neg-017', text: 'this.store std.io std.fs os.path' },
  { id: 'neg-018', text: 'github.com crates.io example.org' },
  { id: 'neg-019', text: '...done ..foo .filter .map .length' },
  { id: 'neg-020', text: 'javascript:alert(1)' },
  { id: 'neg-021', text: 'data:text/html,<script>x</script>' },
  { id: 'neg-022', text: 'vbscript:msgbox(1)' },
  { id: 'neg-023', text: 'ftp://files.example.com/a.tar.gz' },
  { id: 'neg-024', text: '//protocol-relative/path' },
  { id: 'neg-025', text: 'foo.unknownextxyz' },
  { id: 'neg-026', text: 'https://docs.example.org/guide' },
  { id: 'neg-027', text: 'file:///tmp/bad%00name.ts' },
  { id: 'neg-028', text: 'file:///tmp/%ZZ.ts' },
  { id: 'neg-029', text: 'file://localhost' },
  { id: 'neg-030', text: '────────────────────────────' },
];

describe('@nession/file-linkify golden corpus (#5828 SC-01)', () => {
  it('contains >= 100 real-world positive and negative samples', () => {
    expect(POSITIVE_CORPUS.length + NEGATIVE_CORPUS.length).toBeGreaterThanOrEqual(100);
  });

  it('matches every positive sample with expected path, kind, location, and gating metadata', () => {
    for (const tc of POSITIVE_CORPUS) {
      const results = matchFileLinks(tc.text);
      const found = results.find((m) => m.normalizedPath === tc.expectedPath);
      expect(found, `${tc.id}: ${tc.text} -> ${JSON.stringify(results)}`).toBeDefined();
      if (tc.pathKind !== undefined) {
        expect(found!.pathKind, tc.id).toBe(tc.pathKind);
      }
      if (tc.isDirectoryHint !== undefined) {
        expect(found!.isDirectoryHint, tc.id).toBe(tc.isDirectoryHint);
      }
      if (tc.line !== undefined) {
        expect(found!.location?.line, tc.id).toBe(tc.line);
      }
      if (tc.column !== undefined) {
        expect(found!.location?.column, tc.id).toBe(tc.column);
      }
      if (tc.confidence !== undefined) {
        expect(found!.confidence, tc.id).toBe(tc.confidence);
      }
      if (tc.sourceKind !== undefined) {
        expect(found!.sourceKind, tc.id).toBe(tc.sourceKind);
      }
      if (tc.diffPrefix !== undefined) {
        expect(found!.diffPrefix, tc.id).toBe(tc.diffPrefix);
      }
      if (tc.verificationGated !== undefined) {
        expect(found!.verificationGated, tc.id).toBe(tc.verificationGated);
      }
    }
  });

  it('rejects every negative noise sample', () => {
    for (const tc of NEGATIVE_CORPUS) {
      const results = matchFileLinks(tc.text);
      expect(results, `${tc.id}: ${tc.text}`).toEqual([]);
    }
  });

  it('marks /api, /v2, /mcp, /ws absolute tokens as verification-gated (never auto-confirmed)', () => {
    for (const token of ['/api/v1/sessions', '/v2/manifests', '/mcp', '/ws']) {
      const matches = matchFileLinks(`request ${token}`);
      expect(matches.length, token).toBeGreaterThanOrEqual(1);
      expect(matches[0]!.verificationGated, token).toBe(true);
      expect(matches[0]!.confidence, token).not.toBe('explicit');
    }
  });

  it('supports pluggable registerRule / unregisterRule / addExtension / removeExtension', () => {
    const linkifier = createFileLinkifier();
    expect(linkifier.match('open notes.customext')).toEqual([]);
    linkifier.addExtension('.customext');
    expect(linkifier.match('open notes.customext')).toHaveLength(1);
    linkifier.removeExtension('customext');
    expect(linkifier.match('open notes.customext')).toEqual([]);

    linkifier.registerRule({
      name: 'widget',
      priority: 250,
      extract: (text) => {
        const idx = text.indexOf('widget://foo');
        if (idx < 0) {
          return [];
        }
        return [{
          raw: 'widget://foo',
          rawPath: '/virtual/foo.widget',
          normalizedPath: '/virtual/foo.widget',
          start: idx,
          end: idx + 'widget://foo'.length,
          pathKind: 'absolute_posix',
          isAbsolute: true,
          isHomePath: false,
          isDirectoryHint: false,
          confidence: 'explicit',
          sourceKind: 'path',
          verificationGated: false,
        }];
      },
    });
    expect(linkifier.match('click widget://foo')[0]?.normalizedPath).toBe('/virtual/foo.widget');
    linkifier.unregisterRule('widget');
    expect(linkifier.match('click widget://foo')).toEqual([]);
  });

  it('computes accurate display column widths for ASCII, CJK, combining marks, and emoji', () => {
    expect(displayWidthOf('abc')).toBe(3);
    expect(displayWidthOf('中文')).toBe(4);
    expect(displayWidthOf('a中b')).toBe(4);
    expect(displayWidthOf('e\u0301')).toBe(1);
    expect(displayWidthOf('🚀')).toBe(2);
  });

  it('enforces zero React, DOM, xterm, or web/src imports in package source', () => {
    const entries = Object.entries(PACKAGE_SOURCES);
    expect(entries.length).toBeGreaterThanOrEqual(6);
    for (const [file, content] of entries) {
      expect(content, file).not.toMatch(/from\s+['"](?:react|react-dom|@xterm|@\/)/);
      // Strip single/double-quoted string literals so noise-list entries like 'window'/'document' do not false-fail.
      const withoutStrings = content.replace(/'(?:\\.|[^'\\])*'|"(?:\\.|[^"\\])*"/g, "''");
      expect(withoutStrings, file).not.toMatch(/\b(?:window|document|HTMLElement|DOMRect)\b/);
    }
  });
});
