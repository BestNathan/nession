import { ProtocolDirectory } from '@/platform/protocol';
import type { PluginSurface } from '@/platform/socket/types';
import type { Agent } from '@/types';
import {
  CHROME_AUTOMATION_UNITS,
  type ChromeAuthRequestView,
  type ChromeInstanceView,
  type ChromeLeaseView,
  type ChromeTabView,
  type ChromeViewFrame,
} from '@/capabilities/chrome';

const FIXTURE_PNG_B64 =
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=';

export type FixtureChromeScenario =
  | 'ready'
  | 'external'
  | 'auth-pending'
  | 'auth-setup'
  | 'conflict'
  | 'revoked'
  | 'empty'
  | 'offline';

export function fixtureChromeScenario(search: string): FixtureChromeScenario | null {
  const raw = new URLSearchParams(search).get('chrome');
  if (
    raw === 'ready' ||
    raw === 'external' ||
    raw === 'auth-pending' ||
    raw === 'auth-setup' ||
    raw === 'conflict' ||
    raw === 'revoked' ||
    raw === 'empty' ||
    raw === 'offline'
  ) {
    return raw;
  }
  return null;
}

const ALL_CHROME_UNITS: Record<string, { versions: number[] }> = Object.fromEntries(
  [
    'chrome.list', 'chrome.status', 'chrome.create', 'chrome.start', 'chrome.stop',
    'chrome.delete', 'chrome.disconnect',
    ...Object.values(CHROME_AUTOMATION_UNITS),
  ].map((u) => [u, { versions: [1] }]),
);

/**
 * Augment fixture agents with Chrome protocol support ONLY when `?chrome=` is
 * explicitly requested, preserving all existing golden fixture baselines.
 */
export function withFixtureChromeAgents(agents: Agent[], search: string): Agent[] {
  const scenario = fixtureChromeScenario(search);
  if (!scenario) {
    return agents;
  }
  return agents.map((agent) => ({
    ...agent,
    status: scenario === 'offline' && agent.agent_id === 'devbox-01' ? 'offline' : agent.status,
    protocols: {
      provider: agent.agent_id,
      protocols: {
        ...(agent.protocols?.protocols ?? {}),
        ...ALL_CHROME_UNITS,
      },
    },
  }));
}

function makeFixtureInstances(agentId: string, scenario: FixtureChromeScenario): ChromeInstanceView[] {
  if (scenario === 'empty') {
    return [];
  }
  if (scenario === 'external' || scenario === 'auth-pending' || scenario === 'auth-setup') {
    const sharedTabs =
      scenario === 'external'
        ? [{ handle: { chrome_id: 'chr-ext-1', instance_id: 'inst-ext-1', tab_id: 'tab-1' }, origin: 'https://fixture.local', access: 'interactive' as const, tab_ownership: 'manual' as const }]
        : [];
    return [
      {
        agent_id: agentId,
        chrome_id: 'chr-ext-1',
        instance_id: 'inst-ext-1',
        display_name: 'Personal Chrome',
        ownership: 'external',
        mode: 'headful',
        transport: 'extension',
        persistence: 'external',
        lifecycle: 'running',
        connection: 'connected',
        supported_operations: ['disconnect'],
        shared_tabs: sharedTabs,
        diagnostics: { pid: null, started_at_ms: 1000, executable_version: '136.0', sandbox_enabled: true, last_error: null },
      },
    ];
  }
  return [
    {
      agent_id: agentId,
      chrome_id: 'chr-managed-1',
      instance_id: 'inst-1',
      display_name: 'Managed QA',
      ownership: 'managed',
      mode: 'headless',
      transport: 'cdp',
      persistence: 'ephemeral',
      lifecycle: 'running',
      connection: 'connected',
      supported_operations: ['stop', 'delete'],
      shared_tabs: [{ handle: { chrome_id: 'chr-managed-1', instance_id: 'inst-1', tab_id: 'tab-1' }, origin: 'https://fixture.local', access: 'interactive', tab_ownership: 'manual' }],
      diagnostics: { pid: 4242, started_at_ms: 1000, executable_version: '136.0', sandbox_enabled: true, last_error: null },
    },
  ];
}

function makeFixtureSnapshot(tab: ChromeTabView | undefined) {
  return {
    handle: tab?.handle ?? { chrome_id: 'chr-managed-1', instance_id: 'inst-1', tab_id: 'tab-1' },
    snapshot_id: 'snap-1',
    document_epoch: 3,
    url: 'https://fixture.local/dashboard',
    origin: 'https://fixture.local',
    title: 'Fixture Dashboard',
    elements: [{ ref_id: 'e1', role: 'button', name: 'Continue', tag: 'button', interactive: true, disabled: false, redacted: false }],
    readable_text: 'Fixture Dashboard readable text',
    truncated: false,
  };
}

