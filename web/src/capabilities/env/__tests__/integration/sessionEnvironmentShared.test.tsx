import { afterEach, describe, expect, it } from 'vitest';
import { act, render, waitFor } from '@testing-library/react';
import { useSessionEnvironment } from '@/capabilities/env/hooks/useSessionEnvironment';
import { resetSessionEnvironmentForTests } from '@/capabilities/env/state/sessionEnvironmentStore';
import { stubEnvApi, type EnvStub } from '@/capabilities/env/__tests__/stubEnvSurface';
import { WIRE as BINDING_GET_WIRE } from '@/generated/protocol/core/server-session-env-binding-get/v1';
import type { SessionEnvBindingResponse } from '@/capabilities/env/types';

const PROFILE = { name: 'staging.env', source: 'server' as const };

function binding(): SessionEnvBindingResponse {
  return {
    success: true,
    binding: {
      session_id: 'a1:s1',
      desired_revision: 3,
      desired_profiles: [{ profile: PROFILE, phase: 'attach', outdated: false }],
      observed: {
        applied_revision: 3,
        status: 'in_sync',
        profiles: [PROFILE],
        managed_keys: ['MODE'],
      },
    },
    warnings: [],
  };
}

function Consumer() {
  useSessionEnvironment('a1:s1');
  return null;
}

function bindingReads(api: EnvStub): number {
  return api.requests.filter((request) => request.type === BINDING_GET_WIRE).length;
}

let stub: EnvStub | null = null;

afterEach(() => {
  stub?.teardown();
  stub = null;
  resetSessionEnvironmentForTests();
});

describe('shared Session environment state', () => {
  it('serves two surfaces of one Session from one binding read', async () => {
    resetSessionEnvironmentForTests();
    const api = stubEnvApi();
    stub = api;
    api.setBinding(binding());

    render(
      <>
        <Consumer />
        <Consumer />
      </>,
    );

    await waitFor(() => expect(bindingReads(api)).toBe(1));
    // The second consumer retained the same Session while the first read was
    // still the one in flight; no competing store or duplicate request.
    await act(async () => {
      await Promise.resolve();
    });
    expect(bindingReads(api)).toBe(1);
  });

  it('refreshes the Session on a value-free profile invalidation', async () => {
    resetSessionEnvironmentForTests();
    const api = stubEnvApi();
    stub = api;
    api.setBinding(binding());
    api.setConnectionState('connected');

    render(<Consumer />);
    await waitFor(() => expect(bindingReads(api)).toBe(1));

    api.emitProfileChanged(PROFILE);
    await waitFor(() => expect(bindingReads(api)).toBe(2), { timeout: 3_000 });
  });

  it('ignores a profile invalidation for a profile this Session does not bind', async () => {
    resetSessionEnvironmentForTests();
    const api = stubEnvApi();
    stub = api;
    api.setBinding(binding());

    render(<Consumer />);
    await waitFor(() => expect(bindingReads(api)).toBe(1));

    api.emitProfileChanged({ name: 'unrelated.env', source: 'server' });
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 600));
    });
    expect(bindingReads(api)).toBe(1);
  });

  it('refreshes on a Session convergence invalidation for its own identity only', async () => {
    resetSessionEnvironmentForTests();
    const api = stubEnvApi();
    stub = api;
    api.setBinding(binding());

    render(<Consumer />);
    await waitFor(() => expect(bindingReads(api)).toBe(1));

    api.emitSessionChanged({ session_id: 'a1:other' });
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 600));
    });
    expect(bindingReads(api)).toBe(1);

    api.emitSessionChanged({ session_id: 'a1:s1', desired_revision: 4 });
    await waitFor(() => expect(bindingReads(api)).toBe(2), { timeout: 3_000 });
  });
});
