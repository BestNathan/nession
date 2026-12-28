import type {
  PathCandidateHints,
  ReferenceContext,
  ReferenceDiscovery,
  ReferenceMatch,
  TerminalReferenceContribution,
} from '@/product/terminal/reference';
import { claudeCodeApi } from './ClaudeCodePlugin';
import { CLAUDE_CODE_ID } from './identity';
import {
  matchClaudeConfigPath,
  summarizeClaudeConfigContent,
} from './model/configFocus';
import {
  ClaudeReferenceView,
  type ClaudeMatchData,
  type ClaudeResolvedData,
} from './components/ClaudeReferenceView';

const DEFAULT_SECTIONS = summarizeClaudeConfigContent('{}');

function isClaudeMatchData(value: unknown): value is ClaudeMatchData {
  return Boolean(value && typeof value === 'object' && 'configScope' in value && 'relativePath' in value);
}

/**
 * Claude Code contribution to Terminal Reference discovery (#4877).
 *
 * Emits `target.kind: 'file'` with the same normalized path identity as Files
 * so `~/.claude/settings.json` merges into ONE TerminalReference carrying both
 * peer matches in Hover Picker and Capsule `+ -> References`.
 */
export const claudeCodeReferenceContribution: TerminalReferenceContribution = {
  capabilityId: CLAUDE_CODE_ID,
  label: 'Claude Code',
  description: 'Inspect Claude configuration & sections',
  participates(context: ReferenceContext): boolean {
    return context.capabilityStates?.[CLAUDE_CODE_ID] !== 'unavailable';
  },
  match(candidate, context): readonly ReferenceDiscovery[] {
    if (candidate.kind !== 'path') {
      return [];
    }
    const hints = candidate.hints as PathCandidateHints;
    const matched = matchClaudeConfigPath(hints.normalizedPath);
    if (!matched) {
      return [];
    }
    const data: ClaudeMatchData = {
      rawPath: hints.rawPath,
      normalizedPath: hints.normalizedPath,
      configScope: matched.scope,
      relativePath: matched.relativePath,
      label: matched.label,
    };
    const provisional = !hints.isAbsolute && !hints.isHomePath;
    const identity = !provisional
      ? `${context.scope.sourceId ?? context.scope.agentId}:${hints.normalizedPath}`
      : undefined;
    return [{
      capabilityId: CLAUDE_CODE_ID,
      source: 'candidate',
      target: {
        kind: 'file',
        ...(identity ? { identity } : {}),
        label: hints.rawPath,
        provisional,
        data,
      },
      span: candidate.span,
      viewId: `${CLAUDE_CODE_ID}:config`,
      title: `Claude ${matched.label}`,
      summary: `${matched.scope === 'global' ? 'User' : 'Project'} · ${matched.relativePath}`,
      data,
      verification: 'confirmed',
    }];
  },
  views: [{
    id: `${CLAUDE_CODE_ID}:config`,
    label: 'Claude Code',
    description: 'Configuration scope & sections',
    async resolve(
      match: ReferenceMatch,
      context: ReferenceContext,
      signal: AbortSignal,
    ): Promise<ClaudeResolvedData> {
      const payload = isClaudeMatchData(match.data) ? match.data : null;
      if (!payload) {
        return { available: false, reason: 'Invalid Claude configuration target.', sections: DEFAULT_SECTIONS };
      }
      const list = await claudeCodeApi.claudeCodeList({
        agent_id: context.scope.agentId,
        scope: payload.configScope,
        ...(payload.configScope === 'project' ? { session_id: context.scope.sessionId } : {}),
      });
      if (signal.aborted) {
        return { available: false, reason: 'Cancelled.', sections: DEFAULT_SECTIONS };
      }
      if (!list.available) {
        return {
          available: false,
          reason: `Claude ${payload.configScope} configuration is not available on this Agent.`,
          sections: DEFAULT_SECTIONS,
        };
      }
      const found = list.categories
        .flatMap((cat) => cat.files)
        .find((file) => file.path === payload.relativePath || file.path.endsWith(`/${payload.relativePath}`));
      if (!found) {
        return {
          available: false,
          reason: `${payload.relativePath} was not found in Claude ${payload.configScope} configuration.`,
          sections: DEFAULT_SECTIONS,
        };
      }
      const read = await claudeCodeApi.claudeCodeRead({
        agent_id: context.scope.agentId,
        scope: payload.configScope,
        ...(payload.configScope === 'project' ? { session_id: context.scope.sessionId } : {}),
        path: found.path,
        offset: 0,
      });
      if (signal.aborted || 'error' in read) {
        return { available: true, sections: DEFAULT_SECTIONS };
      }
      return {
        available: true,
        sections: summarizeClaudeConfigContent(read.content),
      };
    },
    render: ClaudeReferenceView,
  }],
};
