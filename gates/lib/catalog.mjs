import {
  closeSync, constants, fstatSync, lstatSync, openSync, readdirSync, readFileSync,
} from 'node:fs';
import { basename, dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const ID = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;
export const capabilities = Object.freeze([
  'actionlint', 'analytics-deps', 'analytics-tools', 'bash', 'browser', 'cargo', 'cargo-llvm-cov', 'clippy', 'curl',
  'e2e-deps', 'git', 'jq', 'linux', 'native-chrome-linux', 'native-macos', 'node', 'npm', 'pnpm', 'python3', 'rustfmt', 'tmux', 'web-deps',
]);

const sharedInputs = [
  'gates/catalog', 'gates/impact', 'gates/lib/catalog.mjs', 'gates/lib/common.sh',
  'gates/lib/impact.mjs', 'gates/lib/hook-impact.mjs',
  'gates/lib/scope.mjs', 'gates/lib/scope-rust.mjs', 'gates/lib/scope-web.mjs', 'gates/lib/scope-e2e.mjs',
  'gates/route', 'gates/run', 'gates/run-staged-index',
  'scripts/ci/quality-impact.mjs', 'scripts/ci/quality-execution.mjs', 'scripts/ci/quality-lightweight.sh', 'scripts/ci/quality-plan.mjs','scripts/ci/quality-plan-outputs.mjs', 'scripts/ci/quality-scope.mjs', 'scripts/ci/quality-producers.mjs', 'scripts/ci/quality-atomic-receipts.mjs',
];

const MEMORY_POLICY_TREE = Symbol.for('nession.gate.memoryPolicyTree');
const utf8Decoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });

export function isMemoryPolicyTree(value) {
  return Boolean(value && typeof value === 'object' && value[MEMORY_POLICY_TREE] === true);
}

export function createMemoryPolicyTree({ checks, suites }) {
  if (!(checks instanceof Map) || !(suites instanceof Map)) {
    throw new Error('memory policy tree requires checks and suites Maps');
  }
  return Object.freeze({
    [MEMORY_POLICY_TREE]: true,
    checks,
    suites,
  });
}

function decodePolicyBuffer(body, filename) {
  const bytes = typeof body === 'string' ? Buffer.byteLength(body, 'utf8') : body?.byteLength;
  if (typeof bytes !== 'number' || bytes > 1024 * 1024) {
    throw new Error(`invalid policy file: ${filename}`);
  }
  const source = typeof body === 'string' ? body : utf8Decoder.decode(body);
  if (source.includes('\0')) throw new Error(`NUL in policy file: ${filename}`);
  return source;
}

function requireId(id, kind) {
  if (typeof id !== 'string' || !ID.test(id)) throw new Error(`invalid ${kind}: ${JSON.stringify(id)}`);
}

// The caller supplies a private, immutable tree. Reject special files (including
// symlinked directories) before reading any candidate-controlled bytes.
function policyDirectory(root, kind) {
  const base = resolve(root);
  const gates = join(base, 'gates');
  const directory = join(gates, kind);
  for (const dir of [base, gates, directory]) {
    if (!lstatSync(dir).isDirectory()) throw new Error(`expected ordinary directory: ${dir}`);
  }
  return directory;
}

