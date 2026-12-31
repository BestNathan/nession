import { describe, expect, it } from 'vitest';
import type { ChromeInstanceView, ChromeLeaseView, ChromeTabView, ChromeViewFrame } from '../../contracts';
import {
  agentSupportsChrome,
  allowedLifecycleOperations,
  classifyChromeOutcome,
  evaluateInputGuard,
  formatLeaseHolder,
  formatViewportLabel,
  isExternalInstance,
  mapPointerToRemoteViewport,
  normalizeNavigateUrl,
  resolveChromeState,
  validateManagedCreateDraft,
} from '../../model';

function sampleInstance(overrides: Partial<ChromeInstanceView> = {}): ChromeInstanceView {
  return {
    agent_id: 'agent-1',
    chrome_id: 'chr-1',
    instance_id: 'inst-1',
    display_name: 'Managed QA',
    ownership: 'managed',
    mode: 'headless',
    transport: 'cdp',
    persistence: 'ephemeral',
    lifecycle: 'running',
    connection: 'connected',
    supported_operations: ['stop', 'delete'],
    shared_tabs: [],
    diagnostics: { pid: 100, started_at_ms: 1000, executable_version: '136.0', sandbox_enabled: true, last_error: null },
    ...overrides,
  };
}

function sampleTab(overrides: Partial<ChromeTabView> = {}): ChromeTabView {
  return {
    handle: { chrome_id: 'chr-1', instance_id: 'inst-1', tab_id: 'tab-1' },
    url: 'https://example.test/app',
    origin: 'https://example.test',
    title: 'Example App',
    active: true,
    access: 'interactive',
    tab_ownership: 'manual',
    document_epoch: 3,
    lease: null,
    viewport: { width: 1280, height: 720, scroll_x: 0, scroll_y: 0, device_scale_factor: 2 },
    ...overrides,
  };
}

function sampleFrame(overrides: Partial<ChromeViewFrame> = {}): ChromeViewFrame {
  return {
    handle: { chrome_id: 'chr-1', instance_id: 'inst-1', tab_id: 'tab-1' },
    subscription_id: 'sub-1',
    mode: 'screencast',
    document_epoch: 3,
    frame_seq: 12,
    timestamp_ms: 5000,
    mime_type: 'image/jpeg',
    width_px: 1280,
    height_px: 720,
    byte_length: 1024,
    viewport: { width: 1280, height: 720, scroll_x: 0, scroll_y: 0, device_scale_factor: 2 },
    image_b64: 'AAAA',
    ...overrides,
  };
}

function humanLease(overrides: Partial<ChromeLeaseView> = {}): ChromeLeaseView {
  return {
    lease_id: 'lease-1',
    lease_generation: 4,
    holder_id: 'human-1',
    holder_kind: 'human',
    acquired_at_ms: 1000,
    expires_at_ms: 99_999,
    ...overrides,
  };
}

