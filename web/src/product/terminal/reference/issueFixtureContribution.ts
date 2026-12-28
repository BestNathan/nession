import type { ComponentType } from 'react';
import type {
  ReferenceContext,
  ReferenceDiscovery,
  ReferenceViewProps,
  TerminalReferenceContribution,
  VerificationResult,
} from './types';

export interface IssueFixtureVerifierRequest {
  readonly repoKey: string;
  readonly issueNumber: number;
}

export type IssueFixtureVerifier = (
  request: IssueFixtureVerifierRequest,
  signal: AbortSignal,
) => Promise<
  | { status: 'confirmed'; kind: 'issue' | 'pull_request'; title: string; state: string; url?: string }
  | { status: 'rejected'; reason: string }
  | { status: 'unknown'; reason: string }
>;

export interface IssueFixtureMatchData {
  readonly repoKey: string;
  readonly issueNumber: number;
  readonly kind?: 'issue' | 'pull_request';
  readonly title?: string;
  readonly state?: string;
  readonly url?: string;
}

const ISSUE_TOKEN_PATTERN = /(?:^|[\s(['"<])#(\d{1,7})(?=$|[\s)'".,;:!?\]>])/g;

/**
 * Deterministic autonomous domain-discovery contribution for #4899-style
 * issue references (#4877 SC-03, SC-10).
 *
 * - NOT a real GitHub provider (no network calls, no GitHub API credentials).
 * - Requires a single unambiguous `context.scope.repoKey` and an injected
 *   authorized verifier service.
 * - Never sends raw Terminal output to the verifier — only `{ repoKey, issueNumber }`.
 * - Only publishes a confirmed Match when the verifier confirms existence.
 */
export function createIssueFixtureContribution(
  verifier: IssueFixtureVerifier,
  viewComponent: ComponentType<ReferenceViewProps<unknown>>,
): TerminalReferenceContribution {
  return {
    capabilityId: 'issue-fixture',
    label: 'Issue',
    description: 'Verified repository issue reference',
    participates(context: ReferenceContext): boolean {
      // Must have a single unambiguous configured repository identity.
      const repoKey = context.scope.repoKey?.trim();
      return Boolean(repoKey && !repoKey.includes(',') && repoKey.includes('/'));
    },
    recognize(content, context): readonly ReferenceDiscovery[] {
      const repoKey = context.scope.repoKey?.trim();
      if (!repoKey || repoKey.includes(',') || !repoKey.includes('/')) {
        return [];
      }
      const discoveries: ReferenceDiscovery[] = [];
      ISSUE_TOKEN_PATTERN.lastIndex = 0;
      let match: RegExpExecArray | null;
      while ((match = ISSUE_TOKEN_PATTERN.exec(content.line.text)) !== null) {
        const digits = match[1];
        if (!digits) { continue; }
        const issueNumber = Number.parseInt(digits, 10);
        if (!Number.isFinite(issueNumber) || issueNumber <= 0) { continue; }
        const raw = `#${digits}`;
        const start = match.index + match[0].indexOf(raw);
        const end = start + raw.length;
        const data: IssueFixtureMatchData = { repoKey, issueNumber };
        discoveries.push({
          capabilityId: 'issue-fixture',
          source: 'content',
          target: {
            kind: 'issue',
            identity: `${repoKey}#${issueNumber}`,
            label: `${repoKey}#${issueNumber}`,
            data,
          },
          span: {
            buffer: content.line.buffer,
            generation: content.line.generation,
            logicalLineId: content.line.logicalLineId,
            revision: content.line.revision,
            startBufferLine: content.line.startBufferLine,
            endBufferLine: content.line.endBufferLine,
            start,
            end,
          },
          viewId: 'issue-fixture:detail',
          title: `Issue #${issueNumber}`,
          summary: repoKey,
          data,
          verification: 'pending',
        });
      }
      return discoveries;
    },
    async verify(discovery, _context, signal): Promise<VerificationResult> {
      const data = discovery.data as IssueFixtureMatchData;
      try {
        const result = await verifier(
          { repoKey: data.repoKey, issueNumber: data.issueNumber },
          signal,
        );
        if (result.status !== 'confirmed') {
          return { status: result.status };
        }
        const verifiedData: IssueFixtureMatchData = {
          repoKey: data.repoKey,
          issueNumber: data.issueNumber,
          kind: result.kind,
          title: result.title,
          state: result.state,
          ...(result.url ? { url: result.url } : {}),
        };
        return {
          status: 'confirmed',
          target: {
            kind: result.kind,
            identity: `${data.repoKey}#${data.issueNumber}`,
            label: `${result.kind === 'pull_request' ? 'PR' : 'Issue'} #${data.issueNumber}`,
            data: verifiedData,
          },
          title: `${result.kind === 'pull_request' ? 'PR' : 'Issue'} #${data.issueNumber}`,
          summary: result.title,
          data: verifiedData,
        };
      } catch {
        // Network/permission/unexpected errors are unknown, never rejected or confirmed.
        return { status: 'unknown' };
      }
    },
    views: [{
      id: 'issue-fixture:detail',
      label: 'Issue',
      description: 'Inspect verified repository issue',
      render: viewComponent,
    }],
  };
}
