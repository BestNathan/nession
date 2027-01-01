import { resolveProjectLabel } from '@/capabilities/project';
import type { Project } from '@/product/project/types';
import type {
  WorkerCleanupPolicy,
  WorkerCreatePayload,
  WorkerDefinition,
  WorkerEnvSelection,
  WorkerLaunchMode,
  WorkerPermissionScope,
  WorkerProviderId,
  WorkerTarget,
  WorkerWorkRef,
  WorkerWorkRefKind,
} from './WorkerPlugin';

export const WORKERS_CAPABILITY_ID = 'workers' as const;
export const WORKERS_TITLE = 'Workers';
export const WORK_PLACEHOLDER = '{{work}}';

export const WORKER_PROVIDER_LIST: readonly { id: WorkerProviderId; label: string }[] = [
  { id: 'claude-code', label: 'Claude Code' },
  { id: 'codex', label: 'Codex' },
  { id: 'agy', label: 'AGY' },
];

export const WORKER_LAUNCH_MODES: readonly { id: WorkerLaunchMode; label: string; hint: string }[] = [
  { id: 'managed_acp', label: 'Managed ACP', hint: 'Structured native control channel' },
  { id: 'interactive_tui', label: 'Interactive TUI', hint: 'Managed PTY session' },
];

export const WORKER_PERMISSION_SCOPES: readonly { id: WorkerPermissionScope; label: string }[] = [
  { id: 'read_only', label: 'Read-only' },
  { id: 'workspace_write', label: 'Workspace write' },
];

export const WORKER_CLEANUP_POLICIES: readonly { id: WorkerCleanupPolicy; label: string }[] = [
  { id: 'reclaim_on_success', label: 'Reclaim on success' },
  { id: 'retain_always', label: 'Retain always' },
];

export interface WorkerWorkPreviewInput {
  workRef: WorkerWorkRef;
  title: string;
  status?: string;
  url?: string;
  labels?: readonly string[];
  summary?: string;
}

const WORK_PROMPT_PLACEHOLDERS = [
  WORK_PLACEHOLDER,
  '{{work_ref}}',
  '{{work_kind}}',
  '{{title}}',
  '{{repo}}',
  '{{issue_number}}',
  '{{work_id}}',
] as const;

function buildGithubPreviewVars(rawKey: string, singleLineTitle: string) {
  const [repoPart, numPart] = rawKey.split('#');
  const parts = repoPart ? repoPart.split('/') : [];
  if (numPart && /^\d+$/.test(numPart) && (parts.length === 2 || parts.length === 3)) {
    const host = parts.length === 3 ? parts[0].toLowerCase() : 'github.com';
    const owner = parts.length === 3 ? parts[1] : parts[0];
    const repoName = parts.length === 3 ? parts[2] : parts[1];
    const repo = host === 'github.com' ? `${owner}/${repoName}` : `${host}/${owner}/${repoName}`;
    const lines = [`GitHub Issue: ${repo}#${numPart}`];
    if (singleLineTitle) {
      lines.push(`Title: ${singleLineTitle}`);
    }
    lines.push(`Fetch full details and comments via: gh issue view ${numPart} --repo ${repo} --comments`);
    return {
      block: lines.join('\n'),
      workRef: `github_issue:${host}/${owner.toLowerCase()}/${repoName.toLowerCase()}#${numPart}`,
      repo,
      issueNumber: numPart,
      workId: '',
    };
  }
  const lines = [`GitHub Issue: ${rawKey}`];
  if (singleLineTitle) {
    lines.push(`Title: ${singleLineTitle}`);
  }
  return {
    block: lines.join('\n'),
    workRef: `github_issue:${rawKey}`,
    repo: '',
    issueNumber: '',
    workId: '',
  };
}

function buildWorkerWorkPreviewVars(work: WorkerWorkPreviewInput) {
  const singleLineTitle = work.title.trim().split(/\s+/).filter(Boolean).join(' ');
  const rawKey = work.workRef.ref_key.trim();
  if (work.workRef.kind === 'github_issue') {
    return { singleLineTitle, ...buildGithubPreviewVars(rawKey, singleLineTitle) };
  }
  const workId = rawKey.startsWith('native:') ? rawKey.slice('native:'.length) : rawKey;
  const lines = [`Work: native:${workId}`];
  if (singleLineTitle) {
    lines.push(`Title: ${singleLineTitle}`);
  }
  lines.push(`Fetch full details via MCP tool nession_server_work_get (work_id: "${workId}").`);
  return { singleLineTitle, block: lines.join('\n'), workRef: `native:${workId}`, repo: '', issueNumber: '', workId };
}

/**
 * Client-side preview matching the Server's canonical minimal reference-first
 * `PromptComposer` (#5770, #5879). External Work bodies and unbounded Native
 * descriptions are never inlined into initial prompts.
 */
