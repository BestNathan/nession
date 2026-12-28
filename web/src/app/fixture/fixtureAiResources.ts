/**
 * Deterministic in-memory fixture stubs for AI Resource Management (`#3251`).
 *
 * Strictly gated on `?ai=` so existing canonical visual baselines never shift.
 * Provides separate Skills (`skillsApi`) and MCP (`mcpConfigApi`) stubs with
 * realistic multi-Harness data, conflicts, masked secrets, partial adapter
 * errors, offline/empty/no-session states, and Session-switch expiration hooks.
 */

import { ProtocolDirectory } from '@/platform/protocol';
import type { PluginSurface } from '@/platform/socket/types';
import type { Agent, Session } from '@/types';
import {
  mcpConfigApi,
  skillsApi,
  type McpAdapterInfo,
  type McpAdapterPartialError,
  type McpConfigAdaptersReply,
  type McpConfigCreateCall,
  type McpConfigCreateReply,
  type McpConfigDetail,
  type McpConfigGetReply,
  type McpConfigListReply,
  type McpConfigRemoveCall,
  type McpConfigRemoveReply,
  type McpConfigShareApplyCall,
  type McpConfigShareApplyReply,
  type McpConfigSharePreviewCall,
  type McpConfigSharePreviewReply,
  type McpConfigShareResyncCall,
  type McpConfigUpdateCall,
  type McpConfigUpdateReply,
  type McpGroup,
  type McpSharePreview,
  type SkillAdapterInfo,
  type SkillAdapterPartialError,
  type SkillDetail,
  type SkillGroup,
  type SkillSharePreview,
  type SkillsAdaptersReply,
  type SkillsFileReadReply,
  type SkillsFilesListReply,
  type SkillsGetReply,
  type SkillsInstallCall,
  type SkillsInstallReply,
  type SkillsListReply,
  type SkillsRemoveCall,
  type SkillsRemoveReply,
  type SkillsShareApplyCall,
  type SkillsShareApplyReply,
  type SkillsSharePreviewCall,
  type SkillsSharePreviewReply,
  type SkillsShareRemoveCall,
  type SkillsShareResyncCall,
  type SkillsUpdateCall,
  type SkillsUpdateReply,
} from '@/capabilities/ai-resources';

export type FixtureAiScenario =
  | 'ready'
  | 'partial'
  | 'offline'
  | 'empty'
  | 'no-session'
  | 'session-switch';

export function fixtureAiScenario(search: string): FixtureAiScenario | null {
  const raw = new URLSearchParams(search).get('ai');
  if (
    raw === 'ready' ||
    raw === 'partial' ||
    raw === 'offline' ||
    raw === 'empty' ||
    raw === 'no-session' ||
    raw === 'session-switch'
  ) {
    return raw;
  }
  return null;
}

const AI_PROTOCOL_UNITS: Record<string, { versions: number[] }> = Object.fromEntries(
  [
    'agent.skills.adapters',
    'agent.skills.list',
    'agent.skills.get',
    'agent.skills.install',
    'agent.skills.update',
    'agent.skills.remove',
    'agent.skills.files-list',
    'agent.skills.file-read',
    'agent.skills.share-preview',
    'agent.skills.share-apply',
    'agent.skills.share-remove',
    'agent.skills.share-resync',
    'agent.mcp-config.adapters',
    'agent.mcp-config.list',
    'agent.mcp-config.get',
    'agent.mcp-config.create',
    'agent.mcp-config.update',
    'agent.mcp-config.remove',
    'agent.mcp-config.share-preview',
    'agent.mcp-config.share-apply',
    'agent.mcp-config.share-remove',
    'agent.mcp-config.share-resync',
  ].map((u) => [u, { versions: [1] }]),
);

export function withFixtureAiResourcesSessions(sessions: Session[], search: string): Session[] {
  if (!fixtureAiScenario(search)) {
    return sessions;
  }
  return sessions.map((session) => ({
    ...session,
    instance_id: session.instance_id ?? `fixture-inst-${session.session_id}`,
  }));
}

