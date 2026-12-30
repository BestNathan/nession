import { describe, expect, it } from 'vitest';
import {
  DEFAULT_CHECKOUT_POLICY,
  defaultLocationOf,
  locationAgentId,
  locationExistingPath,
  worktreePreviewPath,
  worktreeRemovalStatusMessage,
} from '@/product/project/model/locationHelpers';
import type { ProjectLocation } from '@/product/project/types';

const EXISTING: ProjectLocation = {
  location_id: 'loc-00000000-0000-4000-8000-000000000001',
  project_id: 'project-00000000-0000-4000-8000-000000000001',
  name: 'repo',
  is_default: false,
  kind: { type: 'existing', agent_id: 'agent-a', path: '/srv/repo' },
  checkout_policy: { ...DEFAULT_CHECKOUT_POLICY },
  created_at: 1,
  updated_at: 1,
};

const MANAGED: ProjectLocation = {
  location_id: 'loc-00000000-0000-4000-8000-000000000002',
  project_id: 'project-00000000-0000-4000-8000-000000000001',
  name: 'sandbox',
  is_default: true,
  kind: {
    type: 'managed',
    agent_id: 'agent-b',
    workspace_id: 'ws_00000000-0000-4000-8000-000000000009',
  },
  checkout_policy: { ...DEFAULT_CHECKOUT_POLICY },
  created_at: 1,
  updated_at: 1,
};

describe('locationHelpers (#5787)', () => {
  it('never exposes a host path for Managed locations', () => {
    expect(locationExistingPath(EXISTING)).toBe('/srv/repo');
    expect(locationExistingPath(MANAGED)).toBeNull();
    expect(locationAgentId(MANAGED)).toBe('agent-b');
  });

  it('prefers the explicit default location', () => {
    expect(defaultLocationOf([EXISTING, MANAGED])?.location_id).toBe(MANAGED.location_id);
    expect(defaultLocationOf([EXISTING])?.location_id).toBe(EXISTING.location_id);
    expect(defaultLocationOf([])).toBeNull();
  });

  it('previews worktrees externally under ~/.nession/worktrees or custom base dir', () => {
    expect(worktreePreviewPath(EXISTING, 'feat/Auth Login')).toBe(
      '~/.nession/worktrees/loc-00000000-0000-4000-8000-000000000001/feat-auth-login',
    );
    const custom: ProjectLocation = {
      ...EXISTING,
      checkout_policy: {
        ...DEFAULT_CHECKOUT_POLICY,
        worktree_base_dir: '/var/wt/',
      },
    };
    expect(worktreePreviewPath(custom, 'bugfix-1')).toBe(
      '/var/wt/loc-00000000-0000-4000-8000-000000000001/bugfix-1',
    );
  });

  it('explains all four-gate refusal statuses', () => {
    expect(worktreeRemovalStatusMessage('retained_active_sibling')).toMatch(/sibling/i);
    expect(worktreeRemovalStatusMessage('retained_dirty')).toMatch(/uncommitted/i);
    expect(worktreeRemovalStatusMessage('retained_unpushed')).toMatch(/unpushed/i);
    expect(worktreeRemovalStatusMessage('path_escape')).toMatch(/escapes/i);
    expect(worktreeRemovalStatusMessage('not_managed')).toMatch(/managed/i);
    expect(worktreeRemovalStatusMessage('retained_dirty', 'custom reason')).toBe('custom reason');
  });
});
