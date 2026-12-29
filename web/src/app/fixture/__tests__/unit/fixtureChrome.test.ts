import { describe, expect, it } from 'vitest';
import { FIXTURE_AGENTS } from '../../fixtureData';
import {
  fixtureChromeScenario,
  fixtureChromeSurface,
  withFixtureChromeAgents,
} from '../../fixtureChrome';

interface AuthStatusReply {
  outcome: string;
  chrome_id: string;
  remote_control: {
    readiness: string;
    chrome_permissions_ready: boolean;
    default_profile: boolean;
    domain_allowlist_enabled: boolean;
    allowed_domains: string[];
    owned_tab_count: number;
  };
}

interface ListReply {
  outcome: string;
  instances: Array<{ chrome_id: string; ownership: string; shared_tabs: unknown[] }>;
}

interface TabsReply {
  outcome: string;
  tabs: Array<{ handle: { tab_id: string }; lease: { holder_kind: string } | null }>;
}

interface LeaseReply {
  outcome: string;
  lease?: { holder_kind: string; lease_generation: number };
}

interface SubscribeReply {
  outcome: string;
  subscription_id?: string;
  initial_frame?: { width_px: number } | null;
}

describe('fixtureChromeScenario & withFixtureChromeAgents', () => {
  it('recognizes all valid scenarios and returns null otherwise', () => {
    const valid = ['ready', 'external', 'auth-allowlist', 'auth-setup', 'conflict', 'revoked', 'empty', 'offline'];
    for (const s of valid) {
      expect(fixtureChromeScenario(`?chrome=${s}`)).toBe(s);
    }
    expect(fixtureChromeScenario('')).toBeNull();
    expect(fixtureChromeScenario('?chrome=unknown')).toBeNull();
  });

  it('augments agents only when ?chrome= is requested and marks devbox-01 offline for offline scenario', () => {
    expect(withFixtureChromeAgents(FIXTURE_AGENTS, '')).toBe(FIXTURE_AGENTS);

    const ready = withFixtureChromeAgents(FIXTURE_AGENTS, '?chrome=ready');
    expect(ready.every((a) => a.protocols?.protocols['chrome.list']?.versions[0] === 1)).toBe(true);
    expect(ready.every((a) => a.protocols?.protocols['chrome.auth-status']?.versions[0] === 1)).toBe(true);

    const offline = withFixtureChromeAgents(FIXTURE_AGENTS, '?chrome=offline');
    expect(offline.find((a) => a.agent_id === 'devbox-01')?.status).toBe('offline');
  });
});

describe('fixtureChromeSurface auth scenarios', () => {
  it('reports allowlist status and owned tab count for auth-allowlist scenario', async () => {
    const surface = fixtureChromeSurface('?chrome=auth-allowlist');
    const list = await surface.request<ListReply>('chrome.list', {});
    expect(list.instances[0]?.chrome_id).toBe('chr-ext-1');
    expect(list.instances[0]?.shared_tabs).toHaveLength(0);

    const tabs = await surface.request<TabsReply>('chrome.tabs', {});
    expect(tabs.tabs).toHaveLength(0);

    const status = await surface.request<AuthStatusReply>('chrome.auth-status', {});
    expect(status.remote_control.readiness).toBe('ready');
    expect(status.remote_control.default_profile).toBe(true);
    expect(status.remote_control.domain_allowlist_enabled).toBe(true);
    expect(status.remote_control.allowed_domains).toEqual(['github.com', 'docs.example']);
    expect(status.remote_control.owned_tab_count).toBe(1);
  });

  it('reports local_setup_required for auth-setup scenario', async () => {
    const surface = fixtureChromeSurface('?chrome=auth-setup');
    const status = await surface.request<AuthStatusReply>('chrome.auth-status', {});
    expect(status.remote_control.readiness).toBe('local_setup_required');
    expect(status.remote_control.chrome_permissions_ready).toBe(false);
    expect(status.remote_control.default_profile).toBe(false);
    expect(status.remote_control.domain_allowlist_enabled).toBe(false);
  });
});

describe('fixtureChromeSurface instance and lease scenarios', () => {
  it('supports ready, external, empty, and revoked wires', async () => {
    const ready = fixtureChromeSurface('?chrome=ready');
    expect((await ready.request<ListReply>('chrome.list', {})).instances[0]?.ownership).toBe('managed');
    expect((await ready.request<TabsReply>('chrome.tabs', {})).tabs).toHaveLength(1);
    expect((await ready.request<SubscribeReply>('chrome.view-subscribe', {})).initial_frame?.width_px).toBe(1280);
    expect((await ready.request<{ active: boolean }>('chrome.view-frame', {})).active).toBe(false);
    expect((await ready.request<{ unsubscribed: boolean }>('chrome.view-unsubscribe', {})).unsubscribed).toBe(true);
    expect((await ready.request<{ snapshot: { snapshot_id: string } }>('chrome.snapshot', {})).snapshot.snapshot_id).toBe('snap-1');
    expect((await ready.request<{ latest_seq: number }>('chrome.events', {})).latest_seq).toBe(0);
    expect((await ready.request<{ receipt: null }>('chrome.click', {})).receipt).toBeNull();
    ready.send('noop', {});
    expect(ready.subscribe('noop', () => undefined)()).toBeUndefined();

    const ext = fixtureChromeSurface('?chrome=external');
    expect((await ext.request<ListReply>('chrome.list', {})).instances[0]?.shared_tabs).toHaveLength(1);

    const empty = fixtureChromeSurface('?chrome=empty');
    expect((await empty.request<ListReply>('chrome.list', {})).instances).toHaveLength(0);
    expect((await empty.request<{ snapshot: { snapshot_id: string } }>('chrome.snapshot', {})).snapshot.snapshot_id).toBe('snap-1');

    const revoked = fixtureChromeSurface('?chrome=revoked');
    expect((await revoked.request<SubscribeReply>('chrome.view-subscribe', {})).outcome).toBe('permission_denied');
  });

  it('enforces lease conflict, takeover, and release', async () => {
    const surface = fixtureChromeSurface('?chrome=conflict');
    const refused = await surface.request<LeaseReply>('chrome.lease-acquire', { holder_id: 'human-1', takeover: false });
    expect(refused.outcome).toBe('conflict');

    const acquired = await surface.request<LeaseReply>('chrome.lease-acquire', { holder_id: 'human-1', takeover: true });
    expect(acquired.outcome).toBe('ok');
    expect(acquired.lease?.holder_kind).toBe('human');
    expect(acquired.lease?.lease_generation).toBe(2);

    const released = await surface.request<{ released: boolean }>('chrome.lease-release', {});
    expect(released.released).toBe(true);
  });
});
