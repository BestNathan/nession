import { Sparkles } from 'lucide-react';
import type { CapabilityFacts, CapabilityState } from '@/product/capability';
import type { WorkspaceViewBinding } from '@/app/workspace/workspaceContext';
import type { CapsuleProjectionBinding } from '@/app/capsuleProjections';
import { AgyWorkspace } from './components/AgyWorkspace';
import { AgyProjection } from './components/AgyProjection';
import { AGY_ID } from './identity';

const AGY_COMMANDS = ['agy', 'agy.exe'];

export function isAgyCommand(command: string): boolean {
  return AGY_COMMANDS.includes(command);
}

/**
 * Derive AGY capability presence from observed Session facts (#4873 P3).
 *
 * `unavailable` without a Session; `active` when `agy` is the foreground
 * command; `relevant` once `agy` has been observed in this Session; `available`
 * otherwise (explicit Capsule selection opens Peek).
 */
export function resolveAgyState(
  facts: CapabilityFacts | undefined,
  sessionId: string | undefined,
): CapabilityState {
  if (!sessionId) {
    return 'unavailable';
  }
  const current = facts?.sessionForegroundCommand;
  if (current && isAgyCommand(current)) {
    return 'active';
  }
  const observed = facts?.sessionObservedCommands ?? [];
  return observed.some(isAgyCommand) ? 'relevant' : 'available';
}

export const agyView: WorkspaceViewBinding = {
  id: AGY_ID,
  icon: Sparkles,
  layout: {
    web: ({ ctx }) => <AgyWorkspace ctx={ctx} />,
    app: ({ ctx }) => <AgyWorkspace ctx={ctx} />,
  },
};

export const agyProjection: CapsuleProjectionBinding = {
  id: AGY_ID,
  icon: agyView.icon,
  body: ({ agentId, sessionId, state }) => (
    <AgyProjection agentId={agentId} sessionId={sessionId} state={state} />
  ),
};