export function withFixtureAiResourcesAgents(agents: Agent[], search: string): Agent[] {
  const scenario = fixtureAiScenario(search);
  if (!scenario) {
    return agents;
  }
  return agents.map((agent) => ({
    ...agent,
    status: scenario === 'offline' ? ('offline' as const) : agent.status,
    protocols: {
      provider: agent.agent_id,
      software_version: 'fixture',
      protocols: {
        ...(agent.protocols?.protocols ?? {}),
        ...AI_PROTOCOL_UNITS,
      },
    },
  }));
}

function makeSkillAdapters(partial: boolean): SkillAdapterInfo[] {
  return [
    {
      id: 'global',
      display_name: 'Global',
      status: 'available',
      root_path: '/home/dev/.agents/skills',
      readable: true,
      writable: true,
      native_discovers_global: false,
      supported_share_modes: ['symlink', 'copy'],
      note: 'Authorized user ~/.agents/skills/',
    },
    {
      id: 'claude',
      display_name: 'Claude',
      status: 'available',
      root_path: '/home/dev/.claude/skills',
      readable: true,
      writable: true,
      native_discovers_global: false,
      supported_share_modes: ['symlink', 'copy'],
    },
    {
      id: 'codex',
      display_name: 'Codex',
      status: 'read_only',
      root_path: '/home/dev/.agents/skills',
      readable: true,
      writable: false,
      native_discovers_global: true,
      supported_share_modes: ['native'],
      note: 'Natively discovers ~/.agents/skills/',
    },
    {
      id: 'agy',
      display_name: 'AGY',
      status: partial ? 'error' : 'available',
      root_path: '/home/dev/.gemini/config/skills',
      readable: !partial,
      writable: !partial,
      native_discovers_global: false,
      supported_share_modes: ['copy', 'symlink'],
      ...(partial ? { error: 'AGY skills root unavailable' } : {}),
    },
  ];
}

function makeMcpAdapters(partial: boolean): McpAdapterInfo[] {
  return [
    {
      id: 'global',
      display_name: 'Global (Nession)',
      status: 'available',
      config_path: '/home/dev/.config/nession/ai-mcp-definitions.json',
      format: 'json',
      readable: true,
      writable: true,
      is_nession_local_global: true,
      supported_transports: ['stdio', 'http', 'sse'],
      note: 'Optional Nession-local shared definitions',
    },
    {
      id: 'claude',
      display_name: 'Claude',
      status: 'available',
      config_path: '/home/dev/.claude.json',
      format: 'json',
      readable: true,
      writable: true,
      is_nession_local_global: false,
      supported_transports: ['stdio', 'http', 'sse'],
    },
    {
      id: 'codex',
      display_name: 'Codex',
      status: 'available',
      config_path: '/home/dev/.codex/config.toml',
      format: 'toml',
      readable: true,
      writable: true,
      is_nession_local_global: false,
      supported_transports: ['stdio', 'http'],
    },
    {
      id: 'agy',
      display_name: 'AGY',
      status: partial ? 'error' : 'available',
      config_path: '/home/dev/.gemini/config/mcp_config.json',
      format: 'json',
      readable: !partial,
      writable: !partial,
      is_nession_local_global: false,
      supported_transports: ['stdio', 'http'],
      ...(partial ? { error: 'AGY config unreadable' } : {}),
    },
  ];
}

function makeSkillItem(opts: {
  adapter: SkillAdapterInfo['id'];
  name: string;
  description: string;
  overrides?: Partial<SkillDetail['instance']>;
  affectedLocations?: SkillDetail['affected_locations'];
}): SkillDetail {
  const { adapter, name, description, overrides = {}, affectedLocations = [] } = opts;
  const root = adapter === 'global' ? '.agents' : adapter === 'agy' ? '.gemini/config' : `.${adapter}`;
  const path = `/home/dev/${root}/skills/${name}`;
  return {
    instance: {
      instance_id: `skill:${adapter}:${name}`,
      adapter,
      name,
      description,
      directory_path: path,
      resolved_path: path,
      mode: 'original',
      ownership: 'external',
      readable: true,
      writable: true,
      revision: `rev-${adapter}-${name}`,
      content_hash: `hash-${adapter}-${name}`,
      is_symlink: false,
      broken_symlink: false,
      malformed: false,
      dependent_count: affectedLocations.length,
      name_conflict: false,
      copy_out_of_sync: false,
      copy_modified_locally: false,
      ...overrides,
    },
    skill_md: `---\nname: ${name}\ndescription: ${description}\n---\n\n# ${name}\n`,
    dependent_bindings: [],
    affected_locations: affectedLocations,
    file_count: 1,
    total_bytes: 256,
  };
}

