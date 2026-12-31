// Static reverse-import graph scoper for Web test/lint/coverage Gates (#5777 M2/M4).
//
// Invariants:
// - One owner for Web in-Gate scoping: computes affected unit tests, integration
//   tests, ESLint files, and W-A dynamic `coverage.include` non-test source files.
// - Strips JS/TS/CSS comments while preserving string/template literals so
//   commented `import(...)` documentation does not trigger false fallbacks.
// - Fails closed to `mode: "full"` on global config/build/test-runner changes,
//   deleted non-test sources, unresolved local/alias imports, or dynamic
//   non-static `import(expr)` / `import.meta.glob(...)` in the affected closure.
// - Cross-language trigger: `crates/nession-protocol/src/contracts/**` seeds
//   all files under `web/src/generated/**`.
import fs from 'node:fs';
import path from 'node:path';
import { matchesPattern } from './catalog.mjs';

export const WEB_GLOBAL_FULL_PATTERNS = Object.freeze([
  'web/package.json',
  'web/package-lock.json',
  'web/pnpm-lock.yaml',
  'web/.npmrc',
  'package.json',
  'pnpm-lock.yaml',
  'pnpm-workspace.yaml',
  '.pnpmfile.cjs',
  '.npmrc',
  'web/tsconfig*.json',
  'web/vite.config.*',
  'web/.env*',
  'web/index.html',
  'web/postcss.config.*',
  'web/tailwind.config.*',
  'web/src/test/**',
  'web/packages/**',
  'web/public/**',
  'design/generated/**',
  'scripts/filtered-web-test.sh',
  'gates/lib/scope-web.mjs',
  'gates/checks/web-test-unit.sh',
  'gates/checks/web-test-integration.sh',
  'gates/checks/web-coverage.sh',
]);

export const WEB_ESLINT_FULL_PATTERNS = Object.freeze([
  'web/eslint.config.*',
  'web/eslint-plugin-nession/**',
  'design/scripts/**',
  'design/contracts/visual-token-debt.json',
  'gates/checks/web-eslint.sh',
]);

const DEFAULT_ALIASES = Object.freeze({
  '@/': 'web/src/',
  '@app/': 'web/src/app/',
  '@features/': 'web/src/features/',
  '@core/': 'web/src/core/',
  '@shared/': 'web/src/shared/',
});

const SOURCE_EXTENSIONS = new Set(['.ts', '.tsx', '.js', '.jsx', '.css', '.json']);
const ESLINT_EXTENSIONS = new Set(['.js', '.mjs', '.cjs', '.jsx', '.ts', '.tsx']);
const RESOLVE_EXTENSIONS = ['.ts', '.tsx', '.js', '.jsx', '.json', '.css'];
const INDEX_FILES = ['/index.ts', '/index.tsx', '/index.js', '/index.jsx'];
const PROTOCOL_CONTRACT_PREFIX = 'crates/nession-protocol/src/contracts/';
const WEB_GENERATED_PREFIX = 'web/src/generated/';

function toPosix(rel) {
  return rel.split(path.sep).join('/');
}

function isUnderWebSrc(file) {
  return file.startsWith('web/src/');
}

function isUnitTest(file) {
  return /^web\/src\/.+\/__tests__\/unit\/.+\.test\.tsx?$/.test(file);
}

function isIntegrationTest(file) {
  return /^web\/src\/.+\/__tests__\/integration\/.+\.test\.tsx?$/.test(file);
}

function isAnyTestFile(file) {
  return (
    file.includes('/__tests__/') ||
    /\.test\.(?:ts|tsx|js|jsx|mjs|cjs)$/.test(file) ||
    /\.spec\.(?:ts|tsx|js|jsx|mjs|cjs)$/.test(file)
  );
}

function isCoverageCandidate(file) {
  if (!file.startsWith('web/src/')) return false;
  if (!/\.(?:ts|tsx)$/.test(file)) return false;
  if (file.endsWith('.d.ts')) return false;
  if (isAnyTestFile(file)) return false;
  return true;
}

function toWebRelative(repoRel) {
  return repoRel.startsWith('web/') ? repoRel.slice(4) : repoRel;
}

