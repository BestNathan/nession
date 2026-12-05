import type { FileEntry } from '@/generated/protocol/core/server-agent-directory-list/v1';

/** Split a typed absolute path into the parent to list and the name prefix. */
export function typedParent(path: string): { parent: string; base: string } | null {
  const trimmed = path.trim();
  const slash = trimmed.lastIndexOf('/');
  if (slash < 0) {
    return null;
  }
  const parent = trimmed.slice(0, slash) || '/';
  return { parent, base: trimmed.slice(slash + 1) };
}

/** The parent directory of an absolute path, or `null` at the root. */
export function parentOf(path: string): string | null {
  const trimmed = path.trim().replace(/\/+$/, '');
  if (!trimmed || trimmed === '/') {
    return null;
  }
  const slash = trimmed.lastIndexOf('/');
  return slash <= 0 ? '/' : trimmed.slice(0, slash);
}

/** The canonical absolute path an Agent returned for a child directory. */
export function childPath(parent: string, entry: FileEntry): string {
  if (entry.full_path) {
    return entry.full_path;
  }
  return parent === '/' ? `/${entry.name}` : `${parent}/${entry.name}`;
}

/** Breadcrumb segments of an absolute directory, including the root. */
export function breadcrumbsOf(path: string): { label: string; path: string }[] {
  if (!path) {
    return [];
  }
  const absolute = path.startsWith('/');
  const crumbs: { label: string; path: string }[] = [];
  if (absolute) {
    crumbs.push({ label: '/', path: '/' });
  }
  let cursor = absolute ? '' : null;
  for (const segment of path.split('/').filter(Boolean)) {
    cursor = cursor === null ? segment : `${cursor}/${segment}`;
    crumbs.push({ label: segment, path: absolute ? cursor : segment });
  }
  return crumbs;
}
