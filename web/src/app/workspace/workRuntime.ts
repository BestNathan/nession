import { githubApi } from '@/capabilities/git';
import { codingAgentApi } from '@/capabilities/coding-agent';
import { sessionsApi } from '@/product/session';
import type {
  WorkCodingAgentBridge,
  WorkCodingAgentDispatchResult,
  WorkRuntimeBridge,
} from '@/capabilities/work';
import type { Session } from '@/types';

function makeRequestId(): string {
  const random =
    typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
      ? crypto.randomUUID().slice(0, 8)
      : Math.random().toString(36).slice(2, 10);
  return `req_work_${Date.now()}_${random}`;
}

function wireSessionName(session: Session): string {
  return session.server_instance_id ? session.session_id : session.session_name;
}

async function dispatchUnifiedV2(params: {
  agentId: string;
  session: Session;
  instanceId: string;
  targetSession: string;
  providerId: string;
  prompt: string;
  requestId: string;
}): Promise<WorkCodingAgentDispatchResult> {
  const { agentId, session, instanceId, targetSession, providerId, prompt, requestId } = params;
  const statusRes = await codingAgentApi.statusV2({
    agent_id: agentId,
    session_ref: { agent_id: agentId, session: targetSession, session_instance_id: instanceId },
    provider_id: providerId,
  });
  const entry = statusRes.entries.find((item) => item.provider_id === providerId);
  if (!entry || !entry.runtime_ref) {
    return {
      ok: false,
      code: 'runtime_not_running',
      message: `${providerId} is not running in ${session.session_name}.`,
    };
  }
  if (entry.state === 'working') {
    return {
      ok: false,
      code: 'runtime_busy',
      message: `${providerId} on ${session.session_name} is currently busy.`,
    };
  }
  const submitCap = entry.capabilities.find((cap) => cap.operation === 'submit_text');
  if (!submitCap || submitCap.availability !== 'available') {
    return {
      ok: false,
      code: submitCap?.reason_code ?? 'blocked',
      message: submitCap?.reason_detail ?? `${providerId} cannot accept prompt dispatch right now.`,
    };
  }
  const boundRef = entry.binding.state === 'verified' ? entry.binding.conversation_ref : null;
  const res = await codingAgentApi.submitV2({
    agent_id: agentId,
    envelope: {
      request_id: requestId,
      operation: 'submit_text',
      session_ref: { agent_id: agentId, session: targetSession, session_instance_id: instanceId },
      expected_session_instance_id: entry.runtime_ref.session_instance_id,
      provider_id: entry.provider_id,
      expected_runtime_generation: entry.runtime_ref.runtime_generation,
      expected_conversation_ref: boundRef,
      expected_turn_ref: entry.active_turn?.turn_id ?? null,
      expected_revision: entry.revision,
    },
    blocks: [{ block_kind: 'text', text: prompt }],
  });
  if (
    res.error
    || res.receipt.transport_ack !== 'admitted'
    || res.receipt.native_submit !== 'accepted'
  ) {
    return {
      ok: false,
      code: res.error?.code ?? res.receipt.native_submit,
      message: res.error?.message ?? 'Coding Agent did not accept the dispatched prompt.',
    };
  }
  return {
    ok: true,
    providerId: entry.provider_id,
    operationRequestId: res.receipt.request_id,
    outcomeLabel: 'Accepted',
    dispatchedAt: Math.floor(res.receipt.recorded_at_ms / 1000),
  };
}

