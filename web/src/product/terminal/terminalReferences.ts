import type { CapabilityState } from '@/product/capability';

/**
 * Terminal-local capability identity for the Context Capsule References Peek (#4877).
 *
 * `References` is 10 graphemes (> 8 compact cap), so `shortTitle: 'Refs'` (4 graphemes)
 * satisfies `validateCapabilityIdentity`.
 */
export const TERMINAL_REFERENCES_ID = 'references';
export const TERMINAL_REFERENCES_TITLE = 'References';
export const TERMINAL_REFERENCES_SHORT_TITLE = 'Refs';

export function resolveTerminalReferencesState(
  sessionId: string | undefined,
): CapabilityState {
  return sessionId ? 'available' : 'unavailable';
}
