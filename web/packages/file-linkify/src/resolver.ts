import { DEFAULT_EXTENSIONS } from './constants';
import {
  basenamePosix,
  canonicalAliasEquals,
  canonicalizeAliasPaths,
  isInsideOrEqualPosix,
  joinPosixPath,
  normalizePosixPath,
  parentPosixDir,
} from './pathNormalize';
import type {
  DirectoryPreviewEntry,
  FileSystemEntry,
  FileSystemProbe,
  ResolutionSource,
  ResolvedFileTarget,
  ResolveFileLinkRequest,
  ResolveFileLinkResult,
} from './types';

const POSIX_HOME_ROOT_RE = /^(\/(?:Users|home)\/[^/]+|\/root)(?:\/|$)/;
const MAX_DIR_PREVIEW = 8;
const MAX_GIT_ANCESTOR_STEPS = 5;
const MAX_PACKAGE_PREFIX_PROBES = 8;
const PACKAGE_CONTAINERS = new Set(['crates', 'packages', 'apps', 'libs', 'services']);

function missingReason(path: string): string {
  return `Could not open ${path} — the file may have been moved or deleted.`;
}

function isNotFound(error: unknown): boolean {
  const message = error instanceof Error ? error.message : String(error);
  return /not_found|no such file|does not exist/i.test(message);
}

function inferPosixHomeRoot(absolutePath: string | undefined): string | null {
  if (!absolutePath || !absolutePath.startsWith('/')) {
    return null;
  }
  const match = POSIX_HOME_ROOT_RE.exec(absolutePath);
  return match ? match[1]! : null;
}

function inferFsRootFromEntries(entries: readonly FileSystemEntry[]): string | null {
  for (const entry of entries) {
    if (!entry.full_path.startsWith('/') || entry.path.startsWith('/')) {
      continue;
    }
    const rel = normalizePosixPath(entry.path);
    const full = normalizePosixPath(entry.full_path);
    if (!rel) {
      continue;
    }
    const suffix = `/${rel}`;
    if (full.endsWith(suffix)) {
      const root = full.slice(0, full.length - suffix.length);
      return root || '/';
    }
  }
  return null;
}

async function resolveFsRoot(probe: FileSystemProbe, explicit?: string): Promise<string | null> {
  if (explicit && explicit.startsWith('/')) {
    return normalizePosixPath(explicit);
  }
  if (probe.fsRoot && probe.fsRoot.startsWith('/')) {
    return normalizePosixPath(probe.fsRoot);
  }
  const rootListing = await probe.listDir('').catch(() => null);
  if (!rootListing) {
    return null;
  }
  return inferFsRootFromEntries(rootListing.entries);
}

function toAbsolute(sourcePath: string, fsRoot: string | null): string | null {
  const norm = normalizePosixPath(sourcePath);
  if (norm.startsWith('/')) {
    return norm;
  }
  if (!fsRoot) {
    return null;
  }
  if (!norm) {
    return fsRoot;
  }
  return normalizePosixPath(`${fsRoot}/${norm}`);
}

function toSourcePath(absPath: string, fsRoot: string | null): string {
  const norm = normalizePosixPath(absPath);
  if (!fsRoot) {
    return norm;
  }
  const absVariants = canonicalizeAliasPaths(norm);
  const rootVariants = canonicalizeAliasPaths(fsRoot);
  for (const root of rootVariants) {
    for (const abs of absVariants) {
      if (abs === root) {
        return '';
      }
      if (root !== '/' && abs.startsWith(`${root}/`)) {
        return abs.slice(root.length + 1);
      }
    }
  }
  return norm;
}

function buildDirectoryPreview(entries: readonly FileSystemEntry[]): readonly DirectoryPreviewEntry[] {
  const sorted = [...entries].sort((a, b) => {
    if (a.is_dir !== b.is_dir) {
      return a.is_dir ? -1 : 1;
    }
    return a.name.localeCompare(b.name);
  });
  return sorted.slice(0, MAX_DIR_PREVIEW).map((e) => ({ name: e.name, isDir: e.is_dir }));
}

async function listDirWithAliases(
  probe: FileSystemProbe,
  dir: string,
): Promise<{ ok: true; entries: readonly FileSystemEntry[] } | { ok: false; notFound: boolean }> {
  const variants = dir.startsWith('/') ? canonicalizeAliasPaths(dir) : [dir];
  let sawNotFound = false;
  for (const variant of variants) {
    try {
      const { entries } = await probe.listDir(variant);
      return { ok: true, entries };
    } catch (error) {
      if (isNotFound(error)) {
        sawNotFound = true;
        continue;
      }
      return { ok: false, notFound: false };
    }
  }
  return { ok: false, notFound: sawNotFound };
}

