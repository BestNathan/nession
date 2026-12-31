/**
 * Pure Chrome Workspace domain model (#5310).
 *
 * Owns capability availability resolution, pointer-to-viewport coordinate
 * mapping, input fencing guards, managed instance form validation, and
 * truthful failure/lease classification. Zero React or transport imports.
 */

import type { CapabilityId, CapabilityState } from '@/product/capability';
import type { Agent } from '@/types';
import {
  ListProtocol,
  ListVersion,
  type ChromeCoordinateTarget,
  type ChromeInstanceView,
  type ChromeLeaseView,
  type ChromeMode,
  type ChromeOutcomeCode,
  type ChromePersistence,
  type ChromeRuntimeAvailability,
  type ChromeTabView,
  type ChromeViewFrame,
  type ChromeViewportMetrics,
} from './contracts';

export const CHROME_CAPABILITY_ID: CapabilityId = 'chrome';
export const CHROME_TITLE = 'Chrome';
export const MAX_CHROME_DISPLAY_NAME_LEN = 128;

/**
 * Whether an Agent advertises the `chrome.list` v1 Protocol Unit.
 *
 * Availability is manifest-backed: an Agent with a usable launch or
 * attachment path advertises `chrome.list` v1 even when its instance list is
 * empty; an Agent without it hides the capability.
 */
export function agentSupportsChrome(agent: Pick<Agent, 'protocols'> | undefined): boolean {
  const versions = agent?.protocols?.protocols?.[ListProtocol]?.versions;
  return Array.isArray(versions) && versions.includes(ListVersion);
}

/**
 * Whether an Agent advertises a specific Chrome protocol unit at v1.
 */
export function agentSupportsChromeUnit(
  agent: Pick<Agent, 'protocols'> | undefined,
  unit: string,
  version = 1,
): boolean {
  const versions = agent?.protocols?.protocols?.[unit]?.versions;
  return Array.isArray(versions) && versions.includes(version);
}

/**
 * Capability presence for the Workspace provider (#5310 SC-01).
 *
 * - Available when the current Agent advertises `chrome.list` v1 (even if the
 *   instance list is empty).
 * - Hidden (`unavailable`) when unsupported.
 * - If Chrome is already the active capability when the Agent becomes offline
 *   or unsupported, remain `available` so the view renders recovery/stale state
 *   instead of silently disappearing.
 */
export function resolveChromeState(
  agent: Pick<Agent, 'protocols'> | undefined,
  activeCapabilityId?: CapabilityId,
): CapabilityState {
  if (agentSupportsChrome(agent)) {
    return 'available';
  }
  if (activeCapabilityId === CHROME_CAPABILITY_ID) {
    return 'available';
  }
  return 'unavailable';
}

export interface RenderedImageBox {
  /** Rendered element bounding rect width in CSS px. */
  boxWidth: number;
  /** Rendered element bounding rect height in CSS px. */
  boxHeight: number;
  /** Natural image pixel width. */
  imageWidth: number;
  /** Natural image pixel height. */
  imageHeight: number;
}

/**
 * Map a pointer event inside a letterboxed `object-contain` viewport box to
 * exact remote CSS viewport coordinates bound to the displayed frame sequence.
 *
 * Returns `null` if the click lands in letterbox padding or if geometry is
 * invalid, so out-of-frame clicks are never silently clamped into unintended
 * remote page targets.
 */
export function mapPointerToRemoteViewport(
  localX: number,
  localY: number,
  box: RenderedImageBox,
  frame: Pick<ChromeViewFrame, 'frame_seq' | 'viewport'>,
): ChromeCoordinateTarget | null {
  const { boxWidth, boxHeight, imageWidth, imageHeight } = box;
  const { viewport } = frame;
  if (
    boxWidth <= 0 ||
    boxHeight <= 0 ||
    imageWidth <= 0 ||
    imageHeight <= 0 ||
    viewport.width <= 0 ||
    viewport.height <= 0
  ) {
    return null;
  }

  const boxAspect = boxWidth / boxHeight;
  const imageAspect = imageWidth / imageHeight;

  let renderWidth: number;
  let renderHeight: number;
  let offsetX: number;
  let offsetY: number;

  if (imageAspect > boxAspect) {
    renderWidth = boxWidth;
    renderHeight = boxWidth / imageAspect;
    offsetX = 0;
    offsetY = (boxHeight - renderHeight) / 2;
  } else {
    renderHeight = boxHeight;
    renderWidth = boxHeight * imageAspect;
    offsetX = (boxWidth - renderWidth) / 2;
    offsetY = 0;
  }

  const relX = localX - offsetX;
  const relY = localY - offsetY;
  if (relX < 0 || relX > renderWidth || relY < 0 || relY > renderHeight) {
    return null;
  }

  const normX = relX / renderWidth;
  const normY = relY / renderHeight;

  return {
    x: Math.round(normX * viewport.width * 100) / 100,
    y: Math.round(normY * viewport.height * 100) / 100,
    frame_seq: frame.frame_seq,
    viewport_width: viewport.width,
    viewport_height: viewport.height,
    device_scale_factor: viewport.device_scale_factor,
  };
}