interface FixtureAuthPolicy {
  policy_id: string;
  principal_id: string;
  chrome_id: string;
  origin: string;
  scope: 'read_only' | 'read_and_navigate' | 'interactive';
  decision: 'allow_once' | 'always_allow' | 'deny';
  policy_revision: number;
  created_at_ms: number;
  updated_at_ms: number;
}

function createFixtureAuthHandlers(agentId: string, chromeId: string, instanceId: string, scenario: FixtureChromeScenario) {
  let policyRevision = 1;
  let policies: FixtureAuthPolicy[] = [];
  let requests: ChromeAuthRequestView[] =
    scenario === 'auth-pending'
      ? [
          {
            auth_request_id: 'req-5712',
            nonce: 'nonce-5712',
            principal_id: 'authenticated_owner',
            agent_id: agentId,
            chrome_id: chromeId,
            instance_id: instanceId,
            origin: 'https://fixture.example',
            purpose: 'Read PR checks',
            scope: 'read_and_navigate' as const,
            task_id: 'task-5712',
            status: 'pending' as const,
            policy_revision: 1,
            created_at_ms: Date.now() - 2000,
            expires_at_ms: Date.now() + 120_000,
            handoff_url_path: `/workspace?tool=chrome&chrome_id=${chromeId}&auth_request_id=req-5712`,
          },
        ]
      : [];

  return (wire: string, payload: Record<string, unknown>): unknown | undefined => {
    if (wire === 'chrome.auth-status') {
      const isSetup = scenario === 'auth-setup';
      return {
        outcome: 'ok',
        agent_id: agentId,
        chrome_id: chromeId,
        instance_id: instanceId,
        remote_control: {
          supported: true,
          opt_in_enabled: true,
          chrome_permissions_ready: !isSetup,
          default_profile: !isSetup,
          readiness: isSetup ? 'local_setup_required' : 'ready',
          policy_revision: policyRevision,
          active_policy_count: policies.length,
          pending_request_count: requests.filter((r) => r.status === 'pending').length,
          owned_tab_count: 0,
        },
        policies,
        requests,
        audit: [],
      };
    }
    if (wire === 'chrome.auth-decide') {
      const reqId = String(payload.auth_request_id ?? '');
      const decision = String(payload.decision ?? 'deny') as 'allow_once' | 'always_allow' | 'deny';
      const matched = requests.find((r) => r.auth_request_id === reqId);
      if (!matched) {
        return { outcome: 'not_found', agent_id: agentId, chrome_id: chromeId, request: null, error: 'request_not_found' };
      }
      policyRevision += 1;
      const status = decision === 'always_allow' ? 'allowed_persistent' as const : decision === 'allow_once' ? 'allowed_once' as const : 'denied' as const;
      requests = requests.map((r) => (r.auth_request_id === reqId ? { ...r, status, policy_revision: policyRevision } : r));
      if (decision === 'always_allow') {
        policies = [
          ...policies.filter((p) => p.origin !== matched.origin),
          { policy_id: `pol-${policyRevision}`, principal_id: 'authenticated_owner', chrome_id: matched.chrome_id, origin: matched.origin, scope: matched.scope, decision: 'always_allow', policy_revision: policyRevision, created_at_ms: Date.now(), updated_at_ms: Date.now() },
        ];
      }
      return { outcome: 'ok', agent_id: agentId, chrome_id: matched.chrome_id, request: requests.find((r) => r.auth_request_id === reqId) ?? null };
    }
    if (wire === 'chrome.auth-revoke') {
      const origin = typeof payload.origin === 'string' && payload.origin ? payload.origin : null;
      policyRevision += 1;
      policies = origin ? policies.filter((p) => p.origin !== origin) : [];
      return { outcome: 'ok', agent_id: agentId, chrome_id: chromeId, policy_revision: policyRevision, detached_tab_count: 0 };
    }
    return undefined;
  };
}

function makeFixtureFrame(activeInst: ChromeInstanceView | undefined): ChromeViewFrame | null {
  if (!activeInst) { return null; }
  return {
    handle: { chrome_id: activeInst.chrome_id, instance_id: activeInst.instance_id ?? 'inst-1', tab_id: 'tab-1' },
    subscription_id: 'sub-fixture-1',
    mode: 'screencast',
    document_epoch: 3,
    frame_seq: 1,
    timestamp_ms: Date.now(),
    mime_type: 'image/png',
    width_px: 1280,
    height_px: 720,
    byte_length: 68,
    viewport: { width: 1280, height: 720, scroll_x: 0, scroll_y: 0, device_scale_factor: 1 },
    image_b64: FIXTURE_PNG_B64,
  };
}

