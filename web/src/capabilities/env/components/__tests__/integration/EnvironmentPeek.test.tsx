import { afterEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { EnvironmentPeek } from '@/capabilities/env/components/EnvironmentPeek';
import { resetSessionEnvironmentForTests } from '@/capabilities/env/state/sessionEnvironmentStore';
import { stubEnvApi, type EnvStub } from '@/capabilities/env/__tests__/stubEnvSurface';
import { WIRE as BINDING_REAPPLY_WIRE } from '@/generated/protocol/core/server-session-env-binding-reapply/v1';
import type { SessionEnvBindingResponse } from '@/capabilities/env/types';

const PROFILE = { name: 'staging.env', source: 'server' as const };
const OTHER = { name: 'base.env', source: 'server' as const };

function binding(
  overrides: Partial<SessionEnvBindingResponse> = {},
): SessionEnvBindingResponse {
  return {
    success: true,
    binding: {
      session_id: 'a1:s1',
      desired_revision: 7,
      desired_profiles: [
        { profile: OTHER, phase: 'create', outdated: false },
        { profile: PROFILE, phase: 'attach', outdated: true },
      ],
      observed: {
        applied_revision: 7,
        status: 'in_sync',
        profiles: [OTHER, PROFILE],
        managed_keys: ['MODE', 'CAPSULE_PUBLIC'],
        shell: 'bash',
        shell_revision: 7,
      },
    },
    warnings: [],
    ...overrides,
  };
}

let stub: EnvStub | null = null;

function install(): EnvStub {
  resetSessionEnvironmentForTests();
  stub = stubEnvApi();
  return stub;
}

afterEach(() => {
  stub?.teardown();
  stub = null;
  resetSessionEnvironmentForTests();
});

describe('EnvironmentPeek', () => {
  it('shows the ordered profiles, applied revision, managed keys and reapply', async () => {
    const api = install();
    api.setBinding(binding());
    api.setEffective({
      session_id: 'a1:s1',
      success: true,
      effective: {
        bound: true,
        applied_revision: 7,
        observed_at: 1_700_000_000,
        status: 'in_sync',
        shell: 'bash',
        shell_revision: 7,
        keys: [
          { key: 'MODE', availability: 'redacted', provenance: 'profile', profile: PROFILE },
          {
            key: 'CAPSULE_PUBLIC',
            availability: 'available',
            provenance: 'profile',
            profile: PROFILE,
            display_value: 'public',
          },
        ],
      },
    });
    const openWorkspace = vi.fn();

    render(
      <EnvironmentPeek sessionId="a1:s1" openWorkspace={openWorkspace} disabled={false} />,
    );

    await waitFor(() =>
      expect(screen.getByTestId('env-peek-status-title')).toHaveTextContent('In sync'),
    );
    expect(screen.getByTestId('env-peek')).toHaveTextContent('2 profiles');
    expect(screen.getByTestId('env-peek-profile-server::staging.env')).toHaveTextContent(
      'source changed',
    );
    expect(screen.getByTestId('env-peek-managed')).toHaveTextContent(
      'Applied revision 7 · 2 managed keys · update available',
    );
    expect(screen.getByTestId('env-peek-variable-MODE')).toHaveAttribute(
      'data-availability',
      'redacted',
    );
    expect(screen.getByTestId('env-peek-variable-CAPSULE_PUBLIC')).toHaveTextContent(
      'public',
    );

    fireEvent.click(screen.getByTestId('env-peek-reapply'));
    await waitFor(() =>
      expect(
        api.requests.some(
          (request) =>
            request.type === BINDING_REAPPLY_WIRE &&
            request.payload.expected_revision === 7,
        ),
      ).toBe(true),
    );

    fireEvent.click(screen.getByTestId('env-peek-variables-open'));
    expect(openWorkspace).toHaveBeenCalledWith('effective');
    fireEvent.click(screen.getByTestId('env-peek-manage'));
    expect(openWorkspace).toHaveBeenCalledWith('binding');
  });

  it('offers configuration for an empty binding', async () => {
    const api = install();
    api.setBinding({
      success: true,
      binding: {
        session_id: 'a1:s1',
        desired_revision: 0,
        desired_profiles: [],
      },
      warnings: [],
    });
    api.setEffective({
      session_id: 'a1:s1',
      success: true,
      effective: {
        bound: false,
        applied_revision: 0,
        observed_at: 1,
        status: 'unbound',
        keys: [],
      },
    });

    render(
      <EnvironmentPeek sessionId="a1:s1" openWorkspace={vi.fn()} disabled={false} />,
    );

    await waitFor(() => expect(screen.getByTestId('env-peek-empty')).toBeInTheDocument());
    expect(screen.getByTestId('env-peek-manage')).toBeEnabled();
    expect(screen.queryByTestId('env-peek-reapply')).not.toBeInTheDocument();
  });

  it('states an unavailable status and disables mutation', async () => {
    const api = install();
    api.setBinding({
      success: false,
      binding: null,
      warnings: [],
      error: 'agent offline',
    });

    render(
      <EnvironmentPeek sessionId="a1:s1" openWorkspace={vi.fn()} disabled={false} />,
    );

    await waitFor(() =>
      expect(screen.getByTestId('env-peek-status-title')).toHaveTextContent(
        'Status unavailable',
      ),
    );
    expect(screen.getByTestId('env-peek-status')).toHaveTextContent('agent offline');
    expect(screen.getByTestId('env-peek-retry')).toBeEnabled();
    expect(screen.getByTestId('env-peek-manage')).toBeDisabled();
  });

  it('disables reapply and management while the connection is offline', async () => {
    const api = install();
    api.setBinding(binding());
    api.setEffective({
      session_id: 'a1:s1',
      success: true,
      effective: {
        bound: true,
        applied_revision: 7,
        observed_at: 1,
        status: 'in_sync',
        keys: [],
      },
    });

    render(
      <EnvironmentPeek sessionId="a1:s1" openWorkspace={vi.fn()} disabled={false} />,
    );
    await waitFor(() => expect(screen.getByTestId('env-peek-manage')).toBeEnabled());

    api.setConnectionState('disconnected');
    await waitFor(() => expect(screen.getByTestId('env-peek-manage')).toBeDisabled());
    expect(screen.getByTestId('env-peek-reapply')).toBeDisabled();
  });
});