export type ChromeInputGuardReason =
  | 'no_instance'
  | 'instance_offline'
  | 'instance_replaced'
  | 'no_tab'
  | 'read_only'
  | 'observing'
  | 'lease_expired'
  | 'revoked'
  | 'stale_frame';

export interface ChromeInputGuardResult {
  allowed: boolean;
  reason?: ChromeInputGuardReason;
  message?: string;
}

export function isHumanLeaseActive(
  lease: ChromeLeaseView | null | undefined,
  holderId: string,
  nowMs: number,
): boolean {
  if (!lease) {
    return false;
  }
  return (
    lease.holder_kind === 'human' &&
    lease.holder_id === holderId &&
    lease.expires_at_ms > nowMs
  );
}

/**
 * Pure input fencing guard (#5310 SC-03 / SC-04).
 *
 * Refuses pointer/keyboard/scroll input while observing, read-only, revoked,
 * offline, replaced, or displaying a stale document generation.
 */
export function evaluateInputGuard(args: {
  instance: ChromeInstanceView | null;
  tab: ChromeTabView | null;
  frame: ChromeViewFrame | null;
  lease: ChromeLeaseView | null;
  holderId: string;
  revoked: boolean;
  stale: boolean;
  nowMs?: number;
}): ChromeInputGuardResult {
  const { instance, tab, frame, lease, holderId, revoked, stale } = args;
  const nowMs = args.nowMs ?? Date.now();

  if (!instance) {
    return { allowed: false, reason: 'no_instance', message: 'Select a Chrome instance first.' };
  }
  if (instance.connection === 'replaced') {
    return {
      allowed: false,
      reason: 'instance_replaced',
      message: 'This Chrome instance was replaced. Refresh and explicitly re-select it.',
    };
  }
  if (instance.connection !== 'connected' || instance.lifecycle !== 'running') {
    return {
      allowed: false,
      reason: 'instance_offline',
      message: 'Chrome instance is not connected and running.',
    };
  }
  if (revoked) {
    return {
      allowed: false,
      reason: 'revoked',
      message: 'Tab authorization was revoked. Grant access again in Chrome before interacting.',
    };
  }
  if (!tab) {
    return { allowed: false, reason: 'no_tab', message: 'Select an authorized tab first.' };
  }
  if (tab.access !== 'interactive') {
    return {
      allowed: false,
      reason: 'read_only',
      message: 'This tab is shared read-only. Grant Interactive access in Chrome to control it.',
    };
  }
  if (!lease || lease.holder_kind !== 'human' || lease.holder_id !== holderId) {
    return {
      allowed: false,
      reason: 'observing',
      message: 'Observing only. Take control to send input to this tab.',
    };
  }
  if (lease.expires_at_ms <= nowMs) {
    return {
      allowed: false,
      reason: 'lease_expired',
      message: 'Control lease expired. Take control again to continue.',
    };
  }
  if (stale || (frame !== null && frame.document_epoch !== tab.document_epoch)) {
    return {
      allowed: false,
      reason: 'stale_frame',
      message: 'Displayed page frame is stale. Refresh before sending input.',
    };
  }

  return { allowed: true };
}

export interface ManagedCreateDraft {
  displayName: string;
  mode: ChromeMode;
  persistence: ChromePersistence;
  autoStart: boolean;
}

export interface ManagedCreateValidation {
  valid: boolean;
  trimmedName: string;
  errors: string[];
}

export function validateManagedCreateDraft(
  draft: ManagedCreateDraft,
  availability: ChromeRuntimeAvailability | null,
): ManagedCreateValidation {
  const errors: string[] = [];
  const trimmedName = draft.displayName.trim();

  if (!trimmedName) {
    errors.push('Instance name is required.');
  } else if (trimmedName.length > MAX_CHROME_DISPLAY_NAME_LEN) {
    errors.push(`Instance name must be ${MAX_CHROME_DISPLAY_NAME_LEN} characters or fewer.`);
  } else if ([...trimmedName].some((ch) => ch.charCodeAt(0) < 0x20 || ch.charCodeAt(0) === 0x7f)) {
    errors.push('Instance name cannot contain control characters.');
  }

  if (draft.mode !== 'headless' && draft.mode !== 'headful') {
    errors.push('Choose Headless or Headful mode.');
  } else if (availability) {
    if (!availability.executable_found) {
      errors.push('No usable Chrome executable was found on this Agent.');
    } else if (draft.mode === 'headful' && !availability.headful_supported) {
      errors.push('Headful mode is not supported on this Agent (no usable display).');
    } else if (draft.mode === 'headless' && !availability.headless_supported) {
      errors.push('Headless mode is not supported on this Agent.');
    }
  }

  if (draft.persistence !== 'persistent' && draft.persistence !== 'ephemeral') {
    errors.push('Managed instances must use Persistent or Ephemeral storage.');
  }

  return {
    valid: errors.length === 0,
    trimmedName,
    errors,
  };
}

