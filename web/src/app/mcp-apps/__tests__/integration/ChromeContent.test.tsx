import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { RefreshProvider } from '@/platform/refresh';
import { ChromeContent } from '../../ChromeContent';
import { ChromeFrame } from '../../ChromeFrame';
import { Workspace } from '../../Workspace';
import { decodeChrome } from '../../chrome';
import { WorkspaceController } from '../../controller';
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

describe('ChromeContent list/tabs, ChromeFrame, and Workspace', () => {
  it('renders chrome-list and chrome-tabs empty and populated states', () => {
    const navigate = vi.fn();
    const { rerender } = render(<ChromeContent data={{ kind: 'chrome-list', agent: 'a', instances: [] }} navigate={navigate} />);
    expect(screen.getByText('No Chrome instances.')).toBeInTheDocument();

    rerender(
      <ChromeContent
        data={{
          kind: 'chrome-list',
          agent: 'a',
          instances: [{
            agent_id: 'a', chrome_id: 'c1', instance_id: 'i1', display_name: 'Dev Chrome',
            ownership: 'managed', mode: 'headless', transport: 'cdp', persistence: 'ephemeral',
            lifecycle: 'running', connection: 'connected', supported_operations: [], shared_tabs: [],
            diagnostics: { pid: 1, started_at_ms: 1, executable_version: '136', sandbox_enabled: true, last_error: null },
          }],
        }}
        navigate={navigate}
      />,
    );
    fireEvent.click(screen.getByRole('button', { name: 'Open tabs' }));
    expect(navigate).toHaveBeenCalledWith('chrome-tabs', { agent_id: 'a', chrome_id: 'c1', expected_instance_id: 'i1' });

    rerender(<ChromeContent data={{ kind: 'chrome-tabs', agent: 'a', tabs: [] }} navigate={navigate} />);
    expect(screen.getByText('No authorized tabs.')).toBeInTheDocument();

    rerender(
      <ChromeContent
        data={{
          kind: 'chrome-tabs',
          agent: 'a',
          tabs: [{
            handle: { chrome_id: 'c1', instance_id: 'i1', tab_id: 't1' },
            url: 'https://example.test', origin: 'https://example.test', title: 'Example',
            active: true, access: 'interactive', tab_ownership: 'manual', document_epoch: 3,
            lease: null, viewport: { width: 800, height: 600, scroll_x: 0, scroll_y: 0, device_scale_factor: 1 },
          }],
        }}
        navigate={navigate}
      />,
    );
    fireEvent.click(screen.getByRole('button', { name: 'View tab' }));
    expect(navigate).toHaveBeenCalledWith('chrome-view', {
      agent_id: 'a', chrome_id: 'c1', expected_instance_id: 'i1', tab_id: 't1', document_epoch: 3,
    });
  });

  it('renders ChromeFrame when authorized and invalidates on image error', async () => {
    const pngB64 = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=';
    const call = vi.fn().mockResolvedValue({
      content: [],
      structuredContent: {
        outcome: 'ok', agent_id: 'a', chrome_id: 'c1', instance_id: 'i1',
        tabs: [{ handle: { chrome_id: 'c1', instance_id: 'i1', tab_id: 't1' }, document_epoch: 2 }],
      },
    });
    const controller = new WorkspaceController('chrome-view', call, vi.fn());
    controller.input({ agent_id: 'a', chrome_id: 'c1', expected_instance_id: 'i1', tab_id: 't1', document_epoch: 2 });
    controller.result({
      content: [{ type: 'image', mimeType: 'image/png', data: pngB64 }],
      structuredContent: {
        outcome: 'ok', agent_id: 'a', handle: { chrome_id: 'c1', instance_id: 'i1', tab_id: 't1' },
        document_epoch: 2, mime_type: 'image/png', width_px: 1, height_px: 1, byte_length: atob(pngB64).length,
      },
    });
    render(
      <RefreshProvider>
        <ChromeFrame view={controller.current} controller={controller} />
      </RefreshProvider>,
    );
    await waitFor(() => expect(screen.getByAltText('Captured browser viewport')).toBeInTheDocument());
    act(() => {
      fireEvent.error(screen.getByAltText('Captured browser viewport'));
    });
    expect(controller.current.error).toBe('The host could not display the PNG image.');
  });

  it('renders Workspace header actions, banners, and back/expand controls', () => {
    const controller = new WorkspaceController('chrome-list', vi.fn(), vi.fn());
    controller.input({ agent_id: 'a' });
    controller.result({ content: [], structuredContent: { outcome: 'ok', agent_id: 'a', instances: [] } });
    const toggle = vi.fn();
    render(
      <RefreshProvider>
        <Workspace
          view={{ ...controller.current, error: 'temporary issue', pending: true }}
          actions={controller}
          canBack={true}
          display={{ expanded: false, toggle }}
        />
      </RefreshProvider>,
    );
    expect(screen.getByRole('heading', { name: 'Chrome instances' })).toBeInTheDocument();
    expect(screen.getByRole('status')).toHaveTextContent('Refreshing…');
    expect(screen.getByRole('alert')).toHaveTextContent('Showing stale data.');
    fireEvent.click(screen.getByRole('button', { name: 'Expand' }));
    expect(toggle).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole('button', { name: 'Back' }));
  });
});
