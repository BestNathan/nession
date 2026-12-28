import { describe, expect, it, vi } from 'vitest';
import type { PluginSurface } from '@/platform/socket/types';
import { resolveAiResourcesState, agentSupportsAiResources } from '../../identity';
import { filterSkillGroups, skillAdapterLabel, skillShareModeLabel } from '../../skillsModel';
import { filterMcpGroups, mcpAdapterLabel, mcpTransportLabel } from '../../mcpConfigModel';
import { SkillsPlugin, type SkillGroup } from '../../SkillsPlugin';
import { McpConfigPlugin, type McpGroup } from '../../McpConfigPlugin';

function makeSurface(reply: unknown = { ok: true }) {
  const request = vi.fn(async () => reply);
  const surface: PluginSurface = {
    protocols: {} as PluginSurface['protocols'],
    connectionState: 'connected',
    subscribe: () => () => {},
    onBinary: () => () => {},
    waitForConnection: async () => {},
    onConnectionStateChange: () => () => {},
    send: () => {},
    request: request as PluginSurface['request'],
  };
  return { surface, request };
}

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

describe('Independent Skills and MCP models & labels', () => {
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
    expect(filterSkillGroups(skillGroups, 'claude', '')).toHaveLength(1);
    expect(filterSkillGroups(skillGroups, 'agy', 'review')).toHaveLength(0);
    expect(filterSkillGroups(skillGroups, 'all', 'nonexistent')).toHaveLength(0);
  });

  it('filters MCP strictly by source and endpoint/name query', () => {
    expect(filterMcpGroups(mcpGroups, 'codex', 'docs.example')).toHaveLength(1);
    expect(filterMcpGroups(mcpGroups, 'codex', '')).toHaveLength(1);
    expect(filterMcpGroups(mcpGroups, 'claude', 'docs')).toHaveLength(0);
    expect(filterMcpGroups(mcpGroups, 'all', 'missing')).toHaveLength(0);
  });

  it('formats all Skill and MCP adapter/mode/transport labels', () => {
    expect(skillAdapterLabel('global')).toBe('Global');
    expect(skillAdapterLabel('claude')).toBe('Claude');
    expect(skillAdapterLabel('codex')).toBe('Codex');
    expect(skillAdapterLabel('agy')).toBe('AGY');
    expect(skillShareModeLabel('original')).toBe('Original');
    expect(skillShareModeLabel('native')).toBe('Native');
    expect(skillShareModeLabel('symlink')).toBe('Symlink');
    expect(skillShareModeLabel('copy')).toBe('Copy');
    expect(mcpAdapterLabel('global')).toBe('Global (Nession)');
    expect(mcpAdapterLabel('claude')).toBe('Claude');
    expect(mcpAdapterLabel('codex')).toBe('Codex');
    expect(mcpAdapterLabel('agy')).toBe('AGY');
    expect(mcpTransportLabel('stdio')).toBe('stdio');
    expect(mcpTransportLabel('http')).toBe('HTTP');
    expect(mcpTransportLabel('sse')).toBe('SSE');
  });
});