export type ChromeFailureCategory =
  | 'none'
  | 'unauthorized'
  | 'offline'
  | 'replaced'
  | 'stale'
  | 'conflict'
  | 'unsupported'
  | 'not_found'
  | 'confirmation_required'
  | 'invalid';

export interface ChromeFailureDescriptor {
  category: ChromeFailureCategory;
  title: string;
  detail: string;
  /** Whether the currently rendered frame MUST be cleared (true on revoke/unauth). */
  clearFrame: boolean;
}

function classifyUnsupportedOutcome(error?: string | null): ChromeFailureDescriptor {
  if (error === 'chrome_extension_upgrade_required') {
    return {
      category: 'unsupported',
      title: 'Chrome extension upgrade required',
      detail: 'The paired Chrome extension is incompatible with this Agent version. Run `nession chrome upgrade` and click Reload in chrome://extensions.',
      clearFrame: false,
    };
  }
  return {
    category: 'unsupported',
    title: 'Unsupported operation',
    detail: error || 'This operation is not supported by the current Agent or Chrome instance.',
    clearFrame: false,
  };
}

export function classifyChromeOutcome(
  outcome: ChromeOutcomeCode,
  error?: string | null,
): ChromeFailureDescriptor {
  switch (outcome) {
    case 'ok':
      return { category: 'none', title: '', detail: '', clearFrame: false };
    case 'permission_denied':
      return {
        category: 'unauthorized',
        title: 'Authorization revoked or denied',
        detail: error || 'This tab is no longer authorized for remote access.',
        clearFrame: true,
      };
    case 'offline':
    case 'unavailable':
      return {
        category: 'offline',
        title: 'Chrome unavailable',
        detail: error || 'The Chrome instance or Agent is currently offline.',
        clearFrame: false,
      };
    case 'stale':
      return {
        category: 'stale',
        title: 'Stale page or instance generation',
        detail: error || 'The page navigated or the instance restarted. Refresh to continue.',
        clearFrame: false,
      };
    case 'conflict':
      return {
        category: 'conflict',
        title: 'Control lease conflict',
        detail: error || 'Another holder currently controls this tab.',
        clearFrame: false,
      };
    case 'unsupported':
      return classifyUnsupportedOutcome(error);
    case 'not_found':
      return {
        category: 'not_found',
        title: 'Resource not found',
        detail: error || 'The selected Chrome instance or tab no longer exists.',
        clearFrame: false,
      };
    case 'confirmation_required':
      return {
        category: 'confirmation_required',
        title: 'Confirmation required',
        detail: error || 'Explicit confirmation is required before proceeding.',
        clearFrame: false,
      };
    case 'quota_exceeded':
    case 'invalid_request':
      return {
        category: 'invalid',
        title: 'Request rejected',
        detail: error || 'The request was rejected by the Chrome runtime.',
        clearFrame: false,
      };
  }
}

export function isExternalInstance(instance: Pick<ChromeInstanceView, 'ownership'>): boolean {
  return instance.ownership === 'external';
}

/**
 * External instances can ONLY be disconnected — never stopped, deleted, or purged (#5310 SC-02).
 */
export function allowedLifecycleOperations(
  instance: Pick<ChromeInstanceView, 'ownership' | 'supported_operations'>,
): ChromeInstanceView['supported_operations'] {
  if (instance.ownership === 'external') {
    return instance.supported_operations.filter((op) => op === 'disconnect');
  }
  return instance.supported_operations;
}

export function formatLeaseHolder(
  lease: ChromeLeaseView | null | undefined,
  localHolderId: string,
): string {
  if (!lease) {
    return 'No active controller';
  }
  if (lease.holder_kind === 'human' && lease.holder_id === localHolderId) {
    return 'You hold control';
  }
  if (lease.holder_kind === 'agent') {
    return `AI agent (${lease.holder_id}) holds control`;
  }
  if (lease.holder_kind === 'cli') {
    return `CLI (${lease.holder_id}) holds control`;
  }
  return `Another user (${lease.holder_id}) holds control`;
}

export function formatViewportLabel(viewport: ChromeViewportMetrics | null | undefined): string {
  if (!viewport) {
    return 'Viewport unknown';
  }
  return `${Math.round(viewport.width)}×${Math.round(viewport.height)} @${viewport.device_scale_factor}x`;
}

export function normalizeNavigateUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) {
    return null;
  }
  if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(trimmed)) {
    return trimmed;
  }
  return `https://${trimmed}`;
}
