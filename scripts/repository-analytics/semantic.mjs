import { posix } from 'node:path';
import { PARSER_VERSIONS } from './tree-parser.mjs';
import { detectSignals } from './inventory.mjs';
import { LINE_MAP_VERSION, PURPOSE_STATE, decodeLines, encodeLineByte, linePurpose } from './line-map.mjs';

export const SEMANTIC_VERSION = 'semantic-preview-v2';
export const SEMANTIC_IDENTITY = Object.freeze({ ...PARSER_VERSIONS, semantic: SEMANTIC_VERSION, line_map: LINE_MAP_VERSION });
const LANGUAGES = Object.freeze({ '.rs': 'Rust', '.ts': 'TypeScript', '.tsx': 'TSX', '.js': 'JavaScript', '.jsx': 'JSX', '.mjs': 'JavaScript', '.cjs': 'JavaScript', '.sh': 'Shell', '.py': 'Python', '.sql': 'SQL', '.css': 'CSS', '.scss': 'SCSS', '.html': 'HTML', '.json': 'JSON', '.yaml': 'YAML', '.yml': 'YAML', '.toml': 'TOML', '.md': 'Markdown', '.mdx': 'MDX' });
const CONFIG = new Set(['JSON', 'YAML', 'TOML']);
const DOC = new Set(['Markdown', 'MDX']);

// Path classification consumes persisted header signals, never source text.
// This is what lets a warm fact cache classify every path without a read.
export function classifyPathSignals(path, signals = {}) {
  if (path === null) return { language: 'unknown', content_kind: 'unknown', purpose: 'unclassified', module: 'unknown', origin: 'unknown', tags: [], rule: 'unknown-path' };
  const name = posix.basename(path), ext = posix.extname(path).toLowerCase();
  const parts = path.split('/');
  const language = Object.hasOwn(LANGUAGES, ext) ? LANGUAGES[ext] : /^Dockerfile(?:\.|$)/.test(name) ? 'Dockerfile' : signals.shebang_language ?? 'unknown';
  const content_kind = DOC.has(language) ? 'documentation' : CONFIG.has(language) || language === 'Dockerfile' || /(?:^|\.)lock$/.test(name) ? 'configuration' : language === 'unknown' ? 'unknown' : 'source';
  const module = parts[0] === 'crates' && parts.length > 2 ? parts.slice(0, 2).join('/') : parts.length > 1 ? parts[0] : 'root';
  const origin = parts.some(p => ['vendor', 'third_party', 'node_modules'].includes(p)) ? 'vendor' : parts.includes('generated') || /^(?:Cargo\.lock|package-lock\.json|pnpm-lock\.yaml|yarn\.lock)$/.test(name) || signals.generated_marker ? 'generated' : 'authored';
  let purpose = 'unclassified', rule = 'no-match';
  const tags = [];
  const set = (p, r) => { purpose = p; rule = r; };
  if (parts[0] === 'skills' || parts[0] === '.agents' || path.startsWith('.claude/skills/')) set('skills', 'skill-path');
  else if (content_kind === 'documentation' || parts[0] === 'docs') set('knowledge', 'documentation');
  else if (/(?:^|\/)(?:tests?|__tests__|fixtures|__snapshots__)(?:\/|$)/.test(path) || /(?:\.(?:test|spec|selftest)\.|[-_]selftest\.)/.test(name) || parts[0] === 'e2e') {
    set('test', 'test-path');
    if (parts[0] === 'gates' || /selftest/.test(name)) tags.push('gate_selftest');
    else if (parts.includes('fixtures') || parts.includes('__snapshots__')) tags.push('fixture');
    else if (parts[0] === 'e2e') tags.push('e2e');
    else if (parts[0] === 'crates' && parts.includes('tests')) tags.push('integration');
    else tags.push('test_subtype_unknown');
  } else if (parts[0] === 'gates' || path.startsWith('scripts/ci/')) set('gate', 'gate-path');
  else if (path.startsWith('.github/workflows/') || path.startsWith('.github/actions/')) set('ci_cd', 'workflow-path');
  else if (parts[0] === 'deploy' || /^Dockerfile(?:\.|$)/.test(name) || /^scripts\/(?:deploy(?:ment)?-|gitops-)/.test(path)) set('deployment', 'deployment-path');
  else if (parts[0] === 'automation' || /^scripts\/(?:acceptance-|agent-|issue-|staging-convergence-|task-)/.test(path)) set('automation', 'automation-path');
  else if (parts[0] === 'pages') set('pages', 'pages-path');
  else if (content_kind === 'configuration') set('configuration', 'configuration-kind');
  else if (/^(?:crates\/[^/]+\/src\/|web\/src\/)/.test(path) && content_kind === 'source') set('product', 'product-source-path');
  else if (path.startsWith('scripts/repository-analytics/') || /^scripts\/(?:generate-repo-metrics|collect-repo-health)\.mjs$/.test(path)) set('tooling', 'repository-metrics-tooling');
  return { language, content_kind, purpose, module, origin, tags, rule };
}

export function classifyPath(path, text = '') {
  return classifyPathSignals(path, detectSignals(text));
}

function checkedRanges(ranges, length) {
  let end = 0;
  return [...ranges].sort((a, b) => a.start - b.start || a.end - b.end).map(r => {
    if (!Number.isSafeInteger(r.start) || !Number.isSafeInteger(r.end) || r.start < end || r.end <= r.start || r.end > length) throw Error('invalid or overlapping parser range');
    end = r.end;
    return r;
  });
}