describe('SkillsPlugin transport contract', () => {
  it('routes all 12 methods and guards disconnected and superseded installs', async () => {
    const plugin = new SkillsPlugin();
    expect(() => plugin.listAdapters({ session_id: 's', expected_instance_id: 'i' })).toThrow(/not connected/);
    const first = makeSurface();
    const releaseFirst = plugin.install(first.surface);
    const second = makeSurface();
    const releaseSecond = plugin.install(second.surface);
    releaseFirst();

    await plugin.listAdapters({ session_id: 's', expected_instance_id: 'i' });
    await plugin.listSkills({ session_id: 's', expected_instance_id: 'i' });
    await plugin.getSkill({ session_id: 's', expected_instance_id: 'i', skill_instance_id: 'k' });
    await plugin.installSkill({
      session_id: 's',
      expected_instance_id: 'i',
      adapter: 'global',
      source: { kind: 'inline', name: 'x', description: 'd', skill_md: '' },
    });
    await plugin.updateSkill({
      session_id: 's',
      expected_instance_id: 'i',
      skill_instance_id: 'k',
      expected_revision: 'r1',
      skill_md: 'm',
      confirm_external: true,
    });
    await plugin.removeSkill({
      session_id: 's',
      expected_instance_id: 'i',
      skill_instance_id: 'k',
      expected_revision: 'r1',
      confirm_external: true,
    });
    await plugin.listFiles({ session_id: 's', expected_instance_id: 'i', skill_instance_id: 'k' });
    await plugin.readFile({
      session_id: 's',
      expected_instance_id: 'i',
      skill_instance_id: 'k',
      relative_path: 'SKILL.md',
    });
    await plugin.sharePreview({
      session_id: 's',
      expected_instance_id: 'i',
      source_instance_id: 'k',
      target_adapter: 'agy',
      requested_mode: 'auto',
    });
    await plugin.shareApply({
      session_id: 's',
      expected_instance_id: 'i',
      preview_token: 'pt',
      idempotency_key: 'ik',
    });
    await plugin.shareRemove({
      session_id: 's',
      expected_instance_id: 'i',
      skill_instance_id: 'k',
      expected_revision: 'r1',
    });
    await plugin.shareResync({
      session_id: 's',
      expected_instance_id: 'i',
      skill_instance_id: 'k',
      expected_revision: 'r1',
    });

    expect(first.request).not.toHaveBeenCalled();
    expect(second.request).toHaveBeenCalledTimes(12);
    releaseSecond();
    expect(() => plugin.listSkills({ session_id: 's', expected_instance_id: 'i' })).toThrow(/not connected/);
  });
});

describe('McpConfigPlugin transport contract', () => {
  it('routes all 10 methods and guards disconnected and superseded installs', async () => {
    const plugin = new McpConfigPlugin();
    expect(() => plugin.listAdapters({ session_id: 's', expected_instance_id: 'i' })).toThrow(/not connected/);
    const first = makeSurface();
    const releaseFirst = plugin.install(first.surface);
    const second = makeSurface();
    const releaseSecond = plugin.install(second.surface);
    releaseFirst();

    await plugin.listAdapters({ session_id: 's', expected_instance_id: 'i' });
    await plugin.listConfigs({ session_id: 's', expected_instance_id: 'i' });
    await plugin.getConfig({ session_id: 's', expected_instance_id: 'i', config_instance_id: 'm' });
    await plugin.createConfig({
      session_id: 's',
      expected_instance_id: 'i',
      adapter: 'global',
      definition: { name: 'd', transport: 'http', url: 'https://example.invalid', args: [], env_mutations: [], header_mutations: [] },
    });
    await plugin.updateConfig({
      session_id: 's',
      expected_instance_id: 'i',
      config_instance_id: 'm',
      expected_revision: 'r1',
      definition: { name: 'd', transport: 'http', url: 'https://example.invalid', args: [], env_mutations: [], header_mutations: [] },
      confirm_external: true,
    });
    await plugin.removeConfig({
      session_id: 's',
      expected_instance_id: 'i',
      config_instance_id: 'm',
      expected_revision: 'r1',
      confirm_external: true,
    });
    await plugin.sharePreview({
      session_id: 's',
      expected_instance_id: 'i',
      source_instance_id: 'm',
      target_adapter: 'codex',
    });
    await plugin.shareApply({
      session_id: 's',
      expected_instance_id: 'i',
      preview_token: 'pt',
      idempotency_key: 'ik',
      explicit_credentials: [],
    });
    await plugin.shareRemove({
      session_id: 's',
      expected_instance_id: 'i',
      config_instance_id: 'm',
      expected_revision: 'r1',
    });
    await plugin.shareResync({
      session_id: 's',
      expected_instance_id: 'i',
      config_instance_id: 'm',
      expected_revision: 'r1',
    });

    expect(first.request).not.toHaveBeenCalled();
    expect(second.request).toHaveBeenCalledTimes(10);
    releaseSecond();
    expect(() => plugin.listConfigs({ session_id: 's', expected_instance_id: 'i' })).toThrow(/not connected/);
  });
});
