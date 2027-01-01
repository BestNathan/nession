import type { Session } from '@/types';

/**
 * Canonical Work Smart-Session check reusing `#5707`'s authoritative
 * `coding_agent_binding` projection on `Session`.
 */
export function isSmartSession(session: Session | null | undefined): boolean {
  const binding = session?.coding_agent_binding;
  if (!binding) {
    return false;
  }
  const provider = binding.provider_id?.trim().toLowerCase() ?? '';
  if (!provider || provider === 'shell') {
    return false;
  }
  return binding.binding_state !== 'unbound' && binding.binding_state !== 'unsupported';
}

/**
 * Compact provider/activity badge label for a Smart Session (e.g. `agy · idle`).
 */
export function formatSmartSessionMeta(session: Session | null | undefined): string | null {
  if (!isSmartSession(session) || !session?.coding_agent_binding) {
    return null;
  }
  const { provider_id: providerId, activity } = session.coding_agent_binding;
  return activity ? `${providerId} · ${activity}` : providerId;
}

/**
 * Single-line display label for Smart Session selectors.
 */
export function formatSmartSessionLabel(session: Session): string {
  const meta = formatSmartSessionMeta(session);
  return meta ? `${session.session_name} (${session.agent_id} · ${meta})` : `${session.session_name} (${session.agent_id})`;
}