// ECMAScript WhiteSpace + LineTerminator, matching String.prototype.trim().
function whitespaceCode(code) {
  return code === 9 || code === 10 || code === 11 || code === 12 || code === 13 || code === 32 ||
    code === 0xa0 || code === 0x1680 || (code >= 0x2000 && code <= 0x200a) ||
    code === 0x2028 || code === 0x2029 || code === 0x202f || code === 0x205f ||
    code === 0x3000 || code === 0xfeff;
}

function hasNonWhitespace(text, start, end) {
  for (let i = start; i < end; i++) if (!whitespaceCode(text.charCodeAt(i))) return true;
  return false;
}

function physicalLineCount(text) {
  if (text === '') return 0;
  let count = 0;
  for (let i = 0; i < text.length; i++) if (text.charCodeAt(i) === 10) count++;
  return text.endsWith('\n') ? count : count + 1;
}

// Canonical line partitioner. It returns one compact byte per physical line,
// never a per-line object; aggregation and flow consume the bytes directly.
// The map is path-independent: purpose state is retained for every file and
// only product classifications consult it.
export function partitionLineMap(text, parsed = null) {
  const comments = checkedRanges(parsed?.comments ?? [], text.length);
  const tests = checkedRanges(parsed?.tests ?? [], text.length);
  const length = physicalLineCount(text);
  const map = Buffer.allocUnsafe(length);
  let start = 0, ci = 0, ti = 0, line = 0;
  while (line < length) {
    const newline = text.indexOf('\n', start);
    const end = newline === -1 ? text.length : newline;
    while (ci < comments.length && comments[ci].end <= start) ci++;
    while (ti < tests.length && tests[ti].end <= start) ti++;
    const blank = !hasNonWhitespace(text, start, end);
    let outsideNonWhitespace = false, inComment = false, cursor = start;
    for (let i = ci; i < comments.length && comments[i].start < end; i++) {
      const a = Math.max(start, comments[i].start), b = Math.min(end, comments[i].end);
      if (hasNonWhitespace(text, cursor, a)) outsideNonWhitespace = true;
      if (hasNonWhitespace(text, a, b)) inComment = true;
      if (b > cursor) cursor = b;
    }
    if (hasNonWhitespace(text, cursor, end)) outsideNonWhitespace = true;
    let testedNonWhitespace = false, untestedNonWhitespace = false;
    cursor = start;
    for (let i = ti; i < tests.length && tests[i].start < end; i++) {
      const a = Math.max(start, tests[i].start), b = Math.min(end, tests[i].end);
      if (hasNonWhitespace(text, cursor, a)) untestedNonWhitespace = true;
      if (hasNonWhitespace(text, a, b)) testedNonWhitespace = true;
      if (b > cursor) cursor = b;
    }
    if (hasNonWhitespace(text, cursor, end)) untestedNonWhitespace = true;
    const kind = blank ? 'blank' : !parsed || parsed.error ? 'unknown'
      : outsideNonWhitespace ? 'code' : inComment ? 'comment_only' : 'unknown';
    let purposeState = PURPOSE_STATE.product;
    if (!parsed || parsed.error) purposeState = PURPOSE_STATE.unclassified;
    else if (testedNonWhitespace && untestedNonWhitespace) purposeState = PURPOSE_STATE.unclassified;
    else if (testedNonWhitespace) purposeState = PURPOSE_STATE.test;
    else if (blank && tests[ti] && tests[ti].start <= start && tests[ti].end > start) purposeState = PURPOSE_STATE.test;
    else if (parsed.purposeSupported === false) purposeState = PURPOSE_STATE.unclassified;
    map[line++] = encodeLineByte({ kind, inline_comment: kind === 'code' && inComment, purposeState });
    if (newline === -1) break;
    start = newline + 1;
  }
  return map;
}

export function summarizeLines(lines) {
  const counts = { physical: lines.length, code: 0, comment_only: 0, blank: 0, unknown: 0, inline_comment: 0 };
  for (const line of lines) {
    if (!['code', 'comment_only', 'blank', 'unknown'].includes(line.kind)) throw Error('invalid line kind');
    counts[line.kind]++;
    if (line.inline_comment) counts.inline_comment++;
  }
  return counts;
}

// Debug/test projection of partitionLineMap. Production consumers use the
// compact bytes; this wrapper keeps fixture assertions readable.
export function partitionLines(text, classification, parsed = null) {
  const map = partitionLineMap(text, parsed);
  return decodeLines(map).map((line, index) => ({
    line: index + 1,
    kind: line.kind,
    purpose: linePurpose(classification, map[index]),
    inline_comment: line.inline_comment,
  }));
}

export function summarizeSemantic(files) {
  const groups = new Map();
  const total = { physical: 0, code: 0, comment_only: 0, blank: 0, unknown: 0, inline_comment: 0 };
  const diagnostics = { parser_unavailable: 0, parse_error: 0, unclassified_lines: 0 };
  for (const file of files) {
    if (file.status === 'parser_unavailable') diagnostics.parser_unavailable++;
    if (file.status === 'parse_error') diagnostics.parse_error++;
    for (const line of file.lines) {
      if (line.purpose === 'unclassified') diagnostics.unclassified_lines++;
      const key = JSON.stringify([file.classification.language, file.classification.content_kind, file.classification.origin, file.classification.module, line.purpose]);
      if (!groups.has(key)) groups.set(key, { language: file.classification.language, content_kind: file.classification.content_kind, origin: file.classification.origin, module: file.classification.module, purpose: line.purpose, physical: 0, code: 0, comment_only: 0, blank: 0, unknown: 0, inline_comment: 0 });
      for (const bucket of [total, groups.get(key)]) {
        bucket.physical++; bucket[line.kind]++;
        if (line.inline_comment) bucket.inline_comment++;
      }
    }
  }
  return { total, groups: [...groups.entries()].sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0).map(([, v]) => v), diagnostics };
}