function seedSkills(): SkillDetail[] {
  return [
    makeSkillItem({ adapter: 'claude', name: 'review-go', description: 'Go code review checklist' }),
    makeSkillItem({
      adapter: 'global',
      name: 'coding-standards',
      description: 'Shared engineering conventions',
      overrides: {
        ownership: 'managed',
        provenance: {
          source_type: 'git_pinned',
          repo_url: 'https://example.invalid/coding-standards.git',
          commit_sha: '0123456789abcdef0123456789abcdef01234567',
        },
      },
      affectedLocations: [
        {
          instance_id: 'skill:codex:coding-standards',
          adapter: 'codex',
          directory_path: '/home/dev/.agents/skills/coding-standards',
          mode: 'native',
        },
      ],
    }),
    makeSkillItem({
      adapter: 'claude',
      name: 'code-review',
      description: 'Claude review rules',
      overrides: { name_conflict: true },
    }),
    makeSkillItem({
      adapter: 'global',
      name: 'code-review',
      description: 'Independent global review rules',
      overrides: { name_conflict: true },
    }),
  ];
}

function seedMcp(): McpConfigDetail[] {
  return [
    {
      instance: {
        instance_id: 'mcp:claude:docs',
        adapter: 'claude',
        name: 'docs',
        transport: 'http',
        config_path: '/home/dev/.claude.json',
        format: 'json',
        endpoint_preview: 'https://docs.example.invalid/mcp',
        ownership: 'external',
        readable: true,
        writable: true,
        revision: 'mcp-rev-docs-1',
        has_secrets: true,
        name_conflict: false,
        copy_out_of_sync: false,
        copy_modified_locally: false,
        dependent_count: 0,
      },
      definition: {
        name: 'docs',
        transport: 'http',
        args: [],
        url: 'https://docs.example.invalid/mcp',
        env_entries: [],
        header_entries: [
          { key: 'Authorization', is_secret: true, masked_preview: '••••••' },
          { key: 'X-Docs-Ref', is_secret: false, env_var_ref: 'DOCS_TOKEN', masked_preview: '${DOCS_TOKEN}' },
        ],
        preserved_extra_fields: ['timeout', 'alwaysLoad'],
      },
      dependent_bindings: [],
    },
    {
      instance: {
        instance_id: 'mcp:codex:local-files',
        adapter: 'codex',
        name: 'local-files',
        transport: 'stdio',
        config_path: '/home/dev/.codex/config.toml',
        format: 'toml',
        endpoint_preview: 'example-files',
        ownership: 'external',
        readable: true,
        writable: true,
        revision: 'mcp-rev-lf-1',
        has_secrets: false,
        name_conflict: false,
        copy_out_of_sync: false,
        copy_modified_locally: false,
        dependent_count: 0,
      },
      definition: {
        name: 'local-files',
        transport: 'stdio',
        command: 'example-files',
        args: ['--readonly'],
        env_entries: [],
        header_entries: [],
        preserved_extra_fields: [],
      },
      dependent_bindings: [],
    },
  ];
}

function buildSkillGroups(skills: SkillDetail[], partial: boolean): SkillGroup[] {
  const visible = partial ? skills.filter((s) => s.instance.adapter !== 'agy') : skills;
  return visible.map((d) => ({
    group_id: `sg-${d.instance.instance_id}`,
    name: d.instance.name,
    description: d.instance.description,
    group_reason: d.affected_locations.length > 0 ? 'shared_path' : 'independent',
    name_conflict: d.instance.name_conflict,
    instances:
      d.instance.name === 'coding-standards'
        ? [
            d.instance,
            {
              ...d.instance,
              instance_id: 'skill:codex:coding-standards',
              adapter: 'codex',
              mode: 'native',
              writable: false,
              source_instance_id: d.instance.instance_id,
            },
          ]
        : [d.instance],
  }));
}

