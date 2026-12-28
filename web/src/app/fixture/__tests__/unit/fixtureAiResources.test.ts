import { describe, expect, it } from 'vitest';
import {
  mcpConfigApi,
  skillsApi,
} from '@/capabilities/ai-resources';
import {
  fixtureAiScenario,
  installFixtureAiResourcesSurface,
  withFixtureAiResourcesAgents,
  withFixtureAiResourcesSessions,
} from '../../fixtureAiResources';

describe('fixtureAiResources', () => {
  it('parses known scenarios and ignores absent/unknown values', () => {
    expect(fixtureAiScenario('')).toBeNull();
    expect(fixtureAiScenario('?ai=invalid')).toBeNull();
    expect(fixtureAiScenario('?ai=ready')).toBe('ready');
    expect(fixtureAiScenario('?ai=partial')).toBe('partial');
    expect(fixtureAiScenario('?ai=offline')).toBe('offline');
    expect(fixtureAiScenario('?ai=empty')).toBe('empty');
    expect(fixtureAiScenario('?ai=no-session')).toBe('no-session');
    expect(fixtureAiScenario('?ai=session-switch')).toBe('session-switch');
  });

  it('augments agents only when ?ai= is present and marks offline when requested', () => {
    const base = [{ agent_id: 'a1', status: 'online' as const, protocols: { provider: 'a1', software_version: '1', protocols: {} } }];
    expect(withFixtureAiResourcesAgents(base as never, '')).toBe(base);
    const ready = withFixtureAiResourcesAgents(base as never, '?ai=ready');
    expect(ready[0].protocols?.protocols['agent.skills.list']).toEqual({ versions: [1] });
    const offline = withFixtureAiResourcesAgents(base as never, '?ai=offline');
    expect(offline[0].status).toBe('offline');

    const sessions = [{ session_id: 'a1:s1', agent_id: 'a1', session_name: 's1' }];
    expect(withFixtureAiResourcesSessions(sessions as never, '')).toBe(sessions);
    const aiSessions = withFixtureAiResourcesSessions(sessions as never, '?ai=ready');
    expect(aiSessions[0].instance_id).toBe('fixture-inst-a1:s1');
  });

  it('covers Skills and MCP fixture lifecycle including conflict and expired preview tokens', async () => {
    const release = installFixtureAiResourcesSurface('?ai=ready');
    try {
      const adapters = await skillsApi.listAdapters({ session_id: 's1', expected_instance_id: 'i1' });
      expect(adapters.ok).toBe(true);
      expect(adapters.adapters).toHaveLength(4);

      const missing = await skillsApi.getSkill({ session_id: 's1', expected_instance_id: 'i1', skill_instance_id: 'nope' });
      expect(missing.ok).toBe(false);

      const preview = await skillsApi.sharePreview({
        session_id: 's1',
        expected_instance_id: 'i1',
        source_instance_id: 'skill:claude:review-go',
        target_adapter: 'agy',
        requested_mode: 'auto',
      });
      expect(preview.preview?.resolved_mode).toBe('copy');

      const badApply = await skillsApi.shareApply({
        session_id: 's1',
        expected_instance_id: 'wrong',
        preview_token: preview.preview?.preview_token ?? '',
        idempotency_key: 'ik-1',
      });
      expect(badApply.error?.kind).toBe('preview_token_expired');

      const okApply = await skillsApi.shareApply({
        session_id: 's1',
        expected_instance_id: 'i1',
        preview_token: preview.preview?.preview_token ?? '',
        idempotency_key: 'ik-2',
      });
      expect(okApply.ok).toBe(true);

      const resync = await skillsApi.shareResync({
        session_id: 's1',
        expected_instance_id: 'i1',
        skill_instance_id: okApply.detail?.instance.instance_id ?? '',
        expected_revision: 'r',
      });
      expect(resync.ok).toBe(true);

      const mcpAdapters = await mcpConfigApi.listAdapters({ session_id: 's1', expected_instance_id: 'i1' });
      expect(mcpAdapters.adapters).toHaveLength(4);

      const mcpMissing = await mcpConfigApi.getConfig({ session_id: 's1', expected_instance_id: 'i1', config_instance_id: 'nope' });
      expect(mcpMissing.ok).toBe(false);

      const mcpPreview = await mcpConfigApi.sharePreview({
        session_id: 's1',
        expected_instance_id: 'i1',
        source_instance_id: 'mcp:claude:docs',
        target_adapter: 'codex',
      });
      expect(mcpPreview.preview?.excluded_credentials).toContain('header.Authorization');

      const mcpBadApply = await mcpConfigApi.shareApply({
        session_id: 's1',
        expected_instance_id: 'other',
        preview_token: mcpPreview.preview?.preview_token ?? '',
        idempotency_key: 'm-1',
        explicit_credentials: [],
      });
      expect(mcpBadApply.error?.kind).toBe('preview_token_expired');

      const mcpOkApply = await mcpConfigApi.shareApply({
        session_id: 's1',
        expected_instance_id: 'i1',
        preview_token: mcpPreview.preview?.preview_token ?? '',
        idempotency_key: 'm-2',
        explicit_credentials: [],
      });
      expect(mcpOkApply.ok).toBe(true);
      expect(mcpOkApply.detail?.instance.has_secrets).toBe(false);

      const mcpResync = await mcpConfigApi.shareResync({
        session_id: 's1',
        expected_instance_id: 'i1',
        config_instance_id: mcpOkApply.detail?.instance.instance_id ?? '',
        expected_revision: 'r',
      });
      expect(mcpResync.ok).toBe(true);
    } finally {
      release();
    }
  });
});