export function composeWorkerPromptPreview({
  basePrompt,
  work = null,
  extraPrompt = '',
}: {
  basePrompt: string;
  work?: WorkerWorkPreviewInput | null;
  extraPrompt?: string;
}): string {
  const base = basePrompt.trim();
  const extra = extraPrompt.trim();
  const hasPlaceholder = WORK_PROMPT_PLACEHOLDERS.some((p) => base.includes(p));
  let composed = base;

  if (work) {
    const vars = buildWorkerWorkPreviewVars(work);
    if (hasPlaceholder) {
      composed = composed
        .split(WORK_PLACEHOLDER).join(vars.block)
        .split('{{work_ref}}').join(vars.workRef)
        .split('{{work_kind}}').join(work.workRef.kind)
        .split('{{title}}').join(vars.singleLineTitle)
        .split('{{repo}}').join(vars.repo)
        .split('{{issue_number}}').join(vars.issueNumber)
        .split('{{work_id}}').join(vars.workId)
        .replace(/\n{3,}/g, '\n\n')
        .trim();
    } else {
      composed = composed ? `${composed}\n\n${vars.block}` : vars.block;
    }
  } else if (hasPlaceholder) {
    for (const p of WORK_PROMPT_PLACEHOLDERS) {
      composed = composed.split(p).join('');
    }
    composed = composed.replace(/\n{3,}/g, '\n\n').trim();
  }

  if (extra) {
    composed = composed ? `${composed}\n\n## Additional Instructions\n${extra}` : extra;
  }
  return composed;
}

/**
 * Editable form draft for Worker V1.
 *
 * Intentionally contains NO `model` or `account_ref` fields: model, account,
 * and credentials are owned solely by `#170` ENV bindings.
 */
export interface WorkerDraft {
  name: string;
  description: string;
  targetKind: 'project' | 'direct';
  projectId: string;
  projectAgentId: string;
  projectPath: string;
  directAgentId: string;
  directWorkingDir: string;
  envKind: 'inherit_project' | 'replace';
  envFilesText: string;
  sandboxProfile: string;
  permissionScope: WorkerPermissionScope;
  providerId: WorkerProviderId;
  launchMode: WorkerLaunchMode;
  cleanupPolicy: WorkerCleanupPolicy;
  defaultTimeoutSeconds: number;
  basePrompt: string;
}

export function createDefaultWorkerDraft(seed: {
  projectId?: string;
  agentId?: string;
  workingDir?: string;
} = {}): WorkerDraft {
  const hasProject = Boolean(seed.projectId);
  return {
    name: '',
    description: '',
    targetKind: hasProject ? 'project' : 'direct',
    projectId: seed.projectId ?? '',
    projectAgentId: '',
    projectPath: '',
    directAgentId: seed.agentId ?? '',
    directWorkingDir: seed.workingDir ?? '',
    envKind: hasProject ? 'inherit_project' : 'replace',
    envFilesText: '',
    sandboxProfile: '',
    permissionScope: 'read_only',
    providerId: 'claude-code',
    launchMode: 'managed_acp',
    cleanupPolicy: 'reclaim_on_success',
    defaultTimeoutSeconds: 900,
    basePrompt: `Complete the assigned task carefully.\n\n${WORK_PLACEHOLDER}\n\nSummarize verification evidence before finishing.`,
  };
}

export function draftFromWorkerDefinition(def: WorkerDefinition): WorkerDraft {
  const isProject = def.target.kind === 'project';
  return {
    name: def.name,
    description: def.description,
    targetKind: isProject ? 'project' : 'direct',
    projectId: def.target.kind === 'project' ? def.target.project_id : '',
    projectAgentId: def.target.kind === 'project' ? (def.target.agent_id ?? '') : '',
    projectPath: def.target.kind === 'project' ? (def.target.path ?? '') : '',
    directAgentId: def.target.kind === 'direct' ? def.target.agent_id : '',
    directWorkingDir: def.target.kind === 'direct' ? def.target.working_dir : '',
    envKind: def.env_selection.kind,
    envFilesText:
      def.env_selection.kind === 'replace' ? def.env_selection.env_files.join(', ') : '',
    sandboxProfile: def.sandbox_profile ?? '',
    permissionScope: def.permission_scope,
    providerId: def.provider_id,
    launchMode: def.launch_mode,
    cleanupPolicy: def.cleanup_policy,
    defaultTimeoutSeconds: def.default_timeout_seconds,
    basePrompt: def.base_prompt,
  };
}

export function parseEnvFilesList(raw: string): string[] {
  return raw
    .split(',')
    .map((item) => item.trim())
    .filter((item) => item.length > 0);
}

