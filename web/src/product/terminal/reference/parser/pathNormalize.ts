/**
 * Pure path normalization shared between the canonical Terminal Reference parser
 * and `workspaceFileLinks.ts` (#5793).
 *
 * Collapses `.` and `..` segments without changing absolute vs relative
 * meaning. Unresolvable leading `..` segments stay intact so the resolver can
 * join them against the Session CWD.
 */
export function normalizeTerminalFilePath(raw: string): string {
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
