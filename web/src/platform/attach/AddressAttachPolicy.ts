import type { AttachInfo } from '@/types';
import type { AddressProbeState } from '@/platform/probe/types';

function probePriority(probe: AddressProbeState | undefined): number {
  if (probe?.reachability === 'reachable') {
    // HTTP and legacy WS measure different work. Compare latency only within
    // the same method and prefer the canonical HTTP observation across methods.
    return probe.method === 'http' ? 0 : 1;
  }
  return probe?.reachability === 'unreachable' ? 3 : 2;
}

export function rankObservedAddresses(
  urls: string[],
  addresses: AttachInfo['addresses'],
  observations: AddressProbeState[],
): string[] {
  const advertised = new Map(addresses?.map((address) => [address.url, address.probe_url ?? null]));
  const facts = new Map(observations
    .filter((state) => advertised.get(state.wsUrl) === (state.probeUrl ?? null))
    .map((state) => [state.wsUrl, state]));
  return [...urls].sort((a, b) => {
    const left = facts.get(a);
    const right = facts.get(b);
    return probePriority(left) - probePriority(right)
      || (left?.latencyMs ?? 0) - (right?.latencyMs ?? 0);
  });
}

export type AddressPolicyAction =
  | { type: 'none' }
  | { type: 'next-candidate' }
  | { type: 'force-relay' }
  | { type: 'transport-exhausted'; manualRoute: boolean };

export interface AddressAttachPolicyConfig {
  attachInfo: AttachInfo | null;
  orderedUrls: string[] | null;
  manualOverride: string | null;
  forcedRelay: boolean;
  /** Current candidate URLs, ranked best-first. */
  addressUrls: string[];
}

/**
 * Pure address rotation + relay fallback policy extracted from useP2PAttachTransport.
 */
export class AddressAttachPolicy {
  private selectedUrl: string | null;
  private readonly failedUrls = new Set<string>();

  constructor(private config: AddressAttachPolicyConfig) {
    this.selectedUrl = config.addressUrls[0] ?? null;
  }

  get activeUrl(): string | null {
    const { attachInfo, forcedRelay, manualOverride } = this.config;
    const isP2P = attachInfo?.mode === 'p2p' && !forcedRelay;
    if (!isP2P) {
      return null;
    }
    if (manualOverride) {
      return manualOverride;
    }
    return this.selectedUrl;
  }

  get isP2P(): boolean {
    const { attachInfo, forcedRelay } = this.config;
    return attachInfo?.mode === 'p2p' && !forcedRelay;
  }

  /**
   * Whether the address was pinned by the user rather than chosen from a plan.
   *
   * This is the one route with no next candidate: `onCandidateDisconnected`
   * sends it straight to `transport-exhausted`, so a spent budget there is
   * terminal unless the transport keeps probing by itself (#1263).
   */
  get isManualRoute(): boolean {
    return this.config.manualOverride !== null;
  }

  update(config: Partial<AddressAttachPolicyConfig>): AddressPolicyAction {
    const previous = this.config.attachInfo;
    this.config = { ...this.config, ...config };
    if (previous?.session_id !== this.config.attachInfo?.session_id
      || previous?.agent_token !== this.config.attachInfo?.agent_token) {
      this.failedUrls.clear();
    }
    const urls = this.config.addressUrls;
    for (const url of this.failedUrls) {
      if (!urls.includes(url)) {
        this.failedUrls.delete(url);
      }
    }
    if (this.selectedUrl === null || !urls.includes(this.selectedUrl)) {
      this.selectedUrl = urls.find((url) => !this.failedUrls.has(url)) ?? null;
    }
    return { type: 'none' };
  }

  selectPrepared(url: string): void {
    this.selectedUrl = url;
  }

  resetSelection(): void {
    this.failedUrls.clear();
    this.selectedUrl = this.config.addressUrls[0] ?? null;
  }

  private nextCandidate(): string | undefined {
    return this.config.addressUrls.find((url) => url !== this.selectedUrl && !this.failedUrls.has(url));
  }

  onCandidateDisconnected(): AddressPolicyAction {
    const { attachInfo, manualOverride } = this.config;
    if (!attachInfo) {
      return { type: 'none' };
    }
    if (manualOverride) {
      return { type: 'transport-exhausted', manualRoute: true };
    }
    const next = this.nextCandidate();
    if (this.selectedUrl !== null) {
      this.failedUrls.add(this.selectedUrl);
    }
    if (next !== undefined) {
      this.selectedUrl = next;
      return { type: 'next-candidate' };
    }
    return { type: 'force-relay' };
  }

  maxReconnectAttempts(): number {
    const { attachInfo, manualOverride, orderedUrls, addressUrls } = this.config;
    if (manualOverride) {
      return 2;
    }
    const hasMoreCandidates = this.nextCandidate() !== undefined;
    const singleLegacyFallback =
      addressUrls.length === 1
      && addressUrls[0] === attachInfo?.agent_address
      && (orderedUrls === null || orderedUrls.length === 0);
    if (hasMoreCandidates || singleLegacyFallback) {
      return 2;
    }
    return 10;
  }
}
