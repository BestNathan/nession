import { describe, expect, it } from 'vitest';
import { resolveAiResourcesState, agentSupportsAiResources } from '../../identity';
import { filterSkillGroups } from '../../skillsModel';
import { filterMcpGroups } from '../../mcpConfigModel';
import type { SkillGroup } from '../../SkillsPlugin';
import type { McpGroup } from '../../McpConfigPlugin';

describe('AI Resources identity & presence', () => {
  it('stays hidden on Agents without AI resource units when not open', () => {
    expect(agentSupportsAiResources(undefined)).toBe(false);
    expect(
      resolveAiResourcesState(
        { status: 'online', protocols: { provider: 'a', software_version: '1', protocols: {} } },
        { session_id: 'a:s1' },
        'files',
      ),
    ).toBe('unavailable');
  });

  it('becomes available when agent advertises agent.skills.list v1 or agent.mcp-config.list v1', () => {
    const agent = {
      status: 'online' as const,
      protocols: {
        provider: 'a',
        software_version: '1',
        protocols: { 'agent.skills.list': { versions: [1] } },
      },
    };
    expect(agentSupportsAiResources(agent)).toBe(true);
    expect(resolveAiResourcesState(agent, { session_id: 'a:s1' }, 'files')).toBe('available');
  });

  it('remains available while actively open so offline/no-session states render truthfully', () => {
    expect(resolveAiResourcesState(undefined, null, 'ai')).toBe('available');
  });
});

describe('Independent Skills and MCP filtering', () => {
  const skillGroups: SkillGroup[] = [
    {
      group_id: 'sg-1',
      name: 'review-go',
      description: 'Go code review',
      group_reason: 'independent',
      name_conflict: false,
      instances: [
        {
          instance_id: 's1',
          adapter: 'claude',
          name: 'review-go',
          description: 'Go code review',
          directory_path: '/home/dev/.claude/skills/review-go',
          mode: 'original',
          ownership: 'external',
          readable: true,
          writable: true,
          revision: 'r1',
          content_hash: 'h1',
          is_symlink: false,
          broken_symlink: false,
          malformed: false,
          dependent_count: 0,
          name_conflict: false,
          copy_out_of_sync: false,
          copy_modified_locally: false,
        },
      ],
    },
  ];

  const mcpGroups: McpGroup[] = [
    {
      group_id: 'mg-1',
      name: 'docs',
      group_reason: 'independent',
      name_conflict: false,
      instances: [
        {
          instance_id: 'm1',
          adapter: 'codex',
          name: 'docs',
          transport: 'http',
          config_path: '/home/dev/.codex/config.toml',
          format: 'toml',
          endpoint_preview: 'https://docs.example.invalid/mcp',
          ownership: 'external',
          readable: true,
          writable: true,
          revision: 'mr1',
          has_secrets: true,
          name_conflict: false,
          copy_out_of_sync: false,
          copy_modified_locally: false,
          dependent_count: 0,
        },
      ],
    },
  ];

  it('filters Skills strictly by source and search query', () => {
    expect(filterSkillGroups(skillGroups, 'claude', 'review')).toHaveLength(1);
    expect(filterSkillGroups(skillGroups, 'agy', 'review')).toHaveLength(0);
    expect(filterSkillGroups(skillGroups, 'all', 'nonexistent')).toHaveLength(0);
  });

  it('filters MCP strictly by source and endpoint/name query', () => {
    expect(filterMcpGroups(mcpGroups, 'codex', 'docs.example')).toHaveLength(1);
    expect(filterMcpGroups(mcpGroups, 'claude', 'docs')).toHaveLength(0);
    expect(filterMcpGroups(mcpGroups, 'all', 'missing')).toHaveLength(0);
  });
});
