const MACOS_SYMLINK_PAIRS: readonly (readonly [string, string])[] = [
  ['/tmp', '/private/tmp'],
  ['/var', '/private/var'],
  ['/etc', '/private/etc'],
];

/**
 * Normalize `.` and `..` segments without changing absolute vs relative
 * meaning. Unresolvable leading `..` segments stay intact so the resolver can
 * join them against the Session CWD. Trailing slashes are removed except for
 * root `/`.
 */
export function normalizePosixPath(raw: string): string {
  const trimmed = raw.trim();
  if (trimmed === '') {
    return '';
  }
  const absolute = trimmed.startsWith('/');
  const segments = trimmed.split('/');
  const normalized: string[] = [];
  for (const segment of segments) {
    if (segment === '' || segment === '.') {
      continue;
    }
    if (segment === '..') {
      if (normalized.length > 0 && normalized[normalized.length - 1] !== '..') {
        normalized.pop();
      } else if (!absolute) {
        normalized.push('..');
      }
      continue;
    }
    normalized.push(segment);
  }
  if (absolute) {
    return '/' + normalized.join('/');
  }
  return normalized.join('/');
}

/**
 * Normalize a Windows drive-letter path (`C:\a\b\..\c.ts` -> `C:/a/c.ts`).
 * Returns `''` if the input does not begin with a drive prefix.
 */
export function normalizeWindowsPath(raw: string): string {
  const trimmed = raw.trim();
  const driveMatch = /^([A-Za-z]:)([\\/].*)?$/.exec(trimmed);
  if (!driveMatch) {
    return '';
  }
  const drive = driveMatch[1]!.toUpperCase();
  const rest = (driveMatch[2] ?? '').replace(/\\/g, '/');
  if (!rest || rest === '/') {
    return `${drive}/`;
  }
  const norm = normalizePosixPath(rest.startsWith('/') ? rest : `/${rest}`);
  return `${drive}${norm}`;
}

/**
 * Join a relative reference onto a base path while keeping `''` (source root)
 * and `'/'` (filesystem root) strictly distinct (#3414).
 */
export function joinPosixPath(cwd: string, relOrAbs: string): string {
  const reference = normalizePosixPath(relOrAbs);
  if (reference.startsWith('/')) {
    return reference;
  }
  const base = normalizePosixPath(cwd);
  if (base === '') {
    return reference;
  }
  if (reference === '') {
    return base;
  }
  return normalizePosixPath(`${base}/${reference}`);
}

/** Source directory containing `path` (`''` at relative root, `'/'` at filesystem root). */
export function parentPosixDir(path: string): string {
  const slash = path.lastIndexOf('/');
  if (slash < 0) {
    return '';
  }
  if (slash === 0) {
    return '/';
  }
  return path.slice(0, slash);
}

/** Basename of a normalized POSIX path. */
export function basenamePosix(path: string): string {
  const slash = path.lastIndexOf('/');
  return slash >= 0 ? path.slice(slash + 1) : path;
}

/**
 * Return the normalized absolute path plus any macOS canonical symlink alias
 * variants (`/tmp` ↔ `/private/tmp`, `/var` ↔ `/private/var`, `/etc` ↔ `/private/etc`).
 */
export function canonicalizeAliasPaths(absPath: string): readonly string[] {
  const norm = normalizePosixPath(absPath);
  if (!norm.startsWith('/')) {
    return [norm];
  }
  const variants = new Set<string>([norm]);
  for (const [shortPrefix, longPrefix] of MACOS_SYMLINK_PAIRS) {
    if (norm === shortPrefix || norm.startsWith(`${shortPrefix}/`)) {
      variants.add(longPrefix + norm.slice(shortPrefix.length));
    }
    if (norm === longPrefix || norm.startsWith(`${longPrefix}/`)) {
      variants.add(shortPrefix + norm.slice(longPrefix.length));
    }
  }
  return [...variants];
}

/** Compare two absolute paths accounting for macOS canonical symlink aliases. */
export function canonicalAliasEquals(a: string, b: string): boolean {
  const normA = normalizePosixPath(a);
  const normB = normalizePosixPath(b);
  if (normA === normB) {
    return true;
  }
  const variantsA = canonicalizeAliasPaths(normA);
  const variantsB = canonicalizeAliasPaths(normB);
  for (const va of variantsA) {
    if (variantsB.includes(va)) {
      return true;
    }
  }
  return false;
}

/** Check whether `absChild` is inside or equal to `absParent` across symlink aliases. */
export function isInsideOrEqualPosix(absChild: string, absParent: string): boolean {
  const childVariants = canonicalizeAliasPaths(absChild);
  const parentVariants = canonicalizeAliasPaths(absParent);
  for (const parent of parentVariants) {
    if (!parent.startsWith('/')) {
      continue;
    }
    for (const child of childVariants) {
      if (child === parent) {
        return true;
      }
      if (parent === '/' ? child.startsWith('/') : child.startsWith(`${parent}/`)) {
        return true;
      }
    }
  }
  return false;
}
