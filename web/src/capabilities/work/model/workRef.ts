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

export const WORK_PLACEHOLDER = '{{work}}';
export const WORK_REF_PLACEHOLDER = '{{work_ref}}';
export const WORK_KIND_PLACEHOLDER = '{{work_kind}}';
export const WORK_TITLE_PLACEHOLDER = '{{title}}';
export const WORK_REPO_PLACEHOLDER = '{{repo}}';
export const WORK_ISSUE_NUMBER_PLACEHOLDER = '{{issue_number}}';
export const WORK_ID_PLACEHOLDER = '{{work_id}}';

const WORK_TEMPLATE_PLACEHOLDERS = [
  WORK_PLACEHOLDER,
  WORK_REF_PLACEHOLDER,
  WORK_KIND_PLACEHOLDER,
  WORK_TITLE_PLACEHOLDER,
  WORK_REPO_PLACEHOLDER,
  WORK_ISSUE_NUMBER_PLACEHOLDER,
  WORK_ID_PLACEHOLDER,
] as const;

function collapseSingleLine(input: string | null | undefined): string {
  if (!input) {
    return '';
  }
  return input.trim().split(/\s+/).filter(Boolean).join(' ');
}

function collapseExcessBlankLines(input: string): string {
  const normalized = input
    .split(/\r?\n/)
    .map((line) => (line.trim().length === 0 ? '' : line.trimEnd()))
    .join('\n');
  return normalized.replace(/\n{3,}/g, '\n\n').trim();
}

function githubRepoSlug(host: string, owner: string, repo: string): string {
  return host.toLowerCase() === 'github.com'
    ? `${owner}/${repo}`
    : `${host}/${owner}/${repo}`;
}

function normalizeNativeWorkId(refKey: string): string {
  const trimmed = refKey.trim();
  return trimmed.startsWith('native:') ? trimmed.slice('native:'.length) : trimmed;
}

/**
 * Deterministic minimal reference-first prompt prefill shared with Rust
 * `PromptComposer::render_work_context` (#5879).
 *
 * Full external GitHub Issue bodies and unbounded Native Work descriptions are
 * NEVER inlined into initial prompts; Coding Agents fetch details on demand.
 */
export function buildWorkDispatchPrompt(params: {
  ref: WorkRef;
  title?: string | null;
  description?: string | null;
}): string {
  // Intentionally ignore `params.description` to guarantee zero body dumping.
  void params.description;
  const singleLineTitle = collapseSingleLine(params.title);
  const lines: string[] = [];

  if (params.ref.work_ref_kind === 'github_issue') {
    const parsed = parseGithubIssueKey(params.ref.work_ref_key);
    if (parsed) {
      const repoSlug = githubRepoSlug(parsed.host, parsed.owner, parsed.repo);
      lines.push(`GitHub Issue: ${repoSlug}#${parsed.number}`);
      if (singleLineTitle) {
        lines.push(`Title: ${singleLineTitle}`);
      }
      lines.push(
        `Fetch full details and comments via: gh issue view ${parsed.number} --repo ${repoSlug} --comments`,
      );
    } else {
      lines.push(`GitHub Issue: ${params.ref.work_ref_key.trim()}`);
      if (singleLineTitle) {
        lines.push(`Title: ${singleLineTitle}`);
      }
    }
  } else {
    const workId = normalizeNativeWorkId(params.ref.work_ref_key);
    lines.push(`Work: native:${workId}`);
    if (singleLineTitle) {
      lines.push(`Title: ${singleLineTitle}`);
    }
    lines.push(
      `Fetch full details via MCP tool nession_server_work_get (work_id: "${workId}").`,
    );
  }

  return lines.join('\n');
}

/**
 * Render a custom Work prompt template using the canonical 7 placeholders
 * (`{{work}}`, `{{work_ref}}`, `{{work_kind}}`, `{{title}}`, `{{repo}}`,
 * `{{issue_number}}`, `{{work_id}}`), cleanly stripping inapplicable variables
 * and collapsing extra blank lines (#5879).
 */
export function renderWorkPromptTemplate(
  template: string,
  params: {
    ref?: WorkRef | null;
    title?: string | null;
    description?: string | null;
  },
): string {
  const base = template.trim();
  const hasPlaceholder = WORK_TEMPLATE_PLACEHOLDERS.some((p) => base.includes(p));

  if (!params.ref) {
    if (!hasPlaceholder) {
      return base;
    }
    let stripped = base;
    for (const placeholder of WORK_TEMPLATE_PLACEHOLDERS) {
      stripped = stripped.split(placeholder).join('');
    }
    return collapseExcessBlankLines(stripped);
  }

  const block = buildWorkDispatchPrompt({
    ref: params.ref,
    title: params.title,
    description: params.description,
  });
  if (!hasPlaceholder) {
    return base ? `${base}\n\n${block}` : block;
  }

  const singleLineTitle = collapseSingleLine(params.title);
  let workRef = formatWorkRef(params.ref);
  let repo = '';
  let issueNumber = '';
  let workId = '';

  if (params.ref.work_ref_kind === 'github_issue') {
    const parsed = parseGithubIssueKey(params.ref.work_ref_key);
    if (parsed) {
      repo = githubRepoSlug(parsed.host, parsed.owner, parsed.repo);
      issueNumber = String(parsed.number);
      workRef = `github_issue:${parsed.host}/${parsed.owner}/${parsed.repo}#${parsed.number}`;
    }
  } else {
    workId = normalizeNativeWorkId(params.ref.work_ref_key);
    workRef = `native:${workId}`;
  }

  const rendered = base
    .split(WORK_PLACEHOLDER).join(block)
    .split(WORK_REF_PLACEHOLDER).join(workRef)
    .split(WORK_KIND_PLACEHOLDER).join(params.ref.work_ref_kind)
    .split(WORK_TITLE_PLACEHOLDER).join(singleLineTitle)
    .split(WORK_REPO_PLACEHOLDER).join(repo)
    .split(WORK_ISSUE_NUMBER_PLACEHOLDER).join(issueNumber)
    .split(WORK_ID_PLACEHOLDER).join(workId);

  return collapseExcessBlankLines(rendered);
}
