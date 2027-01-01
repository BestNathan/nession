import { describe, expect, it } from 'vitest';
import {
  buildWorkDispatchPrompt,
  canonicalizeGithubIssueKey,
  formatWorkRef,
  formatWorkRefShortLabel,
  githubIssueExternalUrl,
  isValidNativeWorkId,
  parseGithubIssueKey,
  parseWorkRef,
  renderWorkPromptTemplate,
} from '../../model/workRef';

const NATIVE_ID = 'work-12345678-1234-4234-8234-1234567890ab';

describe('WorkRef canonicalization', () => {
  it('normalizes valid github_issue keys to lowercase', () => {
    expect(canonicalizeGithubIssueKey('GitHub.COM/BestNathan/Nession#2541')).toBe(
      'github.com/bestnathan/nession#2541',
    );
    expect(parseGithubIssueKey('LOCALHOST/Team/App#7')).toEqual({
      host: 'localhost',
      owner: 'team',
      repo: 'app',
      number: 7,
    });
  });

  it('rejects raw URLs, whitespace, control characters, and malformed numbers', () => {
    const bad = [
      '',
      'https://github.com/BestNathan/nession/issues/2541',
      'github.com/owner/repo#0',
      'github.com/owner/repo#01',
      'github.com/owner/repo#-1',
      'github.com/owner/repo.git#12',
      'github.com/owner/../repo#12',
      'github.com/owner/repo#12?x=1',
      'github.com/owner/repo#12\n',
      'no-dot/owner/repo#12',
    ];
    for (const raw of bad) {
      expect(canonicalizeGithubIssueKey(raw), raw).toBeNull();
    }
  });

  it('validates native IDs and formats canonical refs', () => {
    expect(isValidNativeWorkId(NATIVE_ID)).toBe(true);
    expect(isValidNativeWorkId('work-bad')).toBe(false);
    expect(parseWorkRef(`native:${NATIVE_ID}`)).toEqual({
      work_ref_kind: 'native',
      work_ref_key: NATIVE_ID,
    });
    expect(parseWorkRef('github_issue:GitHub.com/Org/Repo#42')).toEqual({
      work_ref_kind: 'github_issue',
      work_ref_key: 'github.com/org/repo#42',
    });
    expect(
      formatWorkRef({ work_ref_kind: 'github_issue', work_ref_key: 'github.com/org/repo#42' }),
    ).toBe('github_issue:github.com/org/repo#42');
    expect(
      formatWorkRefShortLabel({ work_ref_kind: 'github_issue', work_ref_key: 'github.com/org/repo#42' }),
    ).toBe('GitHub · org/repo#42');
    expect(githubIssueExternalUrl('github.com/org/repo#42')).toBe(
      'https://github.com/org/repo/issues/42',
    );
  });

  it('builds minimal reference-first prompts for github_issue and native without leaking body text', () => {
    const sentinel = 'SECRET_BODY_SENTINEL_5879';
    const hugeBody = `${sentinel}\n${'x'.repeat(12 * 1024)}`;

    const ghPrompt = buildWorkDispatchPrompt({
      ref: { work_ref_kind: 'github_issue', work_ref_key: 'github.com/org/repo#42' },
      title: 'Fix scroll\n  regression',
      description: hugeBody,
    });
    expect(ghPrompt).toBe(
      'GitHub Issue: org/repo#42\nTitle: Fix scroll regression\nFetch full details and comments via: gh issue view 42 --repo org/repo --comments',
    );
    expect(ghPrompt).not.toContain(sentinel);
    expect(ghPrompt.length).toBeLessThan(256);

    const ghePrompt = buildWorkDispatchPrompt({
      ref: { work_ref_kind: 'github_issue', work_ref_key: 'ghe.example.com/acme/app#7' },
      title: 'Enterprise issue',
      description: hugeBody,
    });
    expect(ghePrompt).toBe(
      'GitHub Issue: ghe.example.com/acme/app#7\nTitle: Enterprise issue\nFetch full details and comments via: gh issue view 7 --repo ghe.example.com/acme/app --comments',
    );

    const nativePrompt = buildWorkDispatchPrompt({
      ref: { work_ref_kind: 'native', work_ref_key: NATIVE_ID },
      title: 'Track rollout',
      description: hugeBody,
    });
    expect(nativePrompt).toBe(
      `Work: native:${NATIVE_ID}\nTitle: Track rollout\nFetch full details via MCP tool nession_server_work_get (work_id: "${NATIVE_ID}").`,
    );
    expect(nativePrompt).not.toContain(sentinel);
    expect(nativePrompt.length).toBeLessThan(256);
  });

  it('renders custom templates with all 7 placeholders and strips inapplicable variables', () => {
    const tpl = 'kind={{work_kind}}\nref={{work_ref}}\ntitle={{title}}\nrepo={{repo}}\nnum={{issue_number}}\nid={{work_id}}';
    expect(
      renderWorkPromptTemplate(tpl, {
        ref: { work_ref_kind: 'github_issue', work_ref_key: 'github.com/Org/Repo#99' },
        title: 'Task',
      }),
    ).toBe('kind=github_issue\nref=github_issue:github.com/org/repo#99\ntitle=Task\nrepo=org/repo\nnum=99\nid=');

    expect(
      renderWorkPromptTemplate(tpl, {
        ref: { work_ref_kind: 'native', work_ref_key: NATIVE_ID },
        title: 'Native task',
      }),
    ).toBe(`kind=native\nref=native:${NATIVE_ID}\ntitle=Native task\nrepo=\nnum=\nid=${NATIVE_ID}`);

    expect(
      renderWorkPromptTemplate('Intro.\n\n{{work}}\n\n{{repo}}\n{{issue_number}}\n{{work_id}}\n\nOutro.', {
        ref: null,
      }),
    ).toBe('Intro.\n\nOutro.');
  });
});
