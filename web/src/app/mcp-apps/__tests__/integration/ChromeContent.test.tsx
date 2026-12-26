import { fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { ChromeContent } from '../../ChromeContent';
import { decodeChrome } from '../../chrome';
import type { ChromeAuthStatusResponseV1 } from '@/generated/protocol/chrome/auth-status/v1';

function makeReadyAuthStatus(): ChromeAuthStatusResponseV1 {
  return {
    outcome: 'ok',
    agent_id: 'agent-1',
    chrome_id: 'chr-1',
    instance_id: 'inst-1',
    remote_control: {
      supported: true,
      opt_in_enabled: true,
      chrome_permissions_ready: true,
      default_profile: true,
      readiness: 'ready',
      policy_revision: 2,
      active_policy_count: 1,
      pending_request_count: 1,
      owned_tab_count: 2,
    },
    policies: [{
      policy_id: 'pol-1',
      principal_id: 'owner-1',
      chrome_id: 'chr-1',
      origin: 'https://docs.example',
      scope: 'read_only',
      decision: 'always_allow',
      policy_revision: 2,
      created_at_ms: 1,
      updated_at_ms: 1,
    }],
    requests: [{
      auth_request_id: 'req-1',
      nonce: 'n-1',
      principal_id: 'owner-1',
      agent_id: 'agent-1',
      chrome_id: 'chr-1',
      instance_id: 'inst-1',
      origin: 'https://fixture.example',
      purpose: 'Read checks',
      scope: 'read_and_navigate',
      task_id: 'task-1',
      status: 'pending',
      policy_revision: 2,
      created_at_ms: 1,
      expires_at_ms: 2,
      handoff_url_path: '/workspace?tool=chrome&chrome_id=chr-1&auth_request_id=req-1',
    }],
    audit: [],
  };
}

describe('ChromeContent chrome-auth', () => {
  it('renders read-only handoff, persistent policies, and Open tabs without approval buttons', () => {
    const navigate = vi.fn();
    render(<ChromeContent data={{ kind: 'chrome-auth', agent: 'agent-1', status: makeReadyAuthStatus() }} navigate={navigate} />);

    expect(screen.getByText('Readiness: ready')).toBeInTheDocument();
    expect(screen.getByText('Owned background tabs: 2')).toBeInTheDocument();
    expect(screen.getByText(/Approve in Nession Workspace: \/workspace\?tool=chrome&chrome_id=chr-1&auth_request_id=req-1/)).toBeInTheDocument();
    expect(screen.getByText('https://docs.example · read_only')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /allow|deny|revoke/i })).toBeNull();

    fireEvent.click(screen.getByRole('button', { name: 'Open tabs' }));
    expect(navigate).toHaveBeenCalledWith('chrome-tabs', {
      agent_id: 'agent-1',
      chrome_id: 'chr-1',
      expected_instance_id: 'inst-1',
    });
  });

  it('renders unsupported outcome with error detail and hides Open tabs', () => {
    const status: ChromeAuthStatusResponseV1 = {
      outcome: 'unsupported',
      agent_id: 'agent-1',
      chrome_id: 'chr-1',
      instance_id: null,
      remote_control: null,
      policies: [],
      requests: [],
      audit: [],
      error: 'extension_outdated',
    };
    render(<ChromeContent data={{ kind: 'chrome-auth', agent: 'agent-1', status }} navigate={vi.fn()} />);

    expect(screen.getByText('Readiness: unsupported (extension_outdated)')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Open tabs' })).toBeNull();
  });
});

describe('decodeChrome chrome-auth validation', () => {
  it('rejects mismatched chrome_id or missing arrays', () => {
    const emptyResult = { content: [] };
    expect(() => decodeChrome('chrome-auth', { agent_id: 'agent-1', chrome_id: 'other', policies: [], requests: [], audit: [] }, emptyResult, {
      agent_id: 'agent-1',
      chrome_id: 'chr-1',
      expected_instance_id: 'inst-1',
    })).toThrow('Chrome authorization status is unavailable.');

    expect(() => decodeChrome('chrome-auth', { agent_id: 'agent-1', chrome_id: 'chr-1', policies: 'bad' }, emptyResult, {
      agent_id: 'agent-1',
      chrome_id: 'chr-1',
      expected_instance_id: 'inst-1',
    })).toThrow('Chrome authorization status is unavailable.');
  });
});