function buildMcpGroups(entries: McpConfigDetail[], partial: boolean): McpGroup[] {
  const visible = partial ? entries.filter((e) => e.instance.adapter !== 'agy') : entries;
  return visible.map((d) => ({
    group_id: `mg-${d.instance.instance_id}`,
    name: d.instance.name,
    group_reason: 'independent',
    name_conflict: d.instance.name_conflict,
    instances: [d.instance],
  }));
}

interface FixtureAiState {
  partial: boolean;
  seq: number;
  skills: SkillDetail[];
  mcpEntries: McpConfigDetail[];
  skillPreviews: Map<string, { sessionId: string; instanceId: string; preview: SkillSharePreview; source: SkillDetail }>;
  mcpPreviews: Map<string, { sessionId: string; instanceId: string; preview: McpSharePreview; source: McpConfigDetail }>;
}

function handleSkillSharePreview(
  state: FixtureAiState,
  req: SkillsSharePreviewCall,
  sessionId: string,
  instanceId: string,
): SkillsSharePreviewReply {
  const src = state.skills.find((s) => s.instance.instance_id === req.source_instance_id);
  if (!src) {
    return {
      session_id: sessionId,
      instance_id: instanceId,
      ok: false,
      error: { kind: 'not_found', message: 'Source Skill not found' },
    };
  }
  const conflict = state.skills.some(
    (s) => s.instance.adapter === req.target_adapter && s.instance.name === src.instance.name,
  );
  const token = `pt-skill-${++state.seq}`;
  const resolvedMode =
    req.requested_mode === 'auto'
      ? req.target_adapter === 'agy'
        ? 'copy'
        : req.target_adapter === 'codex'
          ? 'native'
          : 'symlink'
      : req.requested_mode;
  const targetDir = req.target_adapter === 'global' ? 'agents' : req.target_adapter;
  const preview: SkillSharePreview = {
    preview_token: conflict ? '' : token,
    expires_at: new Date(Date.now() + 300_000).toISOString(),
    source_instance_id: src.instance.instance_id,
    source_adapter: src.instance.adapter,
    source_path: src.instance.directory_path,
    source_revision: src.instance.revision,
    target_adapter: req.target_adapter,
    target_path: `/home/dev/.${targetDir}/skills/${src.instance.name}`,
    requested_mode: req.requested_mode,
    resolved_mode: resolvedMode,
    requires_write: resolvedMode !== 'native',
    conflict,
    consequences: [`Shares '${src.instance.name}' via ${resolvedMode}. Original remains in place.`],
  };
  if (!conflict) {
    state.skillPreviews.set(token, { sessionId, instanceId, preview, source: src });
  }
  return { session_id: sessionId, instance_id: instanceId, ok: true, preview };
}

function handleSkillShareApply(
  state: FixtureAiState,
  req: SkillsShareApplyCall,
  sessionId: string,
  instanceId: string,
): SkillsShareApplyReply {
  const saved = state.skillPreviews.get(req.preview_token);
  if (!saved || saved.sessionId !== sessionId || saved.instanceId !== instanceId) {
    return {
      session_id: sessionId,
      instance_id: instanceId,
      ok: false,
      affected_locations: [],
      error: { kind: 'preview_token_expired', message: 'Preview token expired or mismatched' },
    };
  }
  state.skillPreviews.delete(req.preview_token);
  const shared: SkillDetail = {
    ...saved.source,
    instance: {
      ...saved.source.instance,
      instance_id: `skill:${saved.preview.target_adapter}:${saved.source.instance.name}`,
      adapter: saved.preview.target_adapter,
      directory_path: saved.preview.target_path ?? saved.source.instance.directory_path,
      mode: saved.preview.resolved_mode ?? 'symlink',
      is_symlink: saved.preview.resolved_mode === 'symlink',
      ownership: 'managed',
      revision: `rev-${++state.seq}`,
    },
  };
  state.skills = [...state.skills, shared];
  return {
    session_id: sessionId,
    instance_id: instanceId,
    ok: true,
    detail: shared,
    affected_locations: [],
    message: `Shared '${shared.instance.name}' to ${shared.instance.adapter}`,
  };
}

