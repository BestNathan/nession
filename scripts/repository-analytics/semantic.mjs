import { posix } from 'node:path';

export const SEMANTIC_VERSION = 'semantic-preview-v1';
const LANGUAGES = Object.freeze({ '.rs': 'Rust', '.ts': 'TypeScript', '.tsx': 'TSX', '.js': 'JavaScript', '.jsx': 'JSX', '.mjs': 'JavaScript', '.cjs': 'JavaScript', '.sh': 'Shell', '.py': 'Python', '.sql': 'SQL', '.css': 'CSS', '.scss': 'SCSS', '.html': 'HTML', '.json': 'JSON', '.yaml': 'YAML', '.yml': 'YAML', '.toml': 'TOML', '.md': 'Markdown', '.mdx': 'MDX' });
const CONFIG = new Set(['JSON', 'YAML', 'TOML']);
const DOC = new Set(['Markdown', 'MDX']);

export function classifyPath(path, text = '') {
  if (path === null) return { language: 'unknown', content_kind: 'unknown', purpose: 'unclassified', module: 'unknown', origin: 'unknown', tags: [], rule: 'unknown-path' };
  const name = posix.basename(path), ext = posix.extname(path).toLowerCase();
  const parts = path.split('/');
  const language = Object.hasOwn(LANGUAGES, ext) ? LANGUAGES[ext] : /^Dockerfile(?:\.|$)/.test(name) ? 'Dockerfile' : /^#![^\n]*\b(?:bash|sh|zsh)\b/.test(text) ? 'Shell' : /^#![^\n]*\bpython[\d.]*\b/.test(text) ? 'Python' : 'unknown';
  const content_kind = DOC.has(language) ? 'documentation' : CONFIG.has(language) || language === 'Dockerfile' || /(?:^|\.)lock$/.test(name) ? 'configuration' : language === 'unknown' ? 'unknown' : 'source';
  const module = parts[0] === 'crates' && parts.length > 2 ? parts.slice(0, 2).join('/') : parts.length > 1 ? parts[0] : 'root';
  const origin = parts.some(p => ['vendor', 'third_party', 'node_modules'].includes(p)) ? 'vendor' : parts.includes('generated') || /^(?:Cargo\.lock|package-lock\.json|pnpm-lock\.yaml|yarn\.lock)$/.test(name) || /^\s*(?:\/\/|#|\/\*)[^\n]*\b(?:automatically generated|do not edit|@generated)\b/i.test(text.slice(0, 4096)) ? 'generated' : 'authored';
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

function checkedRanges(ranges, length) {
  let end = 0;
  return [...ranges].sort((a, b) => a.start - b.start || a.end - b.end).map(r => {
    if (!Number.isSafeInteger(r.start) || !Number.isSafeInteger(r.end) || r.start < end || r.end <= r.start || r.end > length) throw Error('invalid or overlapping parser range');
    end = r.end;
    return r;
  });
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

// Ranges use JS UTF-16 code-unit offsets and half-open ends. Blank physical
// lines take precedence even inside a multiline comment or literal.
export function partitionLines(text, classification, parsed = null) {
  const physical = text === '' ? [] : text.split('\n');
  if (text.endsWith('\n')) physical.pop();
  const comments = checkedRanges(parsed?.comments ?? [], text.length);
  const tests = checkedRanges(parsed?.tests ?? [], text.length);
  let start = 0, ci = 0, ti = 0;
  return physical.map((line, index) => {
    const end = start + line.length;
    while (ci < comments.length && comments[ci].end <= start) ci++;
    while (ti < tests.length && tests[ti].end <= start) ti++;
    let cursor = start, outside = '', inComment = false;
    for (let i = ci; i < comments.length && comments[i].start < end; i++) {
      const a = Math.max(start, comments[i].start), b = Math.min(end, comments[i].end);
      outside += text.slice(cursor, a);
      inComment ||= text.slice(a, b).trim() !== '';
      cursor = b;
    }
    outside += text.slice(cursor, end);
    const blank = line.trim() === '';
    const kind = blank ? 'blank' : !parsed || parsed.error ? 'unknown' : outside.trim() !== '' ? 'code' : inComment ? 'comment_only' : 'unknown';
    let purpose = classification.purpose;
    if (purpose === 'product' && parsed && !parsed.error) {
      let next = start, untested = '', tested = '';
      for (let i = ti; i < tests.length && tests[i].start < end; i++) {
        const a = Math.max(start, tests[i].start), b = Math.min(end, tests[i].end);
        untested += text.slice(next, a); tested += text.slice(a, b); next = b;
      }
      untested += text.slice(next, end);
      if (tested.trim()) purpose = untested.trim() ? 'unclassified' : 'test';
      else if (blank && tests[ti]?.start <= start && tests[ti]?.end > start) purpose = 'test';
      else if (parsed.purposeSupported === false) purpose = 'unclassified';
    } else if (purpose === 'product' && (!parsed || parsed.error)) purpose = 'unclassified';
    const result = { line: index + 1, kind, purpose, inline_comment: kind === 'code' && inComment };
    start = end + 1;
    return result;
  });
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