describe('chrome capability model', () => {
  it('resolves availability from chrome.list v1 manifest and keeps active capability visible for recovery', () => {
    const supported = { protocols: { provider: 'agent-1', protocols: { 'chrome.list': { versions: [1] } } } };
    const unsupported = { protocols: { provider: 'agent-2', protocols: { 'git.status': { versions: [1] } } } };

    expect(agentSupportsChrome(supported)).toBe(true);
    expect(agentSupportsChrome(unsupported)).toBe(false);
    expect(resolveChromeState(supported)).toBe('available');
    expect(resolveChromeState(unsupported)).toBe('unavailable');
    expect(resolveChromeState(undefined)).toBe('unavailable');
    expect(resolveChromeState(unsupported, 'chrome')).toBe('available');
  });

  it('maps letterboxed pointer coordinates to remote CSS viewport and rejects padding clicks', () => {
    const frame = sampleFrame();
    // 16:9 image inside a 1280x1000 box -> rendered height = 720, vertical letterbox offset = 140
    const box = { boxWidth: 1280, boxHeight: 1000, imageWidth: 1280, imageHeight: 720 };

    expect(mapPointerToRemoteViewport(640, 50, box, frame)).toBeNull();
    expect(mapPointerToRemoteViewport(640, 500, box, frame)).toEqual({
      x: 640,
      y: 360,
      frame_seq: 12,
      viewport_width: 1280,
      viewport_height: 720,
      device_scale_factor: 2,
    });
  });

  it('enforces input fencing across observe, read-only, revoked, stale, offline, and replaced states', () => {
    const base = {
      instance: sampleInstance(),
      tab: sampleTab(),
      frame: sampleFrame(),
      lease: humanLease(),
      holderId: 'human-1',
      revoked: false,
      stale: false,
      nowMs: 5000,
    };

    expect(evaluateInputGuard(base).allowed).toBe(true);
    expect(evaluateInputGuard({ ...base, lease: null }).reason).toBe('observing');
    expect(evaluateInputGuard({ ...base, lease: humanLease({ holder_kind: 'agent', holder_id: 'ai-1' }) }).reason).toBe('observing');
    expect(evaluateInputGuard({ ...base, lease: humanLease({ expires_at_ms: 4000 }) }).reason).toBe('lease_expired');
    expect(evaluateInputGuard({ ...base, tab: sampleTab({ access: 'read_only' }) }).reason).toBe('read_only');
    expect(evaluateInputGuard({ ...base, revoked: true }).reason).toBe('revoked');
    expect(evaluateInputGuard({ ...base, stale: true }).reason).toBe('stale_frame');
    expect(evaluateInputGuard({ ...base, frame: sampleFrame({ document_epoch: 2 }) }).reason).toBe('stale_frame');
    expect(evaluateInputGuard({ ...base, instance: sampleInstance({ connection: 'replaced' }) }).reason).toBe('instance_replaced');
    expect(evaluateInputGuard({ ...base, instance: sampleInstance({ connection: 'offline' }) }).reason).toBe('instance_offline');
  });

  it('validates managed creation drafts against host availability probes', () => {
    const headlessOnly = {
      executable_found: true,
      executable_version: '136.0',
      headless_supported: true,
      headful_supported: false,
      sandbox_supported: true,
      issues: [],
    };
    expect(
      validateManagedCreateDraft(
        { displayName: 'QA', mode: 'headful', persistence: 'ephemeral', autoStart: true },
        headlessOnly,
      ).valid,
    ).toBe(false);
    expect(
      validateManagedCreateDraft(
        { displayName: 'QA', mode: 'headless', persistence: 'persistent', autoStart: true },
        headlessOnly,
      ).valid,
    ).toBe(true);
    expect(
      validateManagedCreateDraft(
        { displayName: '   ', mode: 'headless', persistence: 'ephemeral', autoStart: true },
        headlessOnly,
      ).valid,
    ).toBe(false);
  });

  it('restricts external instances to disconnect-only and classifies permission_denied as clearFrame', () => {
    const ext = sampleInstance({
      ownership: 'external',
      supported_operations: ['stop', 'delete', 'purge', 'disconnect'],
    });
    expect(allowedLifecycleOperations(ext)).toEqual(['disconnect']);
    expect(classifyChromeOutcome('permission_denied').clearFrame).toBe(true);
    expect(classifyChromeOutcome('stale').clearFrame).toBe(false);
    const upgradeRequired = classifyChromeOutcome('unsupported', 'chrome_extension_upgrade_required');
    expect(upgradeRequired.category).toBe('unsupported');
    expect(upgradeRequired.title).toContain('upgrade required');
    expect(upgradeRequired.detail).toContain('nession chrome upgrade');
    expect(upgradeRequired.detail).toContain('chrome://extensions');
    expect(formatLeaseHolder(humanLease({ holder_kind: 'agent', holder_id: 'claude' }), 'human-1')).toContain('AI agent');
    expect(formatLeaseHolder(null, 'human-1')).toBe('No active controller');
    expect(formatLeaseHolder(humanLease({ holder_kind: 'human', holder_id: 'human-1' }), 'human-1')).toBe('You hold control');
    expect(formatLeaseHolder(humanLease({ holder_kind: 'human', holder_id: 'other' }), 'human-1')).toContain('Another user');
    expect(formatLeaseHolder(humanLease({ holder_kind: 'cli', holder_id: 'cli-1' }), 'human-1')).toContain('CLI (cli-1)');
    expect(isExternalInstance(ext)).toBe(true);
    expect(isExternalInstance(sampleInstance())).toBe(false);
    expect(allowedLifecycleOperations(sampleInstance({ supported_operations: ['stop', 'delete'] }))).toEqual(['stop', 'delete']);
    expect(formatViewportLabel(null)).toBe('Viewport unknown');
    expect(formatViewportLabel({ width: 1280.4, height: 720.2, scroll_x: 0, scroll_y: 0, device_scale_factor: 2 })).toBe('1280×720 @2x');
    expect(classifyChromeOutcome('ok').category).toBe('none');
    expect(classifyChromeOutcome('offline').category).toBe('offline');
    expect(classifyChromeOutcome('unavailable', 'down').detail).toBe('down');
    expect(classifyChromeOutcome('conflict').category).toBe('conflict');
    expect(classifyChromeOutcome('unsupported').title).toBe('Unsupported operation');
    expect(classifyChromeOutcome('not_found').category).toBe('not_found');
    expect(classifyChromeOutcome('confirmation_required').category).toBe('confirmation_required');
    expect(classifyChromeOutcome('quota_exceeded').category).toBe('invalid');
    expect(classifyChromeOutcome('invalid_request', 'bad').detail).toBe('bad');
    expect(normalizeNavigateUrl('example.com')).toBe('https://example.com');
    expect(normalizeNavigateUrl('https://already.example/path')).toBe('https://already.example/path');
    expect(normalizeNavigateUrl('   ')).toBeNull();
  });
});