function handleSkillInstall(
  state: FixtureAiState,
  req: SkillsInstallCall,
  sessionId: string,
  instanceId: string,
): SkillsInstallReply {
  const name = req.source.kind === 'inline' ? req.source.name : (req.source.name ?? `git-skill-${++state.seq}`);
  const desc = req.source.kind === 'inline' ? req.source.description : 'Pinned Git skill';
  const created = makeSkillItem({
    adapter: req.adapter,
    name,
    description: desc,
    overrides: {
      ownership: 'managed',
      revision: `rev-${++state.seq}`,
      content_hash: `hash-${state.seq}`,
    },
  });
  state.skills = [...state.skills, created];
  return {
    session_id: sessionId,
    instance_id: instanceId,
    ok: true,
    detail: created,
    affected_locations: [],
    message: `Installed Skill '${name}'`,
  };
}

function handleSkillUpdate(
  state: FixtureAiState,
  req: SkillsUpdateCall,
  sessionId: string,
  instanceId: string,
): SkillsUpdateReply {
  const target = state.skills.find((s) => s.instance.instance_id === req.skill_instance_id);
  if (!target) {
    return {
      session_id: sessionId,
      instance_id: instanceId,
      ok: false,
      affected_locations: [],
      error: { kind: 'not_found', message: 'Skill not found' },
    };
  }
  const updated: SkillDetail = {
    ...target,
    instance: { ...target.instance, revision: `rev-${++state.seq}` },
    skill_md: req.skill_md ?? target.skill_md,
  };
  state.skills = state.skills.map((s) => (s.instance.instance_id === target.instance.instance_id ? updated : s));
  return {
    session_id: sessionId,
    instance_id: instanceId,
    ok: true,
    detail: updated,
    affected_locations: updated.affected_locations,
    message: `Updated '${updated.instance.name}'`,
  };
}

const SKILLS_HANDLERS: Record<
  string,
  (state: FixtureAiState, p: Record<string, unknown>, sessionId: string, instanceId: string) => unknown
> = {
  'server.skills.adapters': (state, _p, sessionId, instanceId): SkillsAdaptersReply => ({
    session_id: sessionId,
    instance_id: instanceId,
    ok: true,
    adapters: makeSkillAdapters(state.partial),
  }),
  'server.skills.list': (state, _p, sessionId, instanceId): SkillsListReply => {
    const partialErrors: SkillAdapterPartialError[] = state.partial
      ? [{ adapter: 'agy', kind: 'io_error', message: 'AGY skills root unavailable' }]
      : [];
    return {
      session_id: sessionId,
      instance_id: instanceId,
      ok: true,
      context_key: 'fixture-ctx',
      os_user: 'dev',
      adapters: makeSkillAdapters(state.partial),
      groups: buildSkillGroups(state.skills, state.partial),
      partial_errors: partialErrors,
    };
  },
  'server.skills.get': (state, p, sessionId, instanceId): SkillsGetReply => {
    const found = state.skills.find((s) => s.instance.instance_id === p.skill_instance_id);
    return found
      ? { session_id: sessionId, instance_id: instanceId, ok: true, detail: found }
      : { session_id: sessionId, instance_id: instanceId, ok: false, error: { kind: 'not_found', message: 'Skill not found' } };
  },
  'server.skills.files-list': (_state, _p, sessionId, instanceId): SkillsFilesListReply => ({
    session_id: sessionId,
    instance_id: instanceId,
    ok: true,
    files: [
      { relative_path: 'SKILL.md', is_dir: false, size_bytes: 256, is_symlink: false },
      { relative_path: 'references/guide.md', is_dir: false, size_bytes: 128, is_symlink: false },
    ],
  }),
  'server.skills.file-read': (_state, p, sessionId, instanceId): SkillsFileReadReply => ({
    session_id: sessionId,
    instance_id: instanceId,
    ok: true,
    relative_path: String(p.relative_path ?? 'SKILL.md'),
    content: '# Fixture file content\n',
    truncated: false,
    size_bytes: 23,
  }),
  'server.skills.install': (state, p, s, i) => handleSkillInstall(state, p as unknown as SkillsInstallCall, s, i),
  'server.skills.update': (state, p, s, i) => handleSkillUpdate(state, p as unknown as SkillsUpdateCall, s, i),
  'server.skills.share-preview': (state, p, s, i) => handleSkillSharePreview(state, p as unknown as SkillsSharePreviewCall, s, i),
  'server.skills.share-apply': (state, p, s, i) => handleSkillShareApply(state, p as unknown as SkillsShareApplyCall, s, i),
  'server.skills.remove': (state, p, sessionId, instanceId): SkillsRemoveReply => {
    const req = p as unknown as SkillsRemoveCall;
    state.skills = state.skills.filter((s) => s.instance.instance_id !== req.skill_instance_id);
    return { session_id: sessionId, instance_id: instanceId, ok: true, removed_link_only: false, message: 'Removed Skill' };
  },
  'server.skills.share-remove': (state, p, sessionId, instanceId): SkillsRemoveReply => {
    const req = p as unknown as SkillsShareRemoveCall;
    state.skills = state.skills.filter((s) => s.instance.instance_id !== req.skill_instance_id);
    return { session_id: sessionId, instance_id: instanceId, ok: true, removed_link_only: true, message: 'Removed link' };
  },
  'server.skills.share-resync': (state, p, sessionId, instanceId): SkillsUpdateReply => {
    const req = p as unknown as SkillsShareResyncCall;
    const found = state.skills.find((s) => s.instance.instance_id === req.skill_instance_id);
    return { session_id: sessionId, instance_id: instanceId, ok: Boolean(found), detail: found, affected_locations: [], message: 'Resynced' };
  },
};

