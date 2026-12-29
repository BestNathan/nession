import { describe, expect, it } from 'vitest';
import {
  buildCreatePayloadFromDraft,
  composeWorkerPromptPreview,
  createDefaultWorkerDraft,
  filterWorkers,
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
    expect(substituted).toContain('Start:\n## Work Context\n- Source: github_issue');
    expect(substituted.endsWith('End.\n\n## Additional Instructions\nCheck ENV boundary.')).toBe(true);

    const appended = composeWorkerPromptPreview({
      basePrompt: 'Triage.',
      work: {
        workRef: { kind: 'native', ref_key: 'work-101' },
        title: 'Timer split',
      },
    });
    expect(appended.startsWith('Triage.\n\n## Work Context')).toBe(true);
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
    expect(validateWorkRefInput('github_issue', 'bad-ref')).not.toBeNull();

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
});