interface LookupContext {
  readonly probe: FileSystemProbe;
  readonly fsRoot: string | null;
  readonly source: ResolutionSource;
  readonly request: ResolveFileLinkRequest;
}

async function buildDirectoryTarget(
  probe: FileSystemProbe,
  entry: FileSystemEntry,
  source: ResolutionSource,
): Promise<ResolvedFileTarget> {
  const listed = await probe.listDir(entry.path).catch(() => null);
  const children = listed?.entries ?? [];
  return {
    entryKind: 'directory',
    path: entry.path,
    fullPath: entry.full_path,
    name: entry.name,
    size: 0,
    ...(listed ? { childCount: children.length, previewEntries: buildDirectoryPreview(children) } : {}),
    resolutionSource: source,
  };
}

function matchEntries(
  entries: readonly FileSystemEntry[],
  candidate: string,
  absCandidate: string | null,
): FileSystemEntry[] {
  const normCandidate = normalizePosixPath(candidate);
  const exact = entries.filter((entry) => {
    if (normalizePosixPath(entry.path) === normCandidate) {
      return true;
    }
    if (normalizePosixPath(entry.full_path) === normCandidate) {
      return true;
    }
    if (absCandidate && entry.full_path.startsWith('/') && canonicalAliasEquals(entry.full_path, absCandidate)) {
      return true;
    }
    return false;
  });
  if (exact.length > 0) {
    return exact;
  }
  if (normCandidate.startsWith('/')) {
    const targetName = basenamePosix(normCandidate);
    return entries.filter((entry) => entry.name === targetName);
  }
  return [];
}

async function lookupRootDirectory(
  ctx: LookupContext,
  rootPath: string,
): Promise<ResolveFileLinkResult> {
  if (ctx.request.allowDirectory === false) {
    return { ok: false, reason: `Could not open ${rootPath || '/'} — it is a directory, not a file.`, retryable: false };
  }
  const listed = await listDirWithAliases(ctx.probe, rootPath);
  if (!listed.ok) {
    return {
      ok: false,
      reason: listed.notFound
        ? missingReason(rootPath || '/')
        : 'Could not read the directory — the Files source may be unavailable.',
      retryable: listed.notFound,
    };
  }
  const name = rootPath === '/' ? '/' : basenamePosix(ctx.fsRoot ?? rootPath) || '/';
  return {
    ok: true,
    target: {
      entryKind: 'directory',
      path: rootPath,
      fullPath: rootPath || ctx.fsRoot || '/',
      name,
      size: 0,
      childCount: listed.entries.length,
      previewEntries: buildDirectoryPreview(listed.entries),
      resolutionSource: ctx.source,
    },
  };
}

async function lookupEntry(
  ctx: LookupContext,
  candidate: string,
): Promise<ResolveFileLinkResult> {
  const normalized = normalizePosixPath(candidate);
  if (normalized === '' || normalized === '/') {
    return lookupRootDirectory(ctx, normalized);
  }
  const parent = parentPosixDir(normalized);
  const listed = await listDirWithAliases(ctx.probe, parent);
  if (!listed.ok) {
    return {
      ok: false,
      reason: listed.notFound
        ? missingReason(normalized)
        : 'Could not read the file’s directory — the Files source may be unavailable.',
      retryable: listed.notFound,
    };
  }
  const absCandidate = toAbsolute(normalized, ctx.fsRoot);
  const matches = matchEntries(listed.entries, normalized, absCandidate);
  if (matches.length === 0) {
    return { ok: false, reason: missingReason(normalized), retryable: true };
  }
  if (matches.length > 1) {
    return {
      ok: false,
      reason: `Could not open ${normalized} — the reference is ambiguous in this source.`,
      retryable: false,
    };
  }
  const entry = matches[0]!;
  if (entry.is_dir) {
    if (ctx.request.allowDirectory === false) {
      return {
        ok: false,
        reason: `Could not open ${normalized} — it is a directory, not a file.`,
        retryable: false,
      };
    }
    return { ok: true, target: await buildDirectoryTarget(ctx.probe, entry, ctx.source) };
  }
  if (ctx.request.isDirectoryHint === true) {
    return {
      ok: false,
      reason: `Could not open ${normalized} — it is a file, not a directory.`,
      retryable: false,
    };
  }
  return {
    ok: true,
    target: {
      entryKind: 'file',
      path: entry.path,
      fullPath: entry.full_path,
      name: entry.name,
      size: entry.size,
      ...(ctx.request.line !== undefined ? { line: ctx.request.line } : {}),
      ...(ctx.request.column !== undefined ? { column: ctx.request.column } : {}),
      resolutionSource: ctx.source,
    },
  };
}