async function dispatchLegacyV1(params: {
  agentId: string;
  session: Session;
  targetSession: string;
  providerId: string;
  prompt: string;
  requestId: string;
}): Promise<WorkCodingAgentDispatchResult> {
  const { agentId, session, targetSession, providerId, prompt, requestId } = params;
  const statusRes = await codingAgentApi.status({
    agent_id: agentId,
    session: targetSession,
    provider_id: providerId,
  });
  const providerStatus = statusRes.result.find((item) => item.provider_id === providerId);
  if (!providerStatus || providerStatus.discovery.state !== 'present') {
    return {
      ok: false,
      code: 'runtime_not_running',
      message: `${providerId} is not running in ${session.session_name}.`,
    };
  }
  const obs = providerStatus.discovery.observation;
  if (obs.activity === 'busy') {
    return {
      ok: false,
      code: 'runtime_busy',
      message: `${providerId} on ${session.session_name} is currently busy.`,
    };
  }
  const expectedConversationRef = obs.binding.state === 'verified' ? obs.binding.conversation_ref : null;
  const submitRes = await codingAgentApi.submit({
    agent_id: agentId,
    session: targetSession,
    expected_session_instance_id: obs.runtime_ref.session_instance_id,
    provider_id: providerId,
    runtime_instance_id: obs.runtime_ref.runtime_instance_id,
    expected_conversation_ref: expectedConversationRef,
    operation_request_id: requestId,
    prompt,
  });
  if (submitRes.result.outcome === 'accepted') {
    return {
      ok: true,
      providerId,
      operationRequestId: requestId,
      outcomeLabel: 'Accepted',
      dispatchedAt: Math.floor(Date.now() / 1000),
    };
  }
  if (submitRes.result.outcome === 'input_dispatched') {
    return {
      ok: true,
      providerId,
      operationRequestId: requestId,
      outcomeLabel: 'InputDispatched',
      dispatchedAt: Math.floor(Date.now() / 1000),
    };
  }
  if (submitRes.result.outcome === 'refused_before_send') {
    return {
      ok: false,
      code: submitRes.result.reason,
      message: `Dispatch refused before send (${submitRes.result.reason}).`,
    };
  }
  return {
    ok: false,
    code: 'indeterminate',
    message: 'Dispatch outcome is indeterminate; binding was left unchanged.',
  };
}

function createCodingAgentBridge(): WorkCodingAgentBridge {
  return {
    async listProviders(agentId: string) {
      if (codingAgentApi.supportsUnifiedProtocol(agentId)) {
        const res = await codingAgentApi.providersV3({ agent_id: agentId });
        return res.providers.map((p) => ({ provider_id: p.provider_id, display_name: p.display_name }));
      }
      const res = await codingAgentApi.providers({ agent_id: agentId });
      return res.result.map((p) => ({ provider_id: p.provider_id, display_name: p.display_name }));
    },
    async dispatchPrompt({ agentId, session, providerId, prompt }) {
      const instanceId = session.instance_id;
      if (!instanceId) {
        return {
          ok: false,
          code: 'missing_incarnation',
          message: 'Target Session has no verified incarnation instance_id.',
        };
      }
      const targetSession = wireSessionName(session);
      const requestId = makeRequestId();
      try {
        if (codingAgentApi.supportsUnifiedProtocol(agentId)) {
          return await dispatchUnifiedV2({
            agentId,
            session,
            instanceId,
            targetSession,
            providerId,
            prompt,
            requestId,
          });
        }
        return await dispatchLegacyV1({ agentId, session, targetSession, providerId, prompt, requestId });
      } catch (failure) {
        return {
          ok: false,
          code: 'unavailable',
          message: failure instanceof Error ? failure.message : 'Coding Agent dispatch failed.',
        };
      }
    },
  };
}

export function buildWorkRuntimeBridge(params: {
  sessions: readonly Session[];
  onOpenSession?: (session: Session) => void;
  onRefreshSessions?: () => void;
}): WorkRuntimeBridge {
  return {
    sessions: params.sessions,
    onOpenSession: params.onOpenSession,
    createSession: async ({ agentId, name, workingDir }) => {
      const response = await sessionsApi.createSession(agentId, name, [], { workingDir });
      return {
        success: response.success,
        sessionId: response.session_id,
        instanceId: response.instance_id ?? null,
        error: response.error,
      };
    },
    refreshSessions: params.onRefreshSessions
      ? async () => {
          params.onRefreshSessions?.();
        }
      : undefined,
    github: {
      repository: (req) => githubApi.repository(req),
      issues: (req) => githubApi.issues({ ...req, state: req.state ?? 'open' }),
      issueDetail: (req) => githubApi.issueDetail(req),
    },
    codingAgent: createCodingAgentBridge(),
  };
}
