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

  it('builds deterministic editable prompt prefill for Flow B', () => {
    const prompt = buildWorkDispatchPrompt({
      ref: { work_ref_kind: 'github_issue', work_ref_key: 'github.com/org/repo#42' },
      title: 'Fix scroll',
      description: 'Keep viewport stable.',
    });
    expect(prompt).toBe(
      'WorkRef: github_issue:github.com/org/repo#42\nTitle: Fix scroll\n\nKeep viewport stable.',
    );
  });
});
