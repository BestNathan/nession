import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  composePrompt,
  createInitialState,
  deleteWorkerPreservingSessions,
  resolveWorkContext,
  runWorkerAction,
  validateWorkerInput,
} from './app.js';

const dir = path.dirname(fileURLToPath(import.meta.url));

test('PromptComposer substitutes {{work}} in place and appends extra_prompt last', () => {
  const out = composePrompt({
    basePrompt: 'Review this:\n{{work}}\nBe concise.',
    work: { source: 'github_issue', ref: 'BestNathan/nession#5770', title: 'Worker V1', url: 'https://github.com/BestNathan/nession/issues/5770', summary: 'Template model' },
    extraPrompt: 'Focus on ENV boundaries.',
  });
  assert.match(out, /Review this:\n## Work Context\n- Source: github_issue/);
  assert.match(out, /Be concise\.\n\n## Additional Instructions\nFocus on ENV boundaries\.$/);
});

test('PromptComposer auto-appends ## Work Context when {{work}} placeholder is absent', () => {
  const out = composePrompt({
    basePrompt: 'Triage alerts.',
    work: { source: 'native', ref: 'work-101', title: 'Timer refactor', summary: 'Split executions' },
  });
  assert.equal(out.startsWith('Triage alerts.\n\n## Work Context'), true);
});

test('validateWorkerInput rejects model/account_ref duplication and InheritProject on Direct', () => {
  const withModel = validateWorkerInput({
    name: 'Bad',
    target: { kind: 'project', project_id: 'project-nession' },
    env_selection: { kind: 'inherit_project', env_files: [] },
    provider_id: 'claude-code',
    launch_mode: 'managed_acp',
    base_prompt: 'hi',
    default_timeout_seconds: 300,
    model: 'claude-opus',
  });
  assert.ok(withModel.some((e) => e.includes('model')));

  const withAccount = validateWorkerInput({
    name: 'Bad',
    target: { kind: 'project', project_id: 'project-nession' },
    env_selection: { kind: 'inherit_project', env_files: [] },
    provider_id: 'claude-code',
    launch_mode: 'managed_acp',
    base_prompt: 'hi',
    default_timeout_seconds: 300,
    account_ref: 'acct-1',
  });
  assert.ok(withAccount.some((e) => e.includes('account_ref')));

  const directInherit = validateWorkerInput({
    name: 'Ops',
    target: { kind: 'direct', agent_id: 'agent-mbp', working_dir: '/srv/ops' },
    env_selection: { kind: 'inherit_project', env_files: [] },
    provider_id: 'codex',
    launch_mode: 'managed_acp',
    base_prompt: 'hi',
    default_timeout_seconds: 300,
  });
  assert.ok(directInherit.some((e) => e.includes('InheritProject')));
});

test('resolveWorkContext fails closed when GitHub source is offline', () => {
  const state = createInitialState('github-offline');
  const res = resolveWorkContext({ source: 'github_issue', ref: 'BestNathan/nession#5770' }, state.works, { githubOnline: state.githubOnline });
  assert.equal(res.ok, false);
  assert.match(res.error, /offline/i);
});

test('runWorkerAction spawns session with provenance and binds Work <-> Session', () => {
  const state = createInitialState('normal');
  const res = runWorkerAction(state, {
    workerId: 'worker-pr-review',
    workRef: { source: 'github_issue', ref: 'BestNathan/nession#5770' },
    extraPrompt: 'Check docs.',
  });
  assert.equal(res.ok, true);
  assert.equal(res.session.origin, 'worker');
  assert.equal(res.session.worker_id, 'worker-pr-review');
  assert.equal(res.session.worker_revision, 3);
  const work = state.works.find((w) => w.ref === 'BestNathan/nession#5770');
  assert.ok(work.bindings.includes(res.session.name));
  assert.match(res.prompt, /## Work Context/);
  assert.match(res.prompt, /Check docs\./);
});

test('deleteWorkerPreservingSessions removes only the Worker definition', () => {
  const state = createInitialState('normal');
  const preserved = deleteWorkerPreservingSessions(state, 'worker-interactive-fix');
  assert.equal(preserved, true);
  assert.equal(state.workers.some((w) => w.worker_id === 'worker-interactive-fix'), false);
  assert.equal(state.sessions.some((s) => s.name === 'agy-5769-proto'), true);
});

test('static frame & IA contracts stay valid', () => {
  const html = fs.readFileSync(path.join(dir, 'index.html'), 'utf8');
  const js = fs.readFileSync(path.join(dir, 'app.js'), 'utf8');
  assert.match(html, /data-nession-prototype-frame="v1"/);
  assert.equal((html.match(/data-nession-gallery-link/g) || []).length, 1);
  assert.equal((html.match(/data-nession-source-link/g) || []).length, 1);
  assert.doesNotMatch(js, /window\.innerWidth/);
});
