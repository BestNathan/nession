import { describe, expect, it } from 'vitest';
import {
  buildCreatePayloadFromDraft,
  composeWorkerPromptPreview,
  createDefaultWorkerDraft,
  draftFromWorkerDefinition,
  filterWorkers,
  formatLaunchModeLabel,
  formatProviderLabel,
  formatWorkerEnvLabel,
  formatWorkerTargetLabel,
  validateWorkRefInput,
  validateWorkerDraft,
} from '../../model';
import type { WorkerDefinition } from '../../WorkerPlugin';

describe('worker model', () => {
  it('substitutes {{work}}, appends when absent, and places extra_prompt last', () => {
    const substituted = composeWorkerPromptPreview({
      basePrompt: 'Start:\n{{work}}\nEnd.',
      work: {
        workRef: { kind: 'github_issue', ref_key: 'BestNathan/nession#5770' },
        title: 'Worker V1',
        status: 'open',
      },
      extraPrompt: 'Check ENV boundary.',
    });
    expect(substituted).toContain('Start:\nGitHub Issue: BestNathan/nession#5770');
    expect(substituted).toContain('gh issue view 5770 --repo BestNathan/nession --comments');
    expect(substituted.endsWith('End.\n\n## Additional Instructions\nCheck ENV boundary.')).toBe(true);

    const appended = composeWorkerPromptPreview({
      basePrompt: 'Triage.',
      work: {
        workRef: { kind: 'native', ref_key: 'work-101' },
        title: 'Timer split',
      },
    });
    expect(appended.startsWith('Triage.\n\nWork: native:work-101')).toBe(true);
    expect(appended).toContain('nession_server_work_get');
  });

  it('rejects InheritProject on Direct targets and omits model/account_ref from payloads', () => {
    const draft = createDefaultWorkerDraft({ agentId: 'agent-1', workingDir: '/srv/ops' });
    expect(draft.targetKind).toBe('direct');
    expect(draft.envKind).toBe('replace');

    const badDraft = { ...draft, name: 'Ops', envKind: 'inherit_project' as const };
    expect(validateWorkerDraft(badDraft)).toContain('Direct');

    const payload = buildCreatePayloadFromDraft({
      ...draft,
      name: 'Ops',
      envFilesText: 'codex.env, github.env',
    });
    expect(payload.target).toEqual({
      kind: 'direct',
      agent_id: 'agent-1',
      working_dir: '/srv/ops',
    });
    expect(payload.env_selection).toEqual({
      kind: 'replace',
      env_files: ['codex.env', 'github.env'],
    });
    expect('model' in payload).toBe(false);
    expect('account_ref' in payload).toBe(false);
  });

  it('validates work refs and filters workers by target kind', () => {
    expect(validateWorkRefInput('native', 'work-abc')).toBeNull();
    expect(validateWorkRefInput('native', 'abc')).not.toBeNull();
    expect(validateWorkRefInput('github_issue', 'BestNathan/nession#5770')).toBeNull();
    expect(validateWorkRefInput('github_issue', 'github.com/bestnathan/nession#5770')).toBeNull();
    expect(validateWorkRefInput('github_issue', 'bad-ref')).not.toBeNull();
    expect(validateWorkRefInput('native', '')).not.toBeNull();
    expect(validateWorkRefInput('native', 'work-has space')).not.toBeNull();

    const list: WorkerDefinition[] = [
      {
        worker_id: 'worker-p',
        name: 'Project Worker',
        description: '',
        revision: 1,
        target: { kind: 'project', project_id: 'project-1' },
        env_selection: { kind: 'inherit_project' },
        permission_scope: 'read_only',
        provider_id: 'claude-code',
        launch_mode: 'managed_acp',
        base_prompt: 'p',
        cleanup_policy: 'reclaim_on_success',
        default_timeout_seconds: 900,
        created_at_ms: 1,
        updated_at_ms: 1,
      },
      {
        worker_id: 'worker-d',
        name: 'Direct Worker',
        description: '',
        revision: 1,
        target: { kind: 'direct', agent_id: 'agent-1', working_dir: '/srv' },
        env_selection: { kind: 'replace', env_files: [] },
        permission_scope: 'workspace_write',
        provider_id: 'codex',
        launch_mode: 'interactive_tui',
        base_prompt: 'd',
        cleanup_policy: 'retain_always',
        default_timeout_seconds: 600,
        created_at_ms: 1,
        updated_at_ms: 1,
      },
    ];
    expect(filterWorkers(list, '', 'direct').map((w) => w.worker_id)).toEqual(['worker-d']);
    expect(filterWorkers(list, 'claude', 'all').map((w) => w.worker_id)).toEqual(['worker-p']);
  });

  it('round-trips definitions, strips placeholder without work, validates bounds, and formats labels', () => {
    const stripped = composeWorkerPromptPreview({
      basePrompt: 'Before\n\n{{work}}\n\nAfter',
      work: null,
      extraPrompt: 'Only extra',
    });
    expect(stripped).toBe('Before\n\nAfter\n\n## Additional Instructions\nOnly extra');

    const emptyBase = composeWorkerPromptPreview({
      basePrompt: '',
      work: {
        workRef: { kind: 'github_issue', ref_key: 'github.com/bestnathan/nession#5770' },
        title: 'Worker',
        url: 'https://github.com/BestNathan/nession/issues/5770',
        labels: ['requirement'],
        summary: 'Short summary',
      },
    });
    expect(emptyBase).toBe(
      'GitHub Issue: bestnathan/nession#5770\nTitle: Worker\nFetch full details and comments via: gh issue view 5770 --repo bestnathan/nession --comments',
    );
    expect(emptyBase).not.toContain('Short summary');

    const projDraft = createDefaultWorkerDraft({ projectId: 'project-1' });
    expect(projDraft.targetKind).toBe('project');
    expect(validateWorkerDraft({ ...projDraft, name: '' })).toContain('name');
    expect(validateWorkerDraft({ ...projDraft, name: 'P', projectId: '' })).toContain('Project ID');
    expect(
      validateWorkerDraft({ ...projDraft, name: 'P', projectPath: 'relative/path' }),
    ).toContain('absolute path');
    expect(
      validateWorkerDraft({
        ...projDraft,
        name: 'P',
        envKind: 'replace',
        envFilesText: '../secret.env',
      }),
    ).toContain('bare name');
    expect(
      validateWorkerDraft({
        ...projDraft,
        name: 'P',
        envKind: 'replace',
        envFilesText: 'a.env, a.env',
      }),
    ).toContain('Duplicate');
    expect(
      validateWorkerDraft({ ...projDraft, name: 'P', defaultTimeoutSeconds: 10 }),
    ).toContain('timeout');
    expect(validateWorkerDraft({ ...projDraft, name: 'P', basePrompt: '  ' })).toContain(
      'Base prompt',
    );
    expect(
      validateWorkerDraft({
        ...projDraft,
        name: 'P',
        targetKind: 'direct',
        directAgentId: '',
        directWorkingDir: 'rel',
        envKind: 'replace',
      }),
    ).toContain('Agent');
    expect(
      validateWorkerDraft({
        ...projDraft,
        name: 'P',
        targetKind: 'direct',
        directAgentId: 'a1',
        directWorkingDir: 'rel',
        envKind: 'replace',
      }),
    ).toContain('absolute path');

    const def: WorkerDefinition = {
      worker_id: 'worker-proj-1',
      name: 'Proj',
      description: 'Desc',
      revision: 3,
      target: { kind: 'project', project_id: 'project-1', agent_id: 'agent-2', path: '/srv/app' },
      env_selection: { kind: 'replace', env_files: ['a.env'] },
      sandbox_profile: 'strict-ro',
      permission_scope: 'read_only',
      provider_id: 'agy',
      launch_mode: 'managed_acp',
      base_prompt: 'Check {{work}}',
      cleanup_policy: 'reclaim_on_success',
      default_timeout_seconds: 600,
      created_at_ms: 1,
      updated_at_ms: 2,
    };
    const roundTripped = draftFromWorkerDefinition(def);
    const built = buildCreatePayloadFromDraft(roundTripped);
    expect(built.target).toEqual(def.target);
    expect(built.sandbox_profile).toBe('strict-ro');
    expect(formatWorkerTargetLabel(def.target)).toContain('agent-2');
    expect(formatWorkerTargetLabel({ kind: 'project', project_id: 'p1' })).toBe('Project · p1');
    expect(
      formatWorkerTargetLabel({ kind: 'project', project_id: 'p1' }, [{ project_id: 'p1', name: 'Nession' }]),
    ).toBe('Project · Nession');
    expect(
      formatWorkerTargetLabel({ kind: 'project', project_id: 'missing' }, [{ project_id: 'p1', name: 'Nession' }]),
    ).toBe('Project · missing');
    expect(
      formatWorkerTargetLabel(
        { kind: 'project', project_id: 'p1', agent_id: 'agent-2' },
        [{ project_id: 'p1', name: 'Nession' }],
      ),
    ).toBe('Project · Nession (agent-2)');
    expect(
      formatWorkerTargetLabel({ kind: 'direct', agent_id: 'a1', working_dir: '/srv' }),
    ).toBe('Direct · a1 (/srv)');
    expect(formatWorkerEnvLabel({ kind: 'inherit_project' })).toContain('Inherit Project');
    expect(formatWorkerEnvLabel({ kind: 'replace', env_files: ['a.env'] })).toBe('Replace · a.env');
    expect(formatWorkerEnvLabel({ kind: 'replace', env_files: [] })).toBe('Replace · none');
    expect(formatProviderLabel('agy')).toBe('AGY');
    expect(formatLaunchModeLabel('interactive_tui')).toBe('Interactive TUI');
  });
});
