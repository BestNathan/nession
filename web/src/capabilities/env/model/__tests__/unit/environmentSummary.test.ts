import { describe, expect, it } from 'vitest';
import { summarizeEnvironment } from '@/capabilities/env/model/environmentSummary';
import type {
  SessionEnvBindingState,
  SessionEnvEffectiveObservation,
} from '@/capabilities/env/types';

const profile = { name: 'staging.env', source: 'server' as const };

function binding(overrides: Partial<SessionEnvBindingState> = {}): SessionEnvBindingState {
  return {
    session_id: 'a1:s1',
    desired_revision: 12,
    desired_profiles: [{ profile, phase: 'attach', outdated: false }],
    observed: {
      applied_revision: 12,
      status: 'in_sync',
      profiles: [profile],
      managed_keys: ['MODE', 'CAPSULE_PUBLIC'],
      shell: 'bash',
      shell_revision: 12,
    },
    ...overrides,
  };
}

function effective(
  overrides: Partial<SessionEnvEffectiveObservation> = {},
): SessionEnvEffectiveObservation {
  return {
    bound: true,
    applied_revision: 12,
    observed_at: 1_700_000_000,
    status: 'in_sync',
    shell: 'bash',
    shell_revision: 12,
    keys: [
      {
        key: 'MODE',
        availability: 'redacted',
        provenance: 'profile',
        profile,
      },
      {
        key: 'CAPSULE_PUBLIC',
        availability: 'available',
        provenance: 'profile',
        profile,
        display_value: 'public',
      },
    ],
    ...overrides,
  };
}

describe('summarizeEnvironment', () => {
  it('keeps source freshness and runtime convergence independent', () => {
    const summary = summarizeEnvironment({
      binding: binding({
        desired_profiles: [{ profile, phase: 'attach', outdated: true }],
      }),
      effective: effective(),
      bindingError: null,
      effectiveError: null,
      pending: false,
      canMutate: true,
    });

    // The Agent is in sync with revision 12, and the source moved since then.
    expect(summary.status.status).toBe('in_sync');
    expect(summary.updateAvailable).toBe(true);
    expect(summary.appliedRevision).toBe(12);
    expect(summary.desiredRevision).toBe(12);
    expect(summary.canReapply).toBe(true);
  });

  it('reports the applied revision and managed count from the observation', () => {
    const summary = summarizeEnvironment({
      binding: binding({
        observed: { ...binding().observed!, applied_revision: 11, status: 'pending_shell' },
      }),
      effective: effective({ applied_revision: 11, status: 'pending_shell' }),
      bindingError: null,
      effectiveError: null,
      pending: false,
      canMutate: true,
    });

    expect(summary.status.status).toBe('pending_shell');
    expect(summary.appliedRevision).toBe(11);
    expect(summary.managedKeyCount).toBe(2);
    // The applied state is not an error; Reapply is not offered merely because
    // the desired revision is ahead.
    expect(summary.canReapply).toBe(false);
  });

  it('distinguishes an unavailable effective observation from an empty one', () => {
    const summary = summarizeEnvironment({
      binding: binding(),
      effective: null,
      bindingError: null,
      effectiveError: 'the Agent could not report the effective environment',
      pending: false,
      canMutate: true,
    });

    // The observed names on the binding are still evidence of managed keys,
    // but the summary says the effective read failed rather than inventing
    // values or treating them as absent.
    expect(summary.managedKeyCount).toBe(2);
    expect(summary.appliedKeys).toEqual([]);
    expect(summary.effectiveError).toContain('could not report');
    expect(summary.canRetry).toBe(true);
  });

  it('marks an unbound observation without claiming an in-sync environment', () => {
    const summary = summarizeEnvironment({
      binding: binding({
        desired_revision: 0,
        desired_profiles: [],
        observed: undefined,
      }),
      effective: {
        bound: false,
        applied_revision: 0,
        observed_at: 1,
        status: 'unbound',
        keys: [],
      },
      bindingError: null,
      effectiveError: null,
      pending: false,
      canMutate: true,
    });

    expect(summary.status.status).toBe('empty');
    expect(summary.appliedRevision).toBe(0);
    expect(summary.managedKeyCount).toBe(0);
    expect(summary.canManage).toBe(true);
    expect(summary.canReapply).toBe(false);
  });

  it('disables mutation while pending, offline, or without a known binding', () => {
    const base = {
      binding: binding(),
      effective: effective(),
      bindingError: null,
      effectiveError: null,
    };
    expect(
      summarizeEnvironment({ ...base, pending: true, canMutate: true }).canManage,
    ).toBe(false);
    expect(
      summarizeEnvironment({ ...base, pending: false, canMutate: false }).canManage,
    ).toBe(false);
    expect(
      summarizeEnvironment({
        ...base,
        binding: null,
        pending: false,
        canMutate: false,
      }).canManage,
    ).toBe(false);
  });
});
