// @vitest-environment jsdom
import { afterEach, describe, expect, it } from 'vitest';
import type { Agent } from '@/types';
import { codingAgentApi } from '@/capabilities/coding-agent';
import {
  FIXTURE_CODING_AGENT_SESSIONS,
  fixtureCodingAgentEnabled,
  installFixtureCodingAgentSurface,
  withFixtureCodingAgentAgents,
  withFixtureCodingAgentSessions,
} from '../../fixtureCodingAgent';

function makeAgent(): Agent {
  return {
    agent_id: 'devbox-01',
    hostname: 'devbox-01',
    ip_address: '127.0.0.1',
    port: 8080,
    status: 'online',
    session_count: 1,
    last_heartbeat: '2026-12-27T12:00:00Z',
    protocols: { provider: 'fixture', protocols: {} },
  };
}

describe('fixtureCodingAgent', () => {
  let uninstall: (() => void) | null = null;

  afterEach(() => {
    uninstall?.();
    uninstall = null;
  });

  it('gates opt-in agent and session overlays behind ?codingAgent=native', () => {
    const baseAgent = makeAgent();
    expect(fixtureCodingAgentEnabled('')).toBe(false);
    expect(fixtureCodingAgentEnabled('?codingAgent=native')).toBe(true);
    expect(withFixtureCodingAgentAgents([baseAgent], '')).toEqual([baseAgent]);
    expect(withFixtureCodingAgentSessions([], '')).toEqual([]);

    const overlaid = withFixtureCodingAgentAgents([baseAgent], '?codingAgent=native');
    expect(Object.keys(overlaid[0].protocols?.protocols ?? {}).length).toBeGreaterThanOrEqual(13);
    expect(withFixtureCodingAgentSessions([], '?codingAgent=native')).toBe(
      FIXTURE_CODING_AGENT_SESSIONS,
    );
  });

  it('serves all unified P0 fixture requests and control mutations', async () => {
    const agents = withFixtureCodingAgentAgents([makeAgent()], '?codingAgent=native');
    uninstall = installFixtureCodingAgentSurface(agents);
    const ctl = window.fixtureCodingAgent!;
    expect(ctl).toBeDefined();

    const sessionRef = {
      agent_id: 'devbox-01',
      session: 'claude-refactor',
      session_instance_id: 'inst-claude-1',
    };

    const providers = await codingAgentApi.providersV3({ agent_id: 'devbox-01' });
    expect(providers.providers.map((p) => p.provider_id)).toEqual([
      'claude-code',
      'codex',
      'agy',
    ]);

    const status = await codingAgentApi.statusV2({ agent_id: 'devbox-01', session_ref: sessionRef });
    expect(status.entries).toHaveLength(1);
    const entry = status.entries[0];
    expect(entry.binding.state).toBe('verified');
    if (entry.binding.state !== 'verified') {
      return;
    }
    const convRef = entry.binding.conversation_ref;

    const convs = await codingAgentApi.conversationsV3({
      agent_id: 'devbox-01',
      provider_id: 'claude-code',
      session_ref: sessionRef,
    });
    expect(convs.items.length).toBeGreaterThan(0);

    const latest = await codingAgentApi.messagesV3({
      agent_id: 'devbox-01',
      conversation_ref: convRef,
    });
    expect(latest.snapshot.records.length).toBeGreaterThan(0);
    if (latest.snapshot.older_cursor) {
      const older = await codingAgentApi.messagesV3({
        agent_id: 'devbox-01',
        conversation_ref: convRef,
        cursor: latest.snapshot.older_cursor,
        direction: 'older',
      });
      expect(older.snapshot.records.length).toBeGreaterThan(0);
    }

    const sub = await codingAgentApi.eventsSubscribeV1({
      agent_id: 'devbox-01',
      action: 'subscribe',
      scope: { scope_kind: 'conversation', conversation_ref: convRef },
      after_epoch: latest.snapshot.epoch,
      after_seq: latest.snapshot.watermark_seq,
    });
    expect(sub.subscription_id).toBeTruthy();

    // Emit live stream deltas, running tool, settle, permission, and observe-only revocation.
    ctl.emitStreamDelta('claude-refactor', 'First ');
    ctl.emitStreamDelta('claude-refactor', 'Second');
    ctl.emitRunningTool('claude-refactor', 'call-live-1', 'run_shell', 'npm test');
    ctl.emitTurnSettled('claude-refactor');
    ctl.emitPermission('claude-refactor', 'Run test suite');

    const changes = await codingAgentApi.changesV1({
      agent_id: 'devbox-01',
      scope: { scope_kind: 'conversation', conversation_ref: convRef },
      after_epoch: latest.snapshot.epoch,
      after_seq: latest.snapshot.watermark_seq,
    });
    expect(changes.events.length).toBeGreaterThan(0);

    const perms = await codingAgentApi.permissionsV1({
      agent_id: 'devbox-01',
      session_ref: sessionRef,
      provider_id: 'claude-code',
      conversation_ref: convRef,
      include_resolved: true,
    });
    const pendingPerm = perms.items.find((item) => item.outcome === 'pending');
    expect(pendingPerm).toBeDefined();

    const makeEnvelope = (operation: 'submit_text' | 'cancel' | 'permission_respond') => ({
      request_id: `req-${operation}-1`,
      operation,
      session_ref: sessionRef,
      expected_session_instance_id: 'inst-claude-1',
      provider_id: 'claude-code' as const,
      expected_runtime_generation: entry.runtime_ref?.runtime_generation ?? null,
      expected_conversation_ref: convRef,
      expected_turn_ref: entry.active_turn?.turn_id ?? null,
      expected_revision: entry.revision,
    });

    const permResp = await codingAgentApi.permissionRespondV1({
      agent_id: 'devbox-01',
      envelope: makeEnvelope('permission_respond'),
      permission_ref: pendingPerm!.permission_ref,
      choice_id: 'allow_once',
    });
    expect(permResp.permission?.outcome).toBe('resolved');

    const submitOk = await codingAgentApi.submitV2({
      agent_id: 'devbox-01',
      envelope: makeEnvelope('submit_text'),
      blocks: [{ block_kind: 'text', text: 'Hello' }],
    });
    expect(submitOk.receipt.transport_ack).toBe('admitted');

    ctl.failNextSubmitIndeterminate('claude-refactor', true);
    await expect(
      codingAgentApi.submitV2({
        agent_id: 'devbox-01',
        envelope: { ...makeEnvelope('submit_text'), request_id: 'req-ind-1' },
        blocks: [{ block_kind: 'text', text: 'Maybe' }],
      }),
    ).rejects.toThrow(/disconnected/i);

    const lookupFound = await codingAgentApi.receiptV1({
      agent_id: 'devbox-01',
      session_ref: sessionRef,
      operation_request_id: 'req-ind-1',
      operation: 'submit_text',
    });
    expect(lookupFound.found).toBe(true);

    const cancelRes = await codingAgentApi.cancelV2({
      agent_id: 'devbox-01',
      envelope: makeEnvelope('cancel'),
    });
    expect(cancelRes.receipt.operation).toBe('cancel');

    // Control revocation and cursor expiry.
    ctl.revokeControl('claude-refactor');
    ctl.expireCursor('claude-refactor');
    const expiredChanges = await codingAgentApi.changesV1({
      agent_id: 'devbox-01',
      scope: { scope_kind: 'conversation', conversation_ref: convRef },
      after_epoch: latest.snapshot.epoch,
      after_seq: latest.snapshot.watermark_seq,
    });
    expect(expiredChanges.requires_fresh_snapshot).toBe(true);

    // Offline disconnect rejects requests cleanly.
    ctl.setOffline(true);
    await expect(codingAgentApi.providersV3({ agent_id: 'devbox-01' })).rejects.toThrow(
      /disconnected/i,
    );
    ctl.setOffline(false);

    // Auto-enter is forbidden in fixture.
    await expect(
      codingAgentApi.enterV2({
        agent_id: 'devbox-01',
        envelope: { ...makeEnvelope('submit_text'), operation: 'enter_new' },
        mode: { mode: 'new' },
      }),
    ).rejects.toThrow(/Unexpected auto-enter/i);

    const counts = ctl.getCallCounts();
    expect(counts.submit).toBe(2);
    expect(counts.cancel).toBe(1);
    expect(counts.enter).toBe(1);
    expect(counts.permissionRespond).toBe(1);
    expect(counts.receipt).toBe(1);
  });

  it('handles AGY exit, unsupported transport refusal, explicit ACP enter, and waiting prompt', async () => {
    const agents = withFixtureCodingAgentAgents([makeAgent()], '?codingAgent=native');
    uninstall = installFixtureCodingAgentSurface(agents);
    const ctl = window.fixtureCodingAgent!;

    const agySessionRef = {
      agent_id: 'devbox-01',
      session: 'agy-protocol',
      session_instance_id: 'inst-agy-3',
    };
    const agyEnv = (requestId: string, operation: 'exit' | 'enter_new') => ({
      request_id: requestId,
      operation,
      session_ref: agySessionRef,
      expected_session_instance_id: 'inst-agy-3',
      provider_id: 'agy' as const,
      expected_runtime_generation: 3,
      expected_conversation_ref: null,
      expected_turn_ref: null,
      expected_revision: 1,
    });

    const exitRes = await codingAgentApi.exitV2({
      agent_id: 'devbox-01',
      envelope: agyEnv('agy-exit-1', 'exit'),
      preserve_session: true,
    });
    expect(exitRes.session_preserved).toBe(true);

    const unsupported = await codingAgentApi.enterV2({
      agent_id: 'devbox-01',
      envelope: agyEnv('agy-enter-bad', 'enter_new'),
      mode: { mode: 'new' },
      control_transport: 'native_app_server',
    });
    expect(unsupported.error?.code).toBe('unsupported');

    const enterAcp = await codingAgentApi.enterV2({
      agent_id: 'devbox-01',
      envelope: agyEnv('agy-enter-acp', 'enter_new'),
      mode: { mode: 'new' },
      control_transport: 'native_acp',
    });
    expect(enterAcp.control_transport).toBe('native_acp');

    ctl.setWaitingStartupPrompt('agy-protocol', 'auth');
    const st = await codingAgentApi.statusV2({
      agent_id: 'devbox-01',
      session_ref: agySessionRef,
    });
    expect(st.entries[0]?.state).toBe('waiting_input');
    expect(st.entries[0]?.waiting_reason).toBe('auth');

    const counts = ctl.getCallCounts();
    expect(counts.exit).toBe(1);
    expect(counts.enter).toBe(2);
  });

  it('sets fallback permission action_kind based on interactive vs headless transport (#5755)', async () => {
    const agents = withFixtureCodingAgentAgents([makeAgent()], '?codingAgent=native');
    uninstall = installFixtureCodingAgentSurface(agents);
    const ctl = window.fixtureCodingAgent!;

    ctl.emitPermission('agy-protocol', 'Confirm edit in managed PTY', {
      permissionRef: 'perm-pty-fallback',
      readOnlyFallback: true,
    });
    ctl.emitPermission('agy-protocol', 'Unmapped ACP permission', {
      permissionRef: 'perm-acp-fallback',
      readOnlyFallback: true,
      controlTransport: 'native_acp',
    });

    const perms = await codingAgentApi.permissionsV1({
      agent_id: 'devbox-01',
      session_ref: {
        agent_id: 'devbox-01',
        session: 'agy-protocol',
        session_instance_id: 'inst-agy-3',
      },
      include_resolved: false,
    });
    const ptyPerm = perms.items.find((p) => p.permission_ref === 'perm-pty-fallback');
    const acpPerm = perms.items.find((p) => p.permission_ref === 'perm-acp-fallback');
    expect(ptyPerm?.action_kind).toBe('native_terminal_prompt');
    expect(ptyPerm?.read_only_fallback).toBe(true);
    expect(acpPerm?.action_kind).toBe('headless_permission_unavailable');
    expect(acpPerm?.read_only_fallback).toBe(true);
  });
});