// Read `coverage.exclude` directly from `web/vite.config.ts` so there is one
// canonical owner for excluded source paths.
export function readWebCoverageExcludes(sourceRoot) {
  const configPath = path.join(sourceRoot, 'web/vite.config.ts');
  if (!fs.existsSync(configPath)) return [];
  const text = fs.readFileSync(configPath, 'utf8');
  const covIdx = text.indexOf('coverage:');
  if (covIdx < 0) return [];
  const exclIdx = text.indexOf('exclude:', covIdx);
  if (exclIdx < 0) return [];
  const open = text.indexOf('[', exclIdx);
  const close = text.indexOf(']', open);
  if (open < 0 || close < 0) return [];
  const stripped = stripComments(text.slice(open + 1, close));
  const patterns = [];
  for (const m of stripped.matchAll(/['"]([^'"]+)['"]/g)) {
    patterns.push(m[1]);
  }
  return patterns;
}

function isExcludedFromCoverage(webRel, excludes) {
  return excludes.some(pattern => matchesPattern(pattern, webRel));
}

function readAliases(sourceRoot) {
  const tsconfigPath = path.join(sourceRoot, 'web/tsconfig.json');
  if (!fs.existsSync(tsconfigPath)) return DEFAULT_ALIASES;
  try {
    const stripped = stripComments(fs.readFileSync(tsconfigPath, 'utf8'))
      .replace(/,(\s*[}\]])/g, '$1');
    const parsed = JSON.parse(stripped);
    const paths = parsed?.compilerOptions?.paths;
    if (!paths || typeof paths !== 'object') return DEFAULT_ALIASES;
    const aliases = {};
    for (const [key, targets] of Object.entries(paths)) {
      if (!key.endsWith('/*') || !Array.isArray(targets) || !targets[0]) continue;
      const target = String(targets[0]);
      if (!target.endsWith('/*')) continue;
      const prefix = key.slice(0, -1); // e.g. "@/"
      const dest = 'web/' + target.slice(0, -1).replace(/^\.\//, ''); // e.g. "web/src/"
      aliases[prefix] = dest;
    }
    return Object.keys(aliases).length ? aliases : DEFAULT_ALIASES;
  } catch {
    return DEFAULT_ALIASES;
  }
}

// Strip `//` and `/* ... */` comments while preserving single-quoted,
// double-quoted, and template literals so commented prose like `import(...)`
// never creates false positives.
export function stripComments(source) {
  const len = source.length;
  let out = '';
  let i = 0;
  while (i < len) {
    const ch = source[i];
    const next = source[i + 1];
    // Line comment
    if (ch === '/' && next === '/') {
      i += 2;
      while (i < len && source[i] !== '\n') i++;
      continue;
    }
    // Block comment
    if (ch === '/' && next === '*') {
      i += 2;
      while (i < len && !(source[i] === '*' && source[i + 1] === '/')) {
        if (source[i] === '\n') out += '\n';
        i++;
      }
      i += 2;
      out += ' ';
      continue;
    }
    // String or template literal
    if (ch === "'" || ch === '"' || ch === '`') {
      const quote = ch;
      out += ch;
      i++;
      while (i < len) {
        const c = source[i];
        out += c;
        if (c === '\\' && i + 1 < len) {
          i++;
          out += source[i];
        } else if (c === quote) {
          i++;
          break;
        }
        i++;
      }
      continue;
    }
    out += ch;
    i++;
  }
  return out;
}

function walkWebSrc(sourceRoot) {
  const base = path.join(sourceRoot, 'web/src');
  if (!fs.existsSync(base)) return [];
  const files = [];
  const visit = (dir) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
      const full = path.join(dir, entry.name);
      if (entry.isSymbolicLink()) continue;
      if (entry.isDirectory()) {
        visit(full);
      } else if (entry.isFile()) {
        const ext = path.extname(entry.name);
        if (SOURCE_EXTENSIONS.has(ext)) {
          files.push(toPosix(path.relative(sourceRoot, full)));
        }
      }
    }
  };
  visit(base);
  return files;
}