function handleMcpCreate(
  state: FixtureAiState,
  req: McpConfigCreateCall,
  sessionId: string,
  instanceId: string,
): McpConfigCreateReply {
  const created: McpConfigDetail = {
    instance: {
      instance_id: `mcp:${req.adapter}:${req.definition.name}`,
      adapter: req.adapter,
      name: req.definition.name,
      transport: req.definition.transport,
      config_path: `/home/dev/.${req.adapter}/mcp.json`,
      format: req.adapter === 'codex' ? 'toml' : 'json',
      endpoint_preview: req.definition.transport === 'stdio' ? req.definition.command : req.definition.url,
      ownership: 'managed',
      readable: true,
      writable: true,
      revision: `mcp-rev-${++state.seq}`,
      has_secrets: false,
      name_conflict: false,
      copy_out_of_sync: false,
      copy_modified_locally: false,
      dependent_count: 0,
    },
    definition: {
      name: req.definition.name,
      transport: req.definition.transport,
      command: req.definition.command,
      args: req.definition.args,
      url: req.definition.url,
      env_entries: [],
      header_entries: [],
      preserved_extra_fields: [],
    },
    dependent_bindings: [],
  };
  state.mcpEntries = [...state.mcpEntries, created];
  return { session_id: sessionId, instance_id: instanceId, ok: true, detail: created, message: `Added MCP '${req.definition.name}'` };
}

function handleMcpUpdate(
  state: FixtureAiState,
  req: McpConfigUpdateCall,
  sessionId: string,
  instanceId: string,
): McpConfigUpdateReply {
  const target = state.mcpEntries.find((m) => m.instance.instance_id === req.config_instance_id);
  if (!target) {
    return { session_id: sessionId, instance_id: instanceId, ok: false, error: { kind: 'not_found', message: 'MCP entry not found' } };
  }
  const updated: McpConfigDetail = {
    ...target,
    instance: {
      ...target.instance,
      revision: `mcp-rev-${++state.seq}`,
      endpoint_preview: req.definition.transport === 'stdio' ? req.definition.command : req.definition.url,
    },
    definition: {
      ...target.definition,
      transport: req.definition.transport,
      command: req.definition.command,
      args: req.definition.args,
      url: req.definition.url,
    },
  };
  state.mcpEntries = state.mcpEntries.map((m) => (m.instance.instance_id === target.instance.instance_id ? updated : m));
  return { session_id: sessionId, instance_id: instanceId, ok: true, detail: updated, message: `Updated '${updated.instance.name}'` };
}

