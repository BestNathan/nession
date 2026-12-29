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
      domain_allowlist_enabled: true,
      allowed_domains: ['github.com', 'docs.example'],
      owned_tab_count: 2,
    },
  };
}

describe('ChromeContent chrome-auth', () => {
  it('renders read-only readiness, default profile, owned tabs, allowlist, and Open tabs without approval buttons', () => {
    const navigate = vi.fn();
    render(<ChromeContent data={{ kind: 'chrome-auth', agent: 'agent-1', status: makeReadyAuthStatus() }} navigate={navigate} />);

    expect(screen.getByText('Readiness: ready')).toBeInTheDocument();
    expect(screen.getByText('Default profile: yes · Owned background tabs: 2')).toBeInTheDocument();
    expect(screen.getByText('Domain allowlist: 2 allowed')).toBeInTheDocument();
    expect(screen.getByText('github.com')).toBeInTheDocument();
    expect(screen.getByText('docs.example')).toBeInTheDocument();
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
      error: 'extension_outdated',
    };
    render(<ChromeContent data={{ kind: 'chrome-auth', agent: 'agent-1', status }} navigate={vi.fn()} />);

    expect(screen.getByText('Readiness: unsupported (extension_outdated)')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Open tabs' })).toBeNull();
  });
});

describe('decodeChrome chrome-auth validation', () => {
  it('rejects mismatched chrome_id or malformed remote_control', () => {
    const emptyResult = { content: [] };
    expect(() => decodeChrome('chrome-auth', { outcome: 'ok', agent_id: 'agent-1', chrome_id: 'other', remote_control: null }, emptyResult, {
      agent_id: 'agent-1',
      chrome_id: 'chr-1',
      expected_instance_id: 'inst-1',
    })).toThrow('Chrome authorization status is unavailable.');

    expect(() => decodeChrome('chrome-auth', {
      outcome: 'ok',
      agent_id: 'agent-1',
      chrome_id: 'chr-1',
      remote_control: { readiness: 'ready', owned_tab_count: 0, domain_allowlist_enabled: 'bad', allowed_domains: [] },
    }, emptyResult, {
      agent_id: 'agent-1',
      chrome_id: 'chr-1',
      expected_instance_id: 'inst-1',
    })).toThrow('Chrome authorization status is unavailable.');
  });
});