async function resolveExplicitHome(params: {
  probe: FileSystemProbe;
  request: ResolveFileLinkRequest;
  fsRoot: string | null;
  homeDir: string;
  clean: string;
}): Promise<ResolveFileLinkResult> {
  const { probe, request, fsRoot, homeDir, clean } = params;
  const absTarget = clean ? normalizePosixPath(`${homeDir}/${clean}`) : normalizePosixPath(homeDir);
  const sourceTarget = toSourcePath(absTarget, fsRoot);
  const attempt = await lookupEntry({ probe, fsRoot, source: 'home', request }, sourceTarget);
  if (attempt.ok || sourceTarget === absTarget || !attempt.retryable) {
    return attempt;
  }
  return lookupEntry({ probe, fsRoot, source: 'home', request }, absTarget);
}

async function resolveInferredHome(
  probe: FileSystemProbe,
  request: ResolveFileLinkRequest,
  fsRoot: string | null,
  clean: string,
): Promise<ResolveFileLinkResult> {
  let inferredHome = inferPosixHomeRoot(fsRoot ?? undefined);
  if (!inferredHome && request.sessionId) {
    const cwd = await probe.getCwd(request.sessionId).then((r) => r.path).catch(() => '');
    inferredHome = inferPosixHomeRoot(toAbsolute(cwd, fsRoot) ?? cwd);
  }
  if (inferredHome) {
    const absTarget = clean ? normalizePosixPath(`${inferredHome}/${clean}`) : inferredHome;
    const retry = await lookupEntry({ probe, fsRoot, source: 'home', request }, absTarget);
    if (retry.ok) {
      return retry;
    }
  }
  return { ok: false, reason: missingReason(`~/${clean}`), retryable: true };
}

async function resolveHomeTarget(
  probe: FileSystemProbe,
  request: ResolveFileLinkRequest,
  fsRoot: string | null,
): Promise<ResolveFileLinkResult> {
  const rawHomeRel = request.path.startsWith('~/') ? request.path.slice(2) : request.path;
  const clean = normalizePosixPath(rawHomeRel);
  const homeDir = request.homeDir ?? probe.homeDir;
  if (homeDir && homeDir.startsWith('/')) {
    return resolveExplicitHome({ probe, request, fsRoot, homeDir, clean });
  }
  const direct = await lookupEntry({ probe, fsRoot, source: 'home', request }, clean);
  if (direct.ok) {
    const inferred = inferPosixHomeRoot(direct.target.fullPath);
    const expectedAbs = inferred && clean ? `${inferred}/${clean}` : inferred;
    if (!inferred || !expectedAbs || canonicalAliasEquals(direct.target.fullPath, expectedAbs)) {
      return direct;
    }
    const homeAttempt = await lookupEntry({ probe, fsRoot, source: 'home', request }, expectedAbs);
    return homeAttempt.ok ? homeAttempt : direct;
  }
  return direct.retryable ? resolveInferredHome(probe, request, fsRoot, clean) : direct;
}

async function discoverGitRoot(
  probe: FileSystemProbe,
  absCwd: string,
  fsRoot: string | null,
): Promise<string | null> {
  let cursor = absCwd;
  for (let step = 0; step < MAX_GIT_ANCESTOR_STEPS; step += 1) {
    if (!cursor || cursor === '/') {
      return null;
    }
    const sourceDir = toSourcePath(cursor, fsRoot);
    const listed = await listDirWithAliases(probe, sourceDir);
    if (listed.ok && listed.entries.some((e) => e.name === '.git')) {
      return cursor;
    }
    const parent = parentPosixDir(cursor);
    if (parent === cursor || parent === '/') {
      return null;
    }
    cursor = parent;
  }
  return null;
}

function hasHighConfidenceSuffix(request: ResolveFileLinkRequest): boolean {
  if (request.line !== undefined) {
    return true;
  }
  const base = basenamePosix(normalizePosixPath(request.path));
  const dot = base.lastIndexOf('.');
  if (dot <= 0 || dot >= base.length - 1) {
    return false;
  }
  return DEFAULT_EXTENSIONS.has(base.slice(dot + 1).toLowerCase());
}