function handleMcpSharePreview(
  state: FixtureAiState,
  req: McpConfigSharePreviewCall,
  sessionId: string,
  instanceId: string,
): McpConfigSharePreviewReply {
  const src = state.mcpEntries.find((m) => m.instance.instance_id === req.source_instance_id);
  if (!src) {
    return { session_id: sessionId, instance_id: instanceId, ok: false, error: { kind: 'not_found', message: 'Source MCP entry not found' } };
  }
  const conflict = state.mcpEntries.some(
    (m) => m.instance.adapter === req.target_adapter && m.instance.name === src.instance.name,
  );
  const token = `pt-mcp-${++state.seq}`;
  const preview: McpSharePreview = {
    preview_token: conflict ? '' : token,
    expires_at: new Date(Date.now() + 300_000).toISOString(),
    source_instance_id: src.instance.instance_id,
    source_adapter: src.instance.adapter,
    source_revision: src.instance.revision,
    target_adapter: req.target_adapter,
    target_name: src.instance.name,
    target_path: req.target_adapter === 'codex' ? '/home/dev/.codex/config.toml' : `/home/dev/.${req.target_adapter}/mcp_config.json`,
    target_format: req.target_adapter === 'codex' ? 'toml' : 'json',
    rendered_preview:
      req.target_adapter === 'codex'
        ? `[mcp_servers.${src.instance.name}]\nurl = "${src.definition.url ?? ''}"`
        : JSON.stringify({ mcpServers: { [src.instance.name]: { url: src.definition.url } } }, null, 2),
    mapped_fields: ['url'],
    unmapped_fields: src.definition.preserved_extra_fields,
    excluded_credentials: src.definition.header_entries.filter((h) => h.is_secret).map((h) => `header.${h.key}`),
    missing_required_inputs: [],
    conflict,
  };
  if (!conflict) {
    state.mcpPreviews.set(token, { sessionId, instanceId, preview, source: src });
  }
  return { session_id: sessionId, instance_id: instanceId, ok: true, preview };
}

function handleMcpShareApply(
  state: FixtureAiState,
  req: McpConfigShareApplyCall,
  sessionId: string,
  instanceId: string,
): McpConfigShareApplyReply {
  const saved = state.mcpPreviews.get(req.preview_token);
  if (!saved || saved.sessionId !== sessionId || saved.instanceId !== instanceId) {
    return {
      session_id: sessionId,
      instance_id: instanceId,
      ok: false,
      error: { kind: 'preview_token_expired', message: 'Preview token expired or mismatched' },
    };
  }
  state.mcpPreviews.delete(req.preview_token);
  const copied: McpConfigDetail = {
    ...saved.source,
    instance: {
      ...saved.source.instance,
      instance_id: `mcp:${saved.preview.target_adapter}:${saved.preview.target_name}`,
      adapter: saved.preview.target_adapter,
      config_path: saved.preview.target_path,
      format: saved.preview.target_format,
      ownership: 'managed',
      has_secrets: false,
      revision: `mcp-rev-${++state.seq}`,
    },
    definition: {
      ...saved.source.definition,
      header_entries: saved.source.definition.header_entries.filter((h) => !h.is_secret),
      preserved_extra_fields: [],
    },
  };
  state.mcpEntries = [...state.mcpEntries, copied];
  return { session_id: sessionId, instance_id: instanceId, ok: true, detail: copied, message: `Copied '${copied.instance.name}' (literal credentials excluded)` };
}

const MCP_HANDLERS: Record<
  string,
  (state: FixtureAiState, p: Record<string, unknown>, sessionId: string, instanceId: string) => unknown
