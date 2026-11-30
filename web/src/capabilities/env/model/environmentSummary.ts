import type { EnvFileRef } from '@/types';
import {
  bindingStatus,
  type BindingStatusView,
} from '@/capabilities/env/model/bindingStatus';
import type {
  SessionEnvBindingState,
  SessionEnvEffectiveKey,
  SessionEnvEffectiveObservation,
} from '@/capabilities/env/types';

export interface EnvironmentProfileSummary {
  ref: EnvFileRef;
  /** The source content no longer matches the materialized revision. */
  outdated: boolean;
}

export interface EnvironmentSummary {
  status: BindingStatusView;
  profiles: EnvironmentProfileSummary[];
  profileCount: number;
  /** Source freshness: at least one selected profile changed. */
  updateAvailable: boolean;
  /** The revision the Agent last applied, when observed. */
  appliedRevision: number | null;
  /** The desired revision, when the binding was read. */
  desiredRevision: number | null;
  /** Managed key count from the effective observation or observed state. */
  managedKeyCount: number | null;
  /** A short, safe applied-variable summary; values are absent by default. */
  appliedKeys: SessionEnvEffectiveKey[];
  appliedKeyTotal: number;
  /** An explicit reason the effective observation is absent. */
  effectiveError: string | null;
  /** Reapply is the meaningful next action (it may still be unavailable). */
  showReapply: boolean;
  /** Reapply is meaningful and permitted right now. */
  canReapply: boolean;
  /** The binding editor can open with a known pinned revision. */
  canManage: boolean;
  canRetry: boolean;
  isPending: boolean;
}

const MAX_SUMMARY_KEYS = 5;

/**
 * The Environment Peek's one model (#4711).
 *
 * It keeps the two axes apart: **source freshness** (`updateAvailable`) says a
 * selected profile's content changed since materialization, while **runtime
 * convergence** (`status`, revisions) says what the Agent applied. "In sync"
 * and "update available" legitimately coexist, and neither substitutes for the
 * other. An unobserved or unobservable effective state is not treated as an
 * empty one.
 */
export function summarizeEnvironment(input: {
  binding: SessionEnvBindingState | null;
  effective: SessionEnvEffectiveObservation | null;
  bindingError: string | null;
  effectiveError: string | null;
  pending: boolean;
  canMutate: boolean;
}): EnvironmentSummary {
  const { binding, effective, bindingError, effectiveError, pending, canMutate } = input;
  const status = bindingStatus(binding, bindingError);
  const profiles = (binding?.desired_profiles ?? []).map((entry) => ({
    ref: entry.profile,
    outdated: entry.outdated,
  }));
  const updateAvailable = profiles.some((profile) => profile.outdated);
  const appliedRevision =
    effective?.applied_revision ?? binding?.observed?.applied_revision ?? null;
  const managedKeyCount =
    effective !== null
      ? effective.keys.length
      : (binding?.observed?.managed_keys.length ?? null);
  const canRetry = status.status === 'unavailable' || effectiveError !== null;
  const mutationKnown = canMutate && binding !== null;

  return {
    status,
    profiles,
    profileCount: profiles.length,
    updateAvailable,
    appliedRevision,
    desiredRevision: binding?.desired_revision ?? null,
    managedKeyCount,
    appliedKeys: effective?.keys.slice(0, MAX_SUMMARY_KEYS) ?? [],
    appliedKeyTotal: effective?.keys.length ?? managedKeyCount ?? 0,
    effectiveError,
    showReapply: updateAvailable || status.status === 'error',
    canReapply:
      mutationKnown && !pending && (updateAvailable || status.status === 'error'),
    canManage: mutationKnown && !pending,
    canRetry,
    isPending: pending,
  };
}