// Extract static import/export/mock specifiers and detect non-static dynamic
// imports (`import(expr)` or `import.meta.glob(...)`).
export function extractWebSpecifiers(source, file) {
  const code = stripComments(source);
  const specifiers = [];
  let hasDynamicImport = false;
  let dynamicReason = null;

  if (file.endsWith('.css')) {
    for (const m of code.matchAll(/@import\s+(?:url\(\s*['"]([^'"]+)['"]\s*\)|['"]([^'"]+)['"])/g)) {
      specifiers.push(m[1] ?? m[2]);
    }
    return { specifiers, hasDynamicImport, dynamicReason };
  }
  if (file.endsWith('.json')) {
    return { specifiers, hasDynamicImport, dynamicReason };
  }

  // `import.meta.glob(...)` is inherently dynamic discovery.
  if (/\bimport\s*\.\s*meta\s*\.\s*glob\s*\(/.test(code)) {
    hasDynamicImport = true;
    dynamicReason = `import.meta.glob in ${file}`;
  }

  // Static `import ... from '...'` and `export ... from '...'`
  const fromRe = /\b(?:import|export)\s+(?:type\s+)?(?:[\s\S]*?)\bfrom\s*['"]([^'"]+)['"]/g;
  for (const m of code.matchAll(fromRe)) specifiers.push(m[1]);

  // Side-effect `import '...'`
  const sideEffectRe = /(?:^|[;\n{}])\s*import\s*['"]([^'"]+)['"]/g;
  for (const m of code.matchAll(sideEffectRe)) specifiers.push(m[1]);

  // `import(...)` — static literal allowed, expression fails closed.
  const dynRe = /\bimport\s*\(([^)]*)\)/g;
  for (const m of code.matchAll(dynRe)) {
    // Avoid matching a method declaration/call like `foo.import(x)`
    const idx = m.index ?? 0;
    const prev = idx > 0 ? code[idx - 1] : '';
    if (prev === '.') continue;
    const arg = m[1].trim();
    const staticMatch = /^['"]([^'"]+)['"]\s*,?$/.exec(arg);
    if (staticMatch) {
      specifiers.push(staticMatch[1]);
    } else {
      hasDynamicImport = true;
      dynamicReason = dynamicReason ?? `non-static import(${arg.slice(0, 60)}) in ${file}`;
    }
  }

  // Vitest module mocks: `vi.mock('...')`, `vi.doMock('...')`, `vi.unmock('...')`,
  // `vi.importActual('...')`, `vi.importMock('...')`.
  const mockRe = /\bvi\s*\.\s*(?:mock|doMock|unmock|importActual|importMock)\s*(?:<[^>]*>)?\s*\(\s*['"]([^'"]+)['"]/g;
  for (const m of code.matchAll(mockRe)) specifiers.push(m[1]);

  return { specifiers: [...new Set(specifiers)], hasDynamicImport, dynamicReason };
}

function isLocalSpecifier(spec, aliases) {
  if (spec.startsWith('./') || spec.startsWith('../')) return true;
  return Object.keys(aliases).some(prefix => spec.startsWith(prefix));
}

function resolveCandidate(rawBase, fileSet) {
  // Exact match
  if (fileSet.has(rawBase)) return rawBase;
  // TypeScript ESM `.js` -> `.ts`/`.tsx` mapping
  if (rawBase.endsWith('.js')) {
    const stem = rawBase.slice(0, -3);
    for (const ext of ['.ts', '.tsx', '.js', '.jsx']) {
      if (fileSet.has(stem + ext)) return stem + ext;
    }
  }
  // Extension probing
  for (const ext of RESOLVE_EXTENSIONS) {
    if (fileSet.has(rawBase + ext)) return rawBase + ext;
  }
  // Barrel directory index probing
  for (const idx of INDEX_FILES) {
    if (fileSet.has(rawBase + idx)) return rawBase + idx;
  }
  return null;
}

export function resolveWebSpecifier(fromFile, spec, fileSet, aliases) {
  // Strip query/hash suffixes like `?raw` or `?url`
  const cleanSpec = spec.split(/[?#]/, 1)[0];
  if (!cleanSpec) return { external: true };
  if (!isLocalSpecifier(cleanSpec, aliases)) return { external: true };

  let candidate;
  if (cleanSpec.startsWith('./') || cleanSpec.startsWith('../')) {
    candidate = path.posix.normalize(path.posix.join(path.posix.dirname(fromFile), cleanSpec));
  } else {
    const prefix = Object.keys(aliases).find(p => cleanSpec.startsWith(p));
    candidate = path.posix.normalize(aliases[prefix] + cleanSpec.slice(prefix.length));
  }

  // Imports pointing outside `web/src/` (e.g. `design/generated/web.css`)
  // are tracked by global fallback patterns; mark as outsideSrc.
  if (!candidate.startsWith('web/src/')) {
    return { outsideSrc: true, resolved: candidate };
  }
  const resolved = resolveCandidate(candidate, fileSet);
  if (resolved) return { resolved };
  return { unresolved: true, candidate };
}

export function buildWebImportGraph(sourceRoot, options = {}) {
  const files = walkWebSrc(sourceRoot);
  const fileSet = new Set(files);
  const aliases = options.aliases ?? readAliases(sourceRoot);
  const forward = new Map(); // file -> Set<importedFile>
  const reverse = new Map(); // file -> Set<importerFile>
  const dynamicImports = new Map(); // file -> reason
  const unresolvedImports = new Map(); // file -> string[]

  for (const file of files) {
    forward.set(file, new Set());
    if (!reverse.has(file)) reverse.set(file, new Set());
  }

  for (const file of files) {
    const source = fs.readFileSync(path.join(sourceRoot, file), 'utf8');
    const { specifiers, hasDynamicImport, dynamicReason } = extractWebSpecifiers(source, file);
    if (hasDynamicImport) dynamicImports.set(file, dynamicReason);
    for (const spec of specifiers) {
      const res = resolveWebSpecifier(file, spec, fileSet, aliases);
      if (res.external || res.outsideSrc) continue;
      if (res.unresolved) {
        const list = unresolvedImports.get(file) ?? [];
        list.push(`${spec} -> ${res.candidate}`);
        unresolvedImports.set(file, list);
        continue;
      }
      forward.get(file).add(res.resolved);
      if (!reverse.has(res.resolved)) reverse.set(res.resolved, new Set());
      reverse.get(res.resolved).add(file);
    }
  }

  return { files, fileSet, aliases, forward, reverse, dynamicImports, unresolvedImports };
}

function fullWebScope(reason, { eslintMode = 'full', eslintReason = null, matchedFiles = [] } = {}) {
  return {
    mode: 'full',
    reason,
    eslintMode,
    eslintReason: eslintReason ?? reason,
    matchedFiles: [...new Set(matchedFiles)].sort().slice(0, 50),
    affectedFileCount: null,
    unitTestFiles: null,
    integrationTestFiles: null,
    coverageInclude: null,
    eslintFiles: null,
  };
}

function isWebRelevant(file) {
  return (
    file.startsWith('web/') ||
    file.startsWith(PROTOCOL_CONTRACT_PREFIX) ||
    WEB_GLOBAL_FULL_PATTERNS.some(p => matchesPattern(p, file)) ||
    WEB_ESLINT_FULL_PATTERNS.some(p => matchesPattern(p, file))
  );
}

export function planWebScope({ sourceRoot, paths }) {
  const relevant = [...new Set(paths)].filter(isWebRelevant).sort();
  if (!relevant.length) {
    return {
      mode: 'scoped',
      reason: 'no-web-changes',
      eslintMode: 'scoped',
      eslintReason: 'no-web-changes',
      matchedFiles: [],
      affectedFileCount: 0,
      unitTestFiles: [],
      integrationTestFiles: [],
      coverageInclude: [],
      eslintFiles: [],
    };
  }

  // Determine ESLint mode independently from Vitest mode.
  const eslintGlobalHit = relevant.filter(p =>
    WEB_ESLINT_FULL_PATTERNS.some(pattern => matchesPattern(pattern, p)) ||
    WEB_GLOBAL_FULL_PATTERNS.some(pattern =>
      pattern !== 'web/src/test/**' &&
      pattern !== 'scripts/filtered-web-test.sh' &&
      pattern !== 'gates/lib/scope-web.mjs' &&
      !pattern.startsWith('gates/checks/web-test-') &&
      pattern !== 'gates/checks/web-coverage.sh' &&
      matchesPattern(pattern, p)));

  const eslintFiles = relevant
    .filter(p => p.startsWith('web/') && ESLINT_EXTENSIONS.has(path.extname(p)))
    .filter(p => fs.existsSync(path.join(sourceRoot, p)))
    .map(toWebRelative)
    .sort();

  const eslintMode = eslintGlobalHit.length ? 'full' : 'scoped';
  const eslintReason = eslintGlobalHit.length
    ? `global-eslint-input:${eslintGlobalHit[0]}`
    : (eslintFiles.length ? 'changed-web-files' : 'no-eslint-files');

  // Check Vitest/coverage global fallbacks.
  const globalHits = relevant.filter(p =>
    WEB_GLOBAL_FULL_PATTERNS.some(pattern => matchesPattern(pattern, p)));
  if (globalHits.length) {
    return fullWebScope(`global-web-input:${globalHits[0]}`, {
      eslintMode,
      eslintReason,
      matchedFiles: globalHits,
    });
  }

  // Non-src web files (other than markdown docs) fail closed to full unless
  // already handled as ESLint-only inputs.
  const unknownWebFiles = relevant.filter(p =>
    !p.startsWith('web/src/') &&
    !p.startsWith(PROTOCOL_CONTRACT_PREFIX) &&
    !p.endsWith('.md') &&
    !WEB_ESLINT_FULL_PATTERNS.some(pattern => matchesPattern(pattern, p)));
  if (unknownWebFiles.length) {
    return fullWebScope(`unmapped-web-input:${unknownWebFiles[0]}`, {
      eslintMode,
      eslintReason,
      matchedFiles: unknownWebFiles,
    });
  }

  // Build static graph lazily only when we have `web/src/**` or protocol edits.
  const graph = buildWebImportGraph(sourceRoot);
  const excludes = readWebCoverageExcludes(sourceRoot);

  const seeds = new Set();
  const changedTestsOnly = [];
  let hasProtocolChange = false;

  for (const file of relevant) {
    if (file.startsWith(PROTOCOL_CONTRACT_PREFIX)) {
      hasProtocolChange = true;
      for (const candidate of graph.files) {
        if (candidate.startsWith(WEB_GENERATED_PREFIX)) seeds.add(candidate);
      }
      continue;
    }
    if (!isUnderWebSrc(file)) continue;
    const ext = path.extname(file);
    if (!SOURCE_EXTENSIONS.has(ext)) {
      return fullWebScope(`unsupported-web-extension:${file}`, {
        eslintMode,
        eslintReason,
        matchedFiles: [file],
      });
    }
    if (!graph.fileSet.has(file)) {
      // Deleted test file only: safe to ignore; deleted non-test source fails closed.
      if (isAnyTestFile(file)) continue;
      return fullWebScope(`deleted-web-source:${file}`, {
        eslintMode,
        eslintReason,
        matchedFiles: [file],
      });
    }
    seeds.add(file);
    if (isAnyTestFile(file)) changedTestsOnly.push(file);
  }

  if (!seeds.size) {
    return {
      mode: 'scoped',
      reason: hasProtocolChange ? 'protocol-no-generated-web-files' : 'no-web-src-changes',
      eslintMode,
      eslintReason,
      matchedFiles: relevant.slice(0, 50),
      affectedFileCount: 0,
      unitTestFiles: [],
      integrationTestFiles: [],
      coverageInclude: [],
      eslintFiles,
    };
  }

  // Reverse-import BFS from seeds.
  const affected = new Set(seeds);
  const queue = [...seeds];
  while (queue.length) {
    const current = queue.shift();
    if (graph.dynamicImports.has(current)) {
      return fullWebScope(`dynamic-import-in-affected-graph:${graph.dynamicImports.get(current)}`, {
        eslintMode,
        eslintReason,
        matchedFiles: [current],
      });
    }
    if (graph.unresolvedImports.has(current)) {
      const detail = graph.unresolvedImports.get(current)[0];
      return fullWebScope(`unresolved-local-import:${current}:${detail}`, {
        eslintMode,
        eslintReason,
        matchedFiles: [current],
      });
    }
    const importers = graph.reverse.get(current);
    if (!importers) continue;
    for (const importer of importers) {
      if (!affected.has(importer)) {
        affected.add(importer);
        queue.push(importer);
      }
    }
  }

  const affectedSorted = [...affected].sort();
  const unitTestFiles = affectedSorted.filter(isUnitTest).map(toWebRelative);
  const integrationTestFiles = affectedSorted.filter(isIntegrationTest).map(toWebRelative);

  // Affected non-test source files for W-A dynamic `coverage.include`,
  // preserving `web/vite.config.ts` `coverage.exclude` rules verbatim.
  let coverageCandidates = affectedSorted
    .filter(isCoverageCandidate)
    .map(toWebRelative)
    .filter(webRel => !isExcludedFromCoverage(webRel, excludes));

  // If a change edits ONLY test files, include their direct non-test imports
  // so weakening a test cannot silently bypass coverage thresholds.
  if (!coverageCandidates.length && changedTestsOnly.length) {
    const direct = new Set();
    for (const testFile of changedTestsOnly) {
      for (const imp of graph.forward.get(testFile) ?? []) {
        if (isCoverageCandidate(imp)) {
          const webRel = toWebRelative(imp);
          if (!isExcludedFromCoverage(webRel, excludes)) direct.add(webRel);
        }
      }
    }
    coverageCandidates = [...direct].sort();
  }

  const reason = hasProtocolChange ? 'protocol-contracts-reverse-closure' : 'static-reverse-import-closure';
  return {
    mode: 'scoped',
    reason,
    eslintMode,
    eslintReason,
    matchedFiles: relevant.slice(0, 50),
    affectedFileCount: affectedSorted.length,
    unitTestFiles,
    integrationTestFiles,
    coverageInclude: coverageCandidates,
    eslintFiles,
  };
}
