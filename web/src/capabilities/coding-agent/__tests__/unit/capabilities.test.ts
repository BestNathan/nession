import { describe, expect, it } from 'vitest';
import {
  CODING_AGENT_CAPABILITY_ID,
  CODING_AGENT_SHORT_TITLE,
  agentSupportsUnifiedCodingAgent,
  resolveCodingAgentState,
} from '@/capabilities/coding-agent/identity';
import {
  composerReadOnlyReason,
  describeOperationReason,
  hasVisibleTerminalSurface,
  isObserveOnlyStatus,
  isOperationAvailable,
  lifecycleLabel,
  permissionActionBlockedReason,
  providerDisplayName,
  transportLabel,
} from '@/capabilities/coding-agent/model/capabilities';
import type {
  OperationCapability,
  RuntimeStatusEntryV2,
} from '@/generated/protocol/coding-agent/agent-coding-agent-status/v2';

function makeCap(overrides: Partial<OperationCapability> = {}): OperationCapability {
  return {
    operation: 'submit_text',
    availability: 'available',
    runtime_readiness: 'ready',
    authorization: 'authorized',
    provider_affordance: 'observed_supported',
    reason_code: 'ready',
    generation: 1,
    observed_at_ms: 1000,
    ...overrides,
  };
}

function makeStatus(overrides: Partial<RuntimeStatusEntryV2> = {}): RuntimeStatusEntryV2 {
  return {
    provider_id: 'claude-code',
    binding: {
      state: 'verified',
      conversation_ref: {
        scope: { agent_id: 'a1', provider_id: 'claude-code', storage_scope_id: 'sc1' },
        provider_conversation_id: 'conv-1',
      },
      confidence: 'authoritative',
      source: 'managed_handshake',
    },
    state: 'idle',
    control_mode: 'native_managed',
    freshness: 'current',
    observed_at_ms: 1000,
    revision: 1,
    capabilities: [makeCap()],
    ...overrides,
  };
}

describe('coding-agent identity & presence', () => {
  it('uses a compact short title within the 8-grapheme cap', () => {
    expect(CODING_AGENT_SHORT_TITLE.length).toBeLessThanOrEqual(8);
  });

  it('stays hidden on Agents without unified status v2 unless already open', () => {
    const legacyAgent = {
      protocols: { provider: 'a1', protocols: { 'agent.coding-agent.status': { versions: [1] } } },
    };
    const unifiedAgent = {
      protocols: { provider: 'a1', protocols: { 'agent.coding-agent.status': { versions: [1, 2] } } },
    };
    const session = { session_id: 'a1:s1', coding_agent_binding: null };

    expect(agentSupportsUnifiedCodingAgent(legacyAgent)).toBe(false);
    expect(agentSupportsUnifiedCodingAgent(unifiedAgent)).toBe(true);

    expect(resolveCodingAgentState(undefined, null, undefined)).toBe('unavailable');
    expect(resolveCodingAgentState(legacyAgent, session, undefined)).toBe('unavailable');
    expect(resolveCodingAgentState(legacyAgent, session, undefined, CODING_AGENT_CAPABILITY_ID)).toBe('available');
    expect(resolveCodingAgentState(unifiedAgent, session, undefined)).toBe('available');
    expect(
      resolveCodingAgentState(unifiedAgent, session, { sessionObservedCommands: ['codex'] }),
    ).toBe('relevant');
    expect(
      resolveCodingAgentState(unifiedAgent, session, { sessionForegroundCommand: 'agy' }),
    ).toBe('active');
    expect(
      resolveCodingAgentState(unifiedAgent, {
        session_id: 'a1:s1',
        coding_agent_binding: {
          binding_state: 'verified',
          freshness: 'current',
          provider_id: 'claude-code',
          conversation_id: 'c1',
          activity: 'idle',
          observed_at_ms: 1000,
        } as never,
      }, undefined),
    ).toBe('active');
  });
});