function policyText(path, executable = false) {
  if (!lstatSync(path).isFile()) throw new Error(`expected regular file: ${path}`);
  const fd = openSync(path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
  try {
    const stat = fstatSync(fd);
    if (!stat.isFile() || stat.size > 1024 * 1024) throw new Error(`invalid policy file: ${path}`);
    if (executable && !(stat.mode & 0o111)) throw new Error(`gate is not executable: ${basename(path, '.sh')}`);
    return decodePolicyBuffer(readFileSync(fd), path);
  } finally {
    closeSync(fd);
  }
}

export function parseSuite(source, name) {
  requireId(name, 'suite name');
  if (typeof source !== 'string' || source.includes('\0')) {
    throw new Error(`invalid suite content: ${name}`);
  }
  const ids = new Set();
  for (const line of source.split('\n')) {
    const id = line.split('#', 1)[0].trim();
    if (!id) continue;
    requireId(id, `gate id in ${name}`);
    ids.add(id);
  }
  if (!ids.size) throw new Error(`empty gate suite: ${name}`);
  return [...ids];
}

export function readSuite(root, name) {
  requireId(name, 'suite name');
  if (isMemoryPolicyTree(root)) {
    const entry = root.suites.get(name);
    if (!entry) throw new Error(`unknown gate suite: ${name}`);
    return parseSuite(decodePolicyBuffer(entry.body, entry.filename ?? `gates/suites/${name}.gates`), name);
  }
  const file = join(policyDirectory(root, 'suites'), `${name}.gates`);
  return parseSuite(policyText(file), name);
}

export function validatePattern(pattern) {
  // Globs use only *, ?, and whole-component **. Shell syntax and character
  // classes are deliberately outside the declaration grammar.
  if (typeof pattern !== 'string' || !/^[a-zA-Z0-9_.+@ /*?\t-]+$/u.test(pattern) ||
      pattern.split('/').some(part => !part || part === '.' || part === '..' ||
        (part !== '**' && part.includes('**')))) {
    throw new Error(`invalid gate input pattern: ${JSON.stringify(pattern)}`);
  }
}

// Match one component without compiling candidate patterns into regular
// expressions. '*' and '?' also match dots, tabs, and newlines.
function matchComponent(pattern, value) {
  if (!pattern.includes('*') && !pattern.includes('?')) return pattern === value;
  const chars = Array.from(value);
  let p = 0, v = 0, lastStar = -1, retry = 0;
  while (v < chars.length) {
    if (pattern[p] === '*') {
      lastStar = p++;
      retry = v;
    } else if (pattern[p] === '?' || pattern[p] === chars[v]) {
      p++;
      v++;
    } else if (lastStar >= 0) {
      p = lastStar + 1;
      v = ++retry;
    } else {
      return false;
    }
  }
  while (pattern[p] === '*') p++;
  return p === pattern.length;
}

export function matchesPattern(pattern, path) {
  if (!pattern.includes('*') && !pattern.includes('?')) return pattern === path;
  const parts = path.split('/');
  const segments = pattern.split('/');
  let positions = new Set([0]);
  for (const [index, segment] of segments.entries()) {
    const next = new Set();
    if (segment === '**') {
      // **/ may consume zero directories. A terminal /** matches descendants.
      const minimum = Math.min(...positions) + Number(index === segments.length - 1);
      for (let n = minimum; n <= parts.length; n++) next.add(n);
    } else {
      for (const n of positions) {
        if (n < parts.length && matchComponent(segment, parts[n])) next.add(n + 1);
      }
    }
    if (!next.size) return false;
    positions = next;
  }
  return positions.has(parts.length);
}

const fields = {
  GATE_ID: 'id', GATE_NAME: 'name', GATE_COMMAND: 'command', GATE_SUCCESS: 'success',
  GATE_FAILURE: 'failure', GATE_REPAIR: 'repair', GATE_OWNER: 'owner',
  GATE_MATCH_MODE: 'mode', GATE_INPUTS: 'inputs', GATE_REQUIRES: 'requires',
};
const quoted = /'(?:[^'\n]|'"'"')*'/y;

function literal(text, start) {
  quoted.lastIndex = start;
  const word = quoted.exec(text);
  if (!word) throw new Error('expected single-quoted literal');
  return [word[0].slice(1, -1).replaceAll(`'"'"'`, "'"), quoted.lastIndex];
}

function parseArray(text) {
  if (!text.startsWith('(') || !text.endsWith(')')) throw new Error('expected literal array');
  const end = text.length - 1;
  const separator = /[ \t\n]/;
  const values = [];
  let pos = 1;
  while (pos < end) {
    if (separator.test(text[pos])) { pos++; continue; }
    const [value, next] = literal(text, pos);
    if (next !== end && !separator.test(text[next])) throw new Error('invalid array separator');
    values.push(value);
    pos = next;
  }
  if (!values.length || new Set(values).size !== values.length) throw new Error('empty or duplicate array entries');
  return values;
}

export function parseGate(source, id) {
  // Only this literal header is policy. Require the actual standard prologue
  // so here-docs, functions, and conditional assignments cannot pose as data.
  const lines = source.split('\n');
  const body = lines.indexOf('gate_check() {');
  if (body < 0) throw new Error('missing gate_check definition');
  if (!lines.slice(body + 1).includes('gate_main "$@"')) throw new Error('missing Gate runtime entrypoint');
  const assignment = /^\s*(GATE_[A-Z_]+)(?:\[.*?\])?\+?=/;
  for (const line of lines.slice(body + 1)) {
    const name = assignment.exec(line)?.[1];
    if (name && Object.hasOwn(fields, name)) throw new Error(`duplicate ${name} outside Gate header`);
  }
  const header = lines.slice(0, body).filter(line => line.trim() && !/^\s*#/.test(line));
  const [options, location, library, ...declarations] = header;
  if (options !== 'set -euo pipefail' ||
      !['GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"',
        'GATE_DIR="$(cd "$(dirname "$0")" && pwd -P)"'].includes(location) ||
      !['source "${GATE_DIR}/../lib/common.sh"', 'source "$GATE_DIR/../lib/common.sh"'].includes(library)) {
    throw new Error('unsupported Gate prologue');
  }

  const gate = {};
  for (let i = 0; i < declarations.length; i++) {
    const match = /^(GATE_[A-Z_]+)=(.*)$/.exec(declarations[i]);
    if (!match || !Object.hasOwn(fields, match[1])) throw new Error('expected literal Gate declaration');
    const [, key, rhs] = match;
    const name = fields[key];
    if (Object.hasOwn(gate, name)) throw new Error(`duplicate ${key}`);
    if (name === 'inputs' || name === 'requires') {
      const items = [rhs];
      while (!items.at(-1).trimEnd().endsWith(')') && i + 1 < declarations.length) items.push(declarations[++i]);
      gate[name] = parseArray(items.join('\n').trimEnd());
    } else {
      const [value, end] = literal(rhs, 0);
      if (end !== rhs.length || !value.trim()) throw new Error(`invalid ${key}`);
      gate[name] = value;
    }
  }
  for (const [key, name] of Object.entries(fields)) {
    if (!Object.hasOwn(gate, name)) throw new Error(`missing ${key}`);
  }
  if (gate.id !== id) throw new Error(`gate id/path mismatch: ${id} != ${gate.id}`);
  if (!['strict', 'loose', 'always'].includes(gate.mode)) throw new Error(`invalid mode: ${gate.mode}`);
  gate.inputs.forEach(validatePattern);
  for (const capability of gate.requires) {
    if (!capabilities.includes(capability)) throw new Error(`unknown capability: ${capability}`);
  }
  gate.implicitInputs = [`gates/checks/${id}.sh`, ...sharedInputs].sort();
  return gate;
}

export function readCatalog(root) {
  if (isMemoryPolicyTree(root)) {
    const ids = [...root.checks.keys()].sort();
    if (!ids.length) throw new Error('gate catalog is empty');
    const gates = ids.map(id => {
      requireId(id, 'gate id');
      const entry = root.checks.get(id);
      if (!entry || entry.mode !== '100755') throw new Error(`gate is not executable: ${id}`);
      const source = decodePolicyBuffer(entry.body, entry.filename ?? `gates/checks/${id}.sh`);
      try {
        return parseGate(source, id);
      } catch (error) {
        throw new Error(`gate ${id}: ${error.message}`);
      }
    });
    return { schemaVersion: 1, gates };
  }
  const directory = policyDirectory(root, 'checks');
  const ids = readdirSync(directory).filter(file => file.endsWith('.sh')).map(file => file.slice(0, -3)).sort();
  if (!ids.length) throw new Error('gate catalog is empty');
  const gates = ids.map(id => {
    requireId(id, 'gate id');
    const source = policyText(join(directory, `${id}.sh`), true);
    try {
      return parseGate(source, id);
    } catch (error) {
      throw new Error(`gate ${id}: ${error.message}`);
    }
  });
  return { schemaVersion: 1, gates };
}

export function validateGateIds(root, ids) {
  if (!Array.isArray(ids) || !ids.length) throw new Error('no gates selected');
  const directory = policyDirectory(root, 'checks');
  const validated = [];
  for (const id of ids) {
    requireId(id, 'gate id');
    const file = join(directory, `${id}.sh`);
    if (!lstatSync(file, { throwIfNoEntry: false })) throw new Error(`unknown gate: ${id}`);
    const source = policyText(file, true);
    try {
      validated.push(parseGate(source, id));
    } catch (error) {
      throw new Error(`gate ${id}: ${error.message}`);
    }
  }
  return validated;
}

// A bounded registration check for ordinary on-disk source files named by
// strict adapters. Computed arguments and the invoked detector's transitive
// inputs still require owner audit. It never resolves or reads a link target.
function isRepositoryFile(root, relative) {
  let path = root;
  const parts = relative.split('/');
  if (parts.some(part => ['', '.', '..'].includes(part))) return false;
  for (let i = 0; i < parts.length; i++) {
    path = join(path, parts[i]);
    const stat = lstatSync(path, { throwIfNoEntry: false });
    if (!stat || stat.isSymbolicLink()) return false;
    if (i + 1 === parts.length) return stat.isFile();
    if (!stat.isDirectory()) return false;
  }
  return false;
}

export function checkRegisteredInputs(root, catalog) {
  const directory = policyDirectory(root, 'checks');
  for (const gate of catalog.gates) {
    if (gate.mode !== 'strict') continue;
    const source = policyText(join(directory, `${gate.id}.sh`), true);
    const body = source.slice(source.indexOf('gate_check() {'));
    const commands = /\b(?:gate_require_path|gate_run_invariant|node|bash|python3|source)\s+(?:--test\s+)?['"]?(?:\.\/)?([.a-zA-Z0-9_@+-]+(?:\/[.a-zA-Z0-9_@+-]+)+)(?=[\s'";&|)]|$)/g;
    for (const [, path] of body.matchAll(commands)) {
      if (isRepositoryFile(root, path) &&
          ![...gate.inputs, ...gate.implicitInputs].some(pattern => matchesPattern(pattern, path))) {
        throw new Error(`strict gate ${gate.id} lacks registered adapter input: ${path}`);
      }
    }
  }
}

function main(args) {
  const root = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
  if (args.length >= 2 && args[0] === '--validate-ids') {
    validateGateIds(root, args.slice(1));
    return;
  }
  const catalog = readCatalog(root);
  if (args.length === 1 && args[0] === '--json') {
    console.log(JSON.stringify(catalog));
  } else if (args.length === 2 && args[0] === '--describe') {
    const gate = catalog.gates.find(({ id }) => id === args[1]);
    if (!gate) throw new Error(`unknown gate: ${args[1]}`);
    console.log(JSON.stringify({ schemaVersion: catalog.schemaVersion, ...gate }));
  } else if (args.length === 1 && args[0] === '--validate') {
    checkRegisteredInputs(root, catalog);
    const ids = new Set(catalog.gates.map(({ id }) => id));
    const suites = readdirSync(policyDirectory(root, 'suites')).filter(file => file.endsWith('.gates'));
    for (const file of suites) {
      const suite = file.slice(0, -6);
      for (const id of readSuite(root, suite)) {
        if (!ids.has(id)) throw new Error(`suite ${suite} references unknown gate: ${id}`);
      }
    }
    console.log(`✓ gate catalog: ${ids.size} gates, ${suites.length} suites`);
  } else {
    throw new Error('usage: ./gates/catalog --json');
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try { main(process.argv.slice(2)); }
  catch (error) { console.error(`[ERROR] ${error.message}`); process.exitCode = 2; }
}
