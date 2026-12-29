export type WorkRefKind = 'native' | 'github_issue';

export interface WorkRef {
  work_ref_kind: WorkRefKind;
  work_ref_key: string;
}

export interface ParsedGithubIssueKey {
  host: string;
  owner: string;
  repo: string;
  number: number;
}

const NATIVE_UUID_RE = /^work-[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const GITHUB_HOST_RE = /^[a-z0-9.-]+$/;
const GITHUB_SEGMENT_RE = /^[a-z0-9._-]+$/;
const POSITIVE_INT_RE = /^[1-9][0-9]*$/;

export function formatWorkRef(ref: WorkRef): string {
  return `${ref.work_ref_kind}:${ref.work_ref_key}`;
}

export function sameWorkRef(a: WorkRef | null | undefined, b: WorkRef | null | undefined): boolean {
  if (!a || !b) {
    return false;
  }
  return a.work_ref_kind === b.work_ref_kind && a.work_ref_key === b.work_ref_key;
}

export function isValidNativeWorkId(value: string): boolean {
  return NATIVE_UUID_RE.test(value);
}

function hasControlCharacter(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i);
    if (code <= 0x1f || code === 0x7f) {
      return true;
    }
  }
  return false;
}

function isValidGithubHost(host: string): boolean {
  return (
    Boolean(host)
    && GITHUB_HOST_RE.test(host)
    && !host.startsWith('.')
    && !host.endsWith('.')
    && !host.startsWith('-')
    && !host.endsWith('-')
    && !host.includes('..')
    && (host === 'localhost' || host.includes('.'))
  );
}

function isValidGithubSegment(segment: string): boolean {
  return (
    Boolean(segment)
    && GITHUB_SEGMENT_RE.test(segment)
    && segment !== '.'
    && segment !== '..'
    && !segment.endsWith('.git')
    && !segment.includes('..')
  );
}

/**
 * Normalize `<host>/<owner>/<repo>#<number>` to lowercase.
 * Rejects raw URLs, whitespace, control characters, `.git` suffixes,
 * traversal segments, zero/leading-zero numbers, and query strings.
 */
export function canonicalizeGithubIssueKey(raw: string): string | null {
  if (hasControlCharacter(raw)) {
    return null;
  }
  const trimmed = raw.trim();
  if (!trimmed || trimmed.includes('://') || trimmed.includes('?') || trimmed.includes('&') || /\s/.test(trimmed)) {
    return null;
  }
  const hashIndex = trimmed.indexOf('#');
  if (hashIndex === -1 || trimmed.indexOf('#', hashIndex + 1) !== -1) {
    return null;
  }
  const repoPart = trimmed.slice(0, hashIndex);
  const numberPart = trimmed.slice(hashIndex + 1);
  if (!POSITIVE_INT_RE.test(numberPart)) {
    return null;
  }
  const segments = repoPart.split('/');
  if (segments.length !== 3) {
    return null;
  }
  const [rawHost, rawOwner, rawRepo] = segments;
  const host = rawHost.toLowerCase();
  const owner = rawOwner.toLowerCase();
  const repo = rawRepo.toLowerCase();
  if (!isValidGithubHost(host) || !isValidGithubSegment(owner) || !isValidGithubSegment(repo)) {
    return null;
  }
  return `${host}/${owner}/${repo}#${numberPart}`;
}

export function parseGithubIssueKey(key: string): ParsedGithubIssueKey | null {
  const canonical = canonicalizeGithubIssueKey(key);
  if (!canonical) {
    return null;
  }
  const [repoPart, numberPart] = canonical.split('#');
  const [host, owner, repo] = repoPart.split('/');
  const number = Number.parseInt(numberPart, 10);
  if (!Number.isSafeInteger(number) || number <= 0) {
    return null;
  }
  return { host, owner, repo, number };
}

export function makeGithubIssueKey(host: string, owner: string, repo: string, number: number): string {
  const normalized = canonicalizeGithubIssueKey(`${host}/${owner}/${repo}#${number}`);
  return normalized ?? `${host.toLowerCase()}/${owner.toLowerCase()}/${repo.toLowerCase()}#${number}`;
}

export function parseWorkRef(raw: string): WorkRef | null {
  const colonIndex = raw.indexOf(':');
  if (colonIndex === -1) {
    return null;
  }
  const kind = raw.slice(0, colonIndex);
  const key = raw.slice(colonIndex + 1);
  if (kind === 'native' && isValidNativeWorkId(key)) {
    return { work_ref_kind: 'native', work_ref_key: key };
  }
  if (kind === 'github_issue') {
    const canonical = canonicalizeGithubIssueKey(key);
    return canonical ? { work_ref_kind: 'github_issue', work_ref_key: canonical } : null;
  }
  return null;
}

export function formatWorkRefShortLabel(ref: WorkRef): string {
  if (ref.work_ref_kind === 'native') {
    return `native:${ref.work_ref_key}`;
  }
  const parsed = parseGithubIssueKey(ref.work_ref_key);
  if (!parsed) {
    return `GitHub · ${ref.work_ref_key}`;
  }
  return `GitHub · ${parsed.owner}/${parsed.repo}#${parsed.number}`;
}

export function githubIssueExternalUrl(key: string): string | null {
  const parsed = parseGithubIssueKey(key);
  if (!parsed) {
    return null;
  }
  return `https://${parsed.host}/${parsed.owner}/${parsed.repo}/issues/${parsed.number}`;
}

/**
 * Deterministic editable prompt prefill for Flow B (Coding Agent dispatch).
 * External text is strictly placed in an editable field requiring explicit
 * human confirmation to prevent silent prompt injection.
 */
export function buildWorkDispatchPrompt(params: {
  ref: WorkRef;
  title: string;
  description?: string | null;
}): string {
  const lines = [
    `WorkRef: ${formatWorkRef(params.ref)}`,
    `Title: ${params.title}`,
  ];
  const body = params.description?.trim();
  if (body) {
    lines.push('', body);
  }
  return lines.join('\n');
}