> = {
  'server.mcp-config.adapters': (state, _p, sessionId, instanceId): McpConfigAdaptersReply => ({
    session_id: sessionId,
    instance_id: instanceId,
    ok: true,
    adapters: makeMcpAdapters(state.partial),
  }),
  'server.mcp-config.list': (state, _p, sessionId, instanceId): McpConfigListReply => {
    const partialErrors: McpAdapterPartialError[] = state.partial
      ? [{ adapter: 'agy', kind: 'io_error', message: 'AGY config unreadable' }]
      : [];
    return {
      session_id: sessionId,
      instance_id: instanceId,
      ok: true,
      context_key: 'fixture-ctx',
      os_user: 'dev',
      adapters: makeMcpAdapters(state.partial),
      groups: buildMcpGroups(state.mcpEntries, state.partial),
      partial_errors: partialErrors,
    };
  },
  'server.mcp-config.get': (state, p, sessionId, instanceId): McpConfigGetReply => {
    const found = state.mcpEntries.find((m) => m.instance.instance_id === p.config_instance_id);
    return found
      ? { session_id: sessionId, instance_id: instanceId, ok: true, detail: found }
      : { session_id: sessionId, instance_id: instanceId, ok: false, error: { kind: 'not_found', message: 'MCP entry not found' } };
  },
  'server.mcp-config.create': (state, p, s, i) => handleMcpCreate(state, p as unknown as McpConfigCreateCall, s, i),
  'server.mcp-config.update': (state, p, s, i) => handleMcpUpdate(state, p as unknown as McpConfigUpdateCall, s, i),
  'server.mcp-config.remove': (state, p, sessionId, instanceId): McpConfigRemoveReply => {
    const req = p as unknown as McpConfigRemoveCall;
    state.mcpEntries = state.mcpEntries.filter((m) => m.instance.instance_id !== req.config_instance_id);
    return { session_id: sessionId, instance_id: instanceId, ok: true, message: 'Removed MCP entry' };
  },
  'server.mcp-config.share-remove': (state, p, sessionId, instanceId): McpConfigRemoveReply => {
    const req = p as unknown as McpConfigRemoveCall;
    state.mcpEntries = state.mcpEntries.filter((m) => m.instance.instance_id !== req.config_instance_id);
    return { session_id: sessionId, instance_id: instanceId, ok: true, message: 'Removed MCP copy' };
  },
  'server.mcp-config.share-preview': (state, p, s, i) => handleMcpSharePreview(state, p as unknown as McpConfigSharePreviewCall, s, i),
  'server.mcp-config.share-apply': (state, p, s, i) => handleMcpShareApply(state, p as unknown as McpConfigShareApplyCall, s, i),
  'server.mcp-config.share-resync': (state, p, sessionId, instanceId): McpConfigUpdateReply => {
    const req = p as unknown as McpConfigShareResyncCall;
    const found = state.mcpEntries.find((m) => m.instance.instance_id === req.config_instance_id);
    return { session_id: sessionId, instance_id: instanceId, ok: Boolean(found), detail: found, message: 'Resynced' };
  },
};

export function installFixtureAiResourcesSurface(search: string): () => void {
  const scenario = fixtureAiScenario(search) ?? 'ready';
  const state: FixtureAiState = {
    partial: scenario === 'partial',
    seq: 100,
    skills: scenario === 'empty' ? [] : seedSkills(),
    mcpEntries: scenario === 'empty' ? [] : seedMcp(),
    skillPreviews: new Map(),
    mcpPreviews: new Map(),
  };

  const directory = new ProtocolDirectory();
  const surface: PluginSurface = {
    protocols: directory,
    connectionState: 'connected',
    subscribe: () => () => {},
    onBinary: () => () => {},
    waitForConnection: async () => {},
    onConnectionStateChange: () => () => {},
    send: () => {},
    request: async <T,>(type: string, payload: unknown): Promise<T> => {
      const p = (payload ?? {}) as Record<string, unknown>;
      const sessionId = String(p.session_id ?? '');
      const instanceId = String(p.expected_instance_id ?? '');
      const handler = SKILLS_HANDLERS[type] ?? MCP_HANDLERS[type];
      if (!handler) {
        throw new Error(`Unhandled fixture AI wire: ${type}`);
      }
      return handler(state, p, sessionId, instanceId) as T;
    },
  };

  const releaseSkills = skillsApi.install(surface);
  const releaseMcp = mcpConfigApi.install(surface);
  return () => {
    releaseSkills();
    releaseMcp();
  };
}
