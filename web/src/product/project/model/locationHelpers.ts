import type {
  LocationCheckoutMode,
  LocationCheckoutPolicy,
  LocationKind,
  ProjectLocation,
  RootProtection,
} from '@/generated/protocol/core/server-project-list/v1';
import type {
  LocationAvailability,
  WorktreeOwnership,
} from '@/generated/protocol/core/server-project-location-observe/v1';
import type { WorktreeRemovalStatus } from '@/generated/protocol/core/server-project-location-worktree-remove/v1';

export type {
  LocationAvailability,
  LocationCheckoutMode,
  LocationCheckoutPolicy,
  LocationKind,
  ProjectLocation,
  RootProtection,
  WorktreeOwnership,
  WorktreeRemovalStatus,
};

export const DEFAULT_CHECKOUT_POLICY: LocationCheckoutPolicy = {
  default_mode: 'direct',
  root_protection: 'none',
  worktree_base_dir: null,
  default_base_ref: null,
  fetch_before_worktree: false,
};

/** Owning Agent ID for either Existing or Managed Location. */
export function locationAgentId(location: { kind: LocationKind }): string {
  return location.kind.agent_id;
}

/** Host path for an Existing Location, or `null` for Managed (never exposed). */
export function locationExistingPath(location: { kind: LocationKind }): string | null {
  return location.kind.type === 'existing' ? location.kind.path : null;
}

export function isManagedLocation(location: { kind: LocationKind }): boolean {
  return location.kind.type === 'managed';
}

export function isExistingLocation(location: { kind: LocationKind }): boolean {
  return location.kind.type === 'existing';
}

/** Prefer the explicitly marked `is_default` Location, falling back to the first row. */
export function defaultLocationOf(locations: ProjectLocation[]): ProjectLocation | null {
  if (locations.length === 0) {
    return null;
  }
  return locations.find((location) => location.is_default) ?? locations[0];
}

/** Preview path for a new Nession-managed Git worktree (always external to repo). */
export function worktreePreviewPath(
  location: ProjectLocation,
  slugOrBranch: string,
): string {
  const rawBase = location.checkout_policy.worktree_base_dir?.trim();
  const base = rawBase && rawBase.length > 0 ? rawBase.replace(/\/+$/, '') : '~/.nession/worktrees';
  const rawSlug = slugOrBranch
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9._-]+/g, '-')
    .replace(/^-+|-+$/g, '');
  const slug = rawSlug.length > 0 ? rawSlug : '<slug>';
  return `${base}/${location.location_id}/${slug}`;
}

export function rootProtectionLabel(protection: RootProtection): string {
  switch (protection) {
    case 'none':
      return 'Allow direct';
    case 'warn':
      return 'Warn on direct';
    case 'forbid_direct':
      return 'Forbid direct';
  }
}

export function checkoutModeLabel(mode: LocationCheckoutMode): string {
  return mode === 'worktree' ? 'Worktree' : 'Direct';
}

export function worktreeOwnershipLabel(ownership: WorktreeOwnership): string {
  switch (ownership) {
    case 'nession_managed':
      return 'Nession managed';
    case 'attached_existing':
      return 'Attached existing';
    case 'external_discovered':
      return 'External discovered';
  }
}

export function availabilityLabel(availability: LocationAvailability): string {
  switch (availability) {
    case 'verified':
      return 'Verified';
    case 'missing':
      return 'Missing';
    case 'not_a_directory':
      return 'Not a directory';
    case 'agent_offline':
      return 'Agent offline';
    case 'permission_denied':
      return 'Permission denied';
  }
}

export function worktreeRemovalStatusMessage(
  status: WorktreeRemovalStatus,
  reason?: string | null,
): string {
  if (reason && reason.trim().length > 0) {
    return reason;
  }
  switch (status) {
    case 'removed':
      return 'Worktree removed.';
    case 'retained_active_sibling':
      return 'Retained: active sibling Session(s) are still bound to this worktree.';
    case 'retained_dirty':
      return 'Retained: worktree has uncommitted changes.';
    case 'retained_unpushed':
      return 'Retained: worktree has unpushed or unmerged commits.';
    case 'path_escape':
      return 'Refused: worktree path escapes the authorized worktree_base_dir.';
    case 'not_managed':
      return 'Refused: only Nession-managed worktrees can be removed.';
  }
}