export function validateWorkerDraft(draft: WorkerDraft): string | null {
  if (!draft.name.trim()) {
    return 'Worker name is required.';
  }
  if (draft.targetKind === 'project') {
    if (!draft.projectId.trim()) {
      return 'Project ID is required in Project mode.';
    }
    if (draft.projectPath.trim() && !draft.projectPath.trim().startsWith('/')) {
      return 'Optional Project path must be an absolute path starting with `/`.';
    }
  } else {
    if (!draft.directAgentId.trim()) {
      return 'Agent is required in Direct mode.';
    }
    if (!draft.directWorkingDir.trim().startsWith('/')) {
      return 'Direct working directory must be an absolute path starting with `/`.';
    }
    if (draft.envKind === 'inherit_project') {
      return 'Inherit Project ENV selection is forbidden on Direct targets; select Replace.';
    }
  }
  if (draft.envKind === 'replace') {
    const files = parseEnvFilesList(draft.envFilesText);
    const seen = new Set<string>();
    for (const file of files) {
      if (file.includes('/') || file.includes('\\') || file.includes('..')) {
        return `ENV file "${file}" must be a bare name without path separators or "..".`;
      }
      if (seen.has(file)) {
        return `Duplicate ENV file "${file}".`;
      }
      seen.add(file);
    }
  }
  if (
    !Number.isInteger(draft.defaultTimeoutSeconds) ||
    draft.defaultTimeoutSeconds < 30 ||
    draft.defaultTimeoutSeconds > 86400
  ) {
    return 'Default timeout must be an integer between 30 and 86400 seconds.';
  }
  if (!draft.basePrompt.trim()) {
    return 'Base prompt is required.';
  }
  return null;
}

export function buildCreatePayloadFromDraft(draft: WorkerDraft): WorkerCreatePayload {
  const target: WorkerTarget =
    draft.targetKind === 'project'
      ? {
          kind: 'project',
          project_id: draft.projectId.trim(),
          ...(draft.projectAgentId.trim() ? { agent_id: draft.projectAgentId.trim() } : {}),
          ...(draft.projectPath.trim() ? { path: draft.projectPath.trim() } : {}),
        }
      : {
          kind: 'direct',
          agent_id: draft.directAgentId.trim(),
          working_dir: draft.directWorkingDir.trim(),
        };

  const envSelection: WorkerEnvSelection =
    draft.envKind === 'inherit_project'
      ? { kind: 'inherit_project' }
      : { kind: 'replace', env_files: parseEnvFilesList(draft.envFilesText) };

  return {
    name: draft.name.trim(),
    description: draft.description.trim(),
    target,
    env_selection: envSelection,
    ...(draft.sandboxProfile.trim() ? { sandbox_profile: draft.sandboxProfile.trim() } : {}),
    permission_scope: draft.permissionScope,
    provider_id: draft.providerId,
    launch_mode: draft.launchMode,
    base_prompt: draft.basePrompt,
    cleanup_policy: draft.cleanupPolicy,
    default_timeout_seconds: draft.defaultTimeoutSeconds,
  };
}

export function validateWorkRefInput(kind: WorkerWorkRefKind, refKey: string): string | null {
  const key = refKey.trim();
  if (!key) {
    return 'Work reference key is required.';
  }
  if (/\s/.test(key)) {
    return 'Work reference key must not contain whitespace.';
  }
  if (kind === 'native' && (!key.startsWith('work-') || key.length <= 5)) {
    return 'Native Work reference must start with "work-".';
  }
  if (
    kind === 'github_issue' &&
    !/^(?:[^/\s]+\/)?[^/\s]+\/[^/\s]+#[1-9]\d*$/.test(key)
  ) {
    return 'GitHub Issue reference must match "<owner>/<repo>#<number>" or "<host>/<owner>/<repo>#<number>".';
  }
  return null;
}

export function formatWorkerTargetLabel(
  target: WorkerTarget,
  projects?: readonly Pick<Project, 'project_id' | 'name'>[],
): string {
  if (target.kind === 'project') {
    const projectLabel = resolveProjectLabel(target.project_id, projects);
    return target.agent_id
      ? `Project · ${projectLabel} (${target.agent_id})`
      : `Project · ${projectLabel}`;
  }
  return `Direct · ${target.agent_id} (${target.working_dir})`;
}

export function formatWorkerEnvLabel(envSelection: WorkerEnvSelection): string {
  if (envSelection.kind === 'inherit_project') {
    return 'Inherit Project (#3649)';
  }
  return envSelection.env_files.length > 0
    ? `Replace · ${envSelection.env_files.join(', ')}`
    : 'Replace · none';
}

export function formatProviderLabel(providerId: WorkerProviderId): string {
  return WORKER_PROVIDER_LIST.find((p) => p.id === providerId)?.label ?? providerId;
}

export function formatLaunchModeLabel(mode: WorkerLaunchMode): string {
  return WORKER_LAUNCH_MODES.find((m) => m.id === mode)?.label ?? mode;
}

export type WorkerFilterMode = 'all' | 'project' | 'direct';

export function filterWorkers(
  workers: readonly WorkerDefinition[],
  search: string,
  filter: WorkerFilterMode,
): WorkerDefinition[] {
  const q = search.trim().toLowerCase();
  return workers.filter((w) => {
    if (filter !== 'all' && w.target.kind !== filter) {
      return false;
    }
    if (!q) {
      return true;
    }
    return (
      w.name.toLowerCase().includes(q) ||
      w.description.toLowerCase().includes(q) ||
      w.worker_id.toLowerCase().includes(q) ||
      w.provider_id.toLowerCase().includes(q)
    );
  });
}