async function collectSubdirNames(probe: FileSystemProbe, dirPath: string): Promise<string[]> {
  const subListed = await listDirWithAliases(probe, dirPath);
  if (!subListed.ok) {
    return [];
  }
  return subListed.entries
    .filter((sub) => sub.is_dir && !sub.name.startsWith('.'))
    .map((sub) => sub.path);
}

async function collectPackageDirs(
  probe: FileSystemProbe,
  rootEntries: readonly FileSystemEntry[],
): Promise<string[]> {
  const prefixDirs: string[] = [];
  for (const entry of rootEntries) {
    if (!entry.is_dir || entry.name.startsWith('.')) {
      continue;
    }
    if (!PACKAGE_CONTAINERS.has(entry.name)) {
      prefixDirs.push(entry.path);
    } else {
      prefixDirs.push(...(await collectSubdirNames(probe, entry.path)));
    }
    if (prefixDirs.length >= MAX_PACKAGE_PREFIX_PROBES) {
      break;
    }
  }
  return prefixDirs.slice(0, MAX_PACKAGE_PREFIX_PROBES);
}

async function tryPackagePrefixFallback(params: {
  probe: FileSystemProbe;
  anchorRoot: string;
  normalized: string;
  fsRoot: string | null;
  request: ResolveFileLinkRequest;
}): Promise<ResolveFileLinkResult | null> {
  const { probe, anchorRoot, normalized, fsRoot, request } = params;
  if (!hasHighConfidenceSuffix(request) || request.path.startsWith('./') || request.path.startsWith('../')) {
    return null;
  }
  const sourceRoot = toSourcePath(anchorRoot, fsRoot);
  const rootListed = await listDirWithAliases(probe, sourceRoot);
  if (!rootListed.ok) {
    return null;
  }
  const prefixDirs = await collectPackageDirs(probe, rootListed.entries);
  const hits: ResolveFileLinkResult[] = [];
  for (const dir of prefixDirs) {
    const candidate = joinPosixPath(dir, normalized);
    const res = await lookupEntry({ probe, fsRoot, source: 'package', request }, candidate);
    if (res.ok) {
      hits.push(res);
      if (hits.length > 1) {
        return null;
      }
    }
  }
  return hits.length === 1 ? hits[0]! : null;
}

async function tryRootFallback(
  ctx: { probe: FileSystemProbe; fsRoot: string | null; request: ResolveFileLinkRequest },
  rootAbs: string,
  source: ResolutionSource,
  candidates: readonly string[],
): Promise<ResolveFileLinkResult | null> {
  const sourceRoot = toSourcePath(rootAbs, ctx.fsRoot);
  for (const rel of candidates) {
    const joined = joinPosixPath(sourceRoot, rel);
    const res = await lookupEntry({ probe: ctx.probe, fsRoot: ctx.fsRoot, source, request: ctx.request }, joined);
    if (res.ok || !res.retryable) {
      return res;
    }
    if (sourceRoot !== rootAbs) {
      const absJoined = joinPosixPath(rootAbs, rel);
      const absRes = await lookupEntry({ probe: ctx.probe, fsRoot: ctx.fsRoot, source, request: ctx.request }, absJoined);
      if (absRes.ok || !absRes.retryable) {
        return absRes;
      }
    }
  }
  return null;
}

async function resolveWorktreeOrGitRoot(
  probe: FileSystemProbe,
  absCwd: string | null,
  fsRoot: string | null,
  explicitWorktree: string | undefined,
): Promise<string | null> {
  if (!absCwd) {
    return null;
  }
  if (explicitWorktree && isInsideOrEqualPosix(absCwd, explicitWorktree)) {
    return normalizePosixPath(explicitWorktree);
  }
  return discoverGitRoot(probe, absCwd, fsRoot);
}

function insideWorkspaceRoot(absCwd: string | null, workspaceRoot: string | undefined): string | null {
  if (!absCwd || !workspaceRoot) {
    return null;
  }
  return isInsideOrEqualPosix(absCwd, workspaceRoot) ? normalizePosixPath(workspaceRoot) : null;
}

