import { UrlReferenceView, type UrlMatchData } from './components/UrlReferenceView';
import {
  isAllowedExternalUrl,
  type Osc8CandidateHints,
  type TerminalReferenceContribution,
  type UrlCandidateHints,
} from './types';

/**
 * Built-in lexical URL / OSC 8 reference contribution (#4877).
 *
 * Strictly allowlists `http:` and `https:` schemes only. Never performs
 * background fetches; navigation occurs solely on explicit user action.
 */
export const urlReferenceContribution: TerminalReferenceContribution = {
  capabilityId: 'url',
  label: 'URL',
  description: 'Inspect and open http/https link',
  match(candidate) {
    if (candidate.kind === 'url') {
      const hints = candidate.hints as UrlCandidateHints;
      if (!isAllowedExternalUrl(hints.url)) {
        return [];
      }
      const data: UrlMatchData = {
        url: hints.url,
        protocol: hints.protocol,
        hostname: hints.hostname,
        sourceKind: 'url',
        label: candidate.raw,
      };
      return [{
        capabilityId: 'url',
        source: 'candidate',
        target: { kind: 'url', identity: hints.url, label: hints.hostname, data },
        span: candidate.span,
        viewId: 'url:inspect',
        title: hints.hostname,
        summary: hints.url,
        data,
        verification: 'confirmed',
      }];
    }
    if (candidate.kind === 'osc8') {
      const hints = candidate.hints as Osc8CandidateHints;
      if (!isAllowedExternalUrl(hints.uri)) {
        return [];
      }
      const data: UrlMatchData = {
        url: hints.uri,
        protocol: hints.protocol,
        hostname: hints.hostname,
        sourceKind: 'osc8',
        label: candidate.raw,
      };
      return [{
        capabilityId: 'url',
        source: 'candidate',
        target: { kind: 'url', identity: hints.uri, label: candidate.raw || hints.hostname, data },
        span: candidate.span,
        viewId: 'url:inspect',
        title: candidate.raw || hints.hostname,
        summary: hints.uri,
        data,
        verification: 'confirmed',
      }];
    }
    return [];
  },
  views: [{
    id: 'url:inspect',
    label: 'URL',
    description: 'Inspect destination without opening',
    render: UrlReferenceView,
  }],
};