describe('coding-agent capability helpers', () => {
  it('reports availability, observe-only state, and human-readable reasons', () => {
    const blocked = makeCap({
      operation: 'submit_text',
      availability: 'blocked',
      runtime_readiness: 'observe_only',
      reason_code: 'manual_observe_only',
    });
    expect(isOperationAvailable([blocked], 'submit_text')).toBe(false);
    expect(describeOperationReason(blocked)).toContain('Observe-only');

    const withDetail = makeCap({ reason_detail: 'Custom denial detail' });
    expect(describeOperationReason(withDetail)).toBe('Custom denial detail');

    expect(isObserveOnlyStatus(makeStatus({ control_mode: 'manual_observe_only' }))).toBe(true);
    expect(isObserveOnlyStatus(makeStatus({ control_mode: 'detached' }))).toBe(true);
    expect(isObserveOnlyStatus(makeStatus({ control_mode: 'native_managed' }))).toBe(false);
  });

  it('explains read-only reasons for composer and permission decisions', () => {
    expect(composerReadOnlyReason(false, 'bound', makeStatus(), false)).toContain('Disconnected');
    expect(composerReadOnlyReason(true, 'history', makeStatus(), false)).toContain('Historic');
    expect(composerReadOnlyReason(true, 'bound', makeStatus(), true)).toContain('uncertain');
    expect(
      composerReadOnlyReason(
        true,
        'bound',
        makeStatus({ control_mode: 'manual_observe_only', capabilities: [] }),
        false,
      ),
    ).toContain('Observe-only');
    expect(composerReadOnlyReason(true, 'bound', makeStatus(), false)).toBeNull();

    expect(permissionActionBlockedReason(false, makeStatus())).toContain('Disconnected');
    expect(
      permissionActionBlockedReason(true, makeStatus({ control_mode: 'manual_observe_only' })),
    ).toContain('Observe-only');
    expect(
      permissionActionBlockedReason(
        true,
        makeStatus({
          capabilities: [
            makeCap({ operation: 'permission_respond', availability: 'available' }),
          ],
        }),
      ),
    ).toBeNull();
  });

  it('formats provider labels and lifecycle labels', () => {
    expect(
      providerDisplayName('codex', [{ provider_id: 'codex', display_name: 'OpenAI Codex' }]),
    ).toBe('OpenAI Codex');
    expect(providerDisplayName('agy', [])).toBe('Antigravity CLI');
    expect(lifecycleLabel('waiting_input')).toBe('Waiting for input');
    expect(lifecycleLabel('working')).toBe('Working');
  });

  it('distinguishes managed PTY vs headless ACP transport and unbound initial prompt', () => {
    expect(transportLabel('managed_pty')).toBe('Managed PTY');
    expect(transportLabel('native_acp')).toBe('Headless ACP');
    expect(transportLabel('native_app_server')).toBe('App Server');
    expect(transportLabel('native_stream_json')).toBe('Headless stream');
    expect(transportLabel('observed_pty')).toBe('Observed PTY');
    expect(transportLabel('observation_only')).toBe('Manual TUI');
    expect(transportLabel(undefined)).toBeNull();

    expect(hasVisibleTerminalSurface(null)).toBe(true);
    expect(hasVisibleTerminalSurface(makeStatus({ control_transport: 'managed_pty' }))).toBe(true);
    expect(hasVisibleTerminalSurface(makeStatus({ control_transport: 'native_acp' }))).toBe(false);
    expect(hasVisibleTerminalSurface(makeStatus({ control_transport: 'native_stream_json' }))).toBe(false);
    expect(
      hasVisibleTerminalSurface(
        makeStatus({ control_mode: 'manual_observe_only', control_transport: 'native_acp' }),
      ),
    ).toBe(true);
    expect(
      hasVisibleTerminalSurface(
        makeStatus({
          control_transport: 'native_stream_json',
          capabilities: [
            makeCap({
              operation: 'submit_text',
              availability: 'blocked',
              reason_code: 'manual_observe_only',
            }),
          ],
        }),
      ),
    ).toBe(true);

    expect(
      composerReadOnlyReason(
        true,
        'bound',
        makeStatus({
          control_mode: 'native_managed',
          control_transport: 'managed_pty',
          binding: { state: 'unbound', reason: 'pre_first_turn' },
          state: 'idle',
        }),
        false,
      ),
    ).toBeNull();

    expect(
      composerReadOnlyReason(
        true,
        'bound',
        makeStatus({
          control_mode: 'native_managed',
          control_transport: 'managed_pty',
          state: 'waiting_input',
          waiting_reason: 'startup_prompt',
        }),
        false,
      ),
    ).toContain('Startup prompt waiting');

    expect(
      composerReadOnlyReason(
        true,
        'bound',
        makeStatus({
          control_mode: 'native_managed',
          control_transport: 'managed_pty',
          state: 'waiting_input',
          waiting_reason: 'auth',
        }),
        false,
      ),
    ).toContain('Authentication required');
  });
});
