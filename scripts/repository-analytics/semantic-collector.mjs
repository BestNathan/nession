import { visitTextBlobs } from './inventory.mjs';
import { classifyPath, partitionLines, summarizeSemantic, SEMANTIC_VERSION } from './semantic.mjs';

const LINE_KEYS = ['physical', 'code', 'comment_only', 'blank', 'unknown', 'inline_comment'];
const GROUP_KEYS = ['language', 'content_kind', 'origin', 'module', 'purpose'];
const CACHE_LIMIT = 16384;
const order = (a, b) => a < b ? -1 : a > b ? 1 : 0;
const groupKey = value => JSON.stringify(GROUP_KEYS.map(k => value[k]));
const add = (a, b, keys) => { for (const k of keys) a[k] += b[k]; };

export function collectSemantic(cwd, inventory, parse, cache = new Map()) {
  const groups = new Map(), fileGroups = new Map();
  const total = Object.fromEntries(LINE_KEYS.map(k => [k, 0]));
  const diagnostics = { parser_unavailable: 0, parse_error: 0, unclassified_lines: 0 };
  visitTextBlobs(cwd, inventory.files, (file, text) => {
    const key = JSON.stringify([SEMANTIC_VERSION, file.oid, file.path_base64]);
    let fact = cache.get(key);
    if (!fact) {
      const classification = classifyPath(file.path, text);
      const parsed = parse(classification.language, text);
      const status = !parsed ? 'parser_unavailable' : parsed.error ? 'parse_error' : 'parsed';
      const lines = partitionLines(text, classification, parsed);
      const summary = summarizeSemantic([{ classification, lines, status }]);
      fact = { classification, summary };
      if (cache.size >= CACHE_LIMIT) cache.delete(cache.keys().next().value);
      cache.set(key, fact);
    }
    const { classification, summary } = fact;
    if (summary.total.physical !== file.lines.physical || summary.total.blank !== file.lines.blank) throw Error('semantic line counts do not reconcile with Git inventory');
    add(total, summary.total, LINE_KEYS);
    add(diagnostics, summary.diagnostics, Object.keys(diagnostics));
    const fk = groupKey(classification);
    if (!fileGroups.has(fk)) fileGroups.set(fk, { ...Object.fromEntries(GROUP_KEYS.map(k => [k, classification[k]])), text_files: 0 });
    fileGroups.get(fk).text_files++;
    for (const group of summary.groups) {
      const gk = groupKey(group);
      if (!groups.has(gk)) groups.set(gk, { ...Object.fromEntries(GROUP_KEYS.map(k => [k, group[k]])), ...Object.fromEntries(LINE_KEYS.map(k => [k, 0])) });
      add(groups.get(gk), group, LINE_KEYS);
    }
  });
  if (total.physical !== inventory.totals.physical_lines || total.blank !== inventory.totals.blank_lines || total.physical !== total.code + total.comment_only + total.blank + total.unknown || [...fileGroups.values()].reduce((n, g) => n + g.text_files, 0) !== inventory.totals.by_kind.text) throw Error('semantic aggregate does not reconcile with inventory');
  const sorted = map => [...map.entries()].sort(([a], [b]) => order(a, b)).map(([, v]) => v);
  return { version: SEMANTIC_VERSION, total, groups: sorted(groups), file_groups: sorted(fileGroups), diagnostics };
}