async function resolveRelativeFallbacks(params: {
  probe: FileSystemProbe;
  rawCwd: string;
  normalized: string;
  fsRoot: string | null;
  request: ResolveFileLinkRequest;
}): Promise<ResolveFileLinkResult | null> {
  const { probe, rawCwd, normalized, fsRoot, request } = params;
  const hasDiffPrefix =
    request.diffPrefix !== undefined || normalized.startsWith('a/') || normalized.startsWith('b/');
  const stripped = hasDiffPrefix ? normalizePosixPath(normalized.slice(2)) : '';
  const validStripped = Boolean(stripped && stripped !== '/');
  const candidateRels = validStripped ? [normalized, stripped] : [normalized];

  // (ii) git diff prefix stripped against CWD.
  if (validStripped) {
    const diffCandidate = joinPosixPath(rawCwd, stripped);
    const diffRes = await lookupEntry({ probe, fsRoot, source: 'git-diff', request }, diffCandidate);
    if (diffRes.ok || !diffRes.retryable) {
      return diffRes;
    }
  }

  // #3414: raw CWD at filesystem root '/' NEVER falls back to workspace/worktree/package/source root.
  if (normalizePosixPath(rawCwd) === '/') {
    return null;
  }

  const absCwd = toAbsolute(rawCwd, fsRoot);
  const fallbackCtx = { probe, fsRoot, request };
  const gitRoot = await resolveWorktreeOrGitRoot(probe, absCwd, fsRoot, request.worktreeRoot ?? probe.worktreeRoot);
  if (gitRoot) {
    const wtRes = await tryRootFallback(fallbackCtx, gitRoot, 'worktree', candidateRels);
    if (wtRes) {
      return wtRes;
    }
  }
  const wsRoot = insideWorkspaceRoot(absCwd, request.workspaceRoot ?? probe.workspaceRoot);
  if (wsRoot) {
    const wsRes = await tryRootFallback(fallbackCtx, wsRoot, 'workspace', candidateRels);
    if (wsRes) {
      return wsRes;
    }
  }
  const anchorRoot = gitRoot ?? wsRoot ?? absCwd;
  return anchorRoot ? tryPackagePrefixFallback({ probe, anchorRoot, normalized, fsRoot, request }) : null;
}

/**
 * Coordinate-unified filesystem link resolver (#5828).
 *
 * Unifies Agent root-relative CWD with absolute `workspaceRoot`, `worktreeRoot`,
 * `.git` ancestors, `homeDir`, and macOS `/tmp`↔`/private/tmp` & `/var`↔`/private/var`
 * canonical aliases while preserving `#3414` root isolation and classifying both
 * files and directories (`entryKind: 'file' | 'directory'`).
 */
export async function resolveFileLink(
  probe: FileSystemProbe,
  request: ResolveFileLinkRequest,
): Promise<ResolveFileLinkResult> {
  if (request.isHomePath || request.path.startsWith('~/')) {
    const fsRoot = await resolveFsRoot(probe, request.fsRoot);
    return resolveHomeTarget(probe, request, fsRoot);
  }

  const normalized = normalizePosixPath(request.path);
  if (normalized === '') {
    if (request.allowDirectory === false) {
      return { ok: false, reason: missingReason(request.path) };
    }
    const fsRoot = await resolveFsRoot(probe, request.fsRoot);
    return lookupRootDirectory({ probe, fsRoot, source: 'cwd', request }, '');
  }

  const isAbsoluteOrResolved = normalized.startsWith('/') || request.resolved === true;
  if (isAbsoluteOrResolved) {
    const fsRoot = await resolveFsRoot(probe, request.fsRoot);
    const sourceTarget = normalized.startsWith('/') ? toSourcePath(normalized, fsRoot) : normalized;
    const primary = await lookupEntry({ probe, fsRoot, source: 'absolute', request }, sourceTarget);
    if (primary.ok || !primary.retryable || sourceTarget === normalized) {
      return primary;
    }
    return lookupEntry({ probe, fsRoot, source: 'absolute', request }, normalized);
  }

  let rawCwd = '';
  try {
    ({ path: rawCwd } = await probe.getCwd(request.sessionId ?? ''));
  } catch {
    return {
      ok: false,
      reason: 'Could not determine the Session’s working directory — Files may be unavailable.',
      retryable: false,
    };
  }

  const fsRoot = await resolveFsRoot(probe, request.fsRoot);
  const primaryCandidate = joinPosixPath(rawCwd, normalized);
  const primary = await lookupEntry({ probe, fsRoot, source: 'cwd', request }, primaryCandidate);
  if (primary.ok || !primary.retryable) {
    return primary;
  }

  const fallback = await resolveRelativeFallbacks({
    probe,
    rawCwd,
    normalized,
    fsRoot,
    request,
  });
  return fallback ?? primary;
}