function makeFixtureTabs(activeInst: ChromeInstanceView | undefined, scenario: FixtureChromeScenario, currentLease: ChromeLeaseView | null): ChromeTabView[] {
  if (!activeInst || scenario === 'auth-pending' || scenario === 'auth-setup') { return []; }
  return [
    {
      handle: { chrome_id: activeInst.chrome_id, instance_id: activeInst.instance_id ?? 'inst-1', tab_id: 'tab-1' },
      url: 'https://fixture.local/dashboard',
      origin: 'https://fixture.local',
      title: 'Fixture Dashboard',
      active: true,
      access: 'interactive',
      tab_ownership: 'manual',
      document_epoch: 3,
      lease: currentLease,
      viewport: { width: 1280, height: 720, scroll_x: 0, scroll_y: 0, device_scale_factor: 1 },
    },
  ];
}

export function fixtureChromeSurface(search: string): PluginSurface {
  const scenario = fixtureChromeScenario(search) ?? 'ready';
  const agentId = 'devbox-01';
  const protocols = new ProtocolDirectory();
  protocols.publish(new Map([[agentId, { provider: agentId, protocols: ALL_CHROME_UNITS }]]));

  const instances = makeFixtureInstances(agentId, scenario);
  const activeInst = instances[0];
  const aiLease: ChromeLeaseView = {
    lease_id: 'lease-ai-1',
    lease_generation: 1,
    holder_id: 'claude-agent',
    holder_kind: 'agent',
    acquired_at_ms: Date.now() - 5000,
    expires_at_ms: Date.now() + 60_000,
  };
  let currentLease: ChromeLeaseView | null = scenario === 'conflict' ? aiLease : null;
  const tabs = makeFixtureTabs(activeInst, scenario, currentLease);
  const frame = makeFixtureFrame(activeInst);
  const handleAuth = createFixtureAuthHandlers(agentId, activeInst?.chrome_id ?? 'chr-ext-1', activeInst?.instance_id ?? 'inst-ext-1', scenario);

  const request = async <T,>(wire: string, payload: Record<string, unknown>): Promise<T> => {
    const authReply = handleAuth(wire, payload);
    if (authReply !== undefined) { return authReply as T; }
    switch (wire) {
      case 'chrome.list':
        return {
          outcome: 'ok',
          agent_id: agentId,
          availability: { executable_found: true, executable_version: '136.0', headless_supported: true, headful_supported: false, sandbox_supported: true, issues: [] },
          instances,
        } as T;
      case 'chrome.tabs':
        return { outcome: 'ok', agent_id: agentId, chrome_id: activeInst?.chrome_id ?? 'chr-managed-1', instance_id: activeInst?.instance_id ?? 'inst-1', tabs: tabs.map((t) => ({ ...t, lease: currentLease })) } as T;
      case 'chrome.view-subscribe':
        return (scenario === 'revoked'
          ? { outcome: 'permission_denied', agent_id: agentId, error: 'Tab access revoked by user' }
          : { outcome: 'ok', agent_id: agentId, subscription_id: 'sub-fixture-1', mode: 'screencast', document_epoch: 3, initial_frame: frame }) as T;
      case 'chrome.view-frame':
        return { outcome: 'ok', agent_id: agentId, active: false, dropped_frames: 0, frame: null } as T;
      case 'chrome.view-unsubscribe':
        return { outcome: 'ok', agent_id: agentId, unsubscribed: true } as T;
      case 'chrome.lease-acquire':
        if (currentLease && currentLease.holder_kind !== 'human' && !payload.takeover) {
          return { outcome: 'conflict', agent_id: agentId, current_holder: currentLease, error: 'Held by AI agent' } as T;
        }
        currentLease = { lease_id: 'lease-human-1', lease_generation: (currentLease?.lease_generation ?? 0) + 1, holder_id: String(payload.holder_id ?? 'human-web'), holder_kind: 'human', acquired_at_ms: Date.now(), expires_at_ms: Date.now() + 120_000 };
        return { outcome: 'ok', agent_id: agentId, lease: currentLease } as T;
      case 'chrome.lease-release':
        currentLease = null;
        return { outcome: 'ok', agent_id: agentId, released: true } as T;
      case 'chrome.snapshot':
        return { outcome: 'ok', agent_id: agentId, snapshot: makeFixtureSnapshot(tabs[0]) } as T;
      case 'chrome.events':
        return { outcome: 'ok', agent_id: agentId, latest_seq: 0, events: [] } as T;
      default:
        return { outcome: 'ok', agent_id: agentId, receipt: null } as T;
    }
  };

  return { protocols, request, send: () => undefined, subscribe: () => () => undefined } as unknown as PluginSurface;
}
