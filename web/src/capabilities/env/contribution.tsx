/**
 * What the Environment capability contributes to the Terminal capsule (#4711).
 *
 * The capability owns the Peek body, its Session-keyed state and the actions
 * it exposes. The app layer only registers this projection and the host draws
 * the frame, dismissal and generic Workspace destination; there is no
 * ENV-specific branch inside `TerminalCapsule`.
 *
 * The contract types are imported type-only on purpose: the capsule surfaces
 * sit above this layer, and a type-only reference creates no runtime edge (the
 * same split `capabilities/claude-code/contribution.tsx` documents).
 */
import { FileCog } from 'lucide-react';
import type { CapsuleProjectionBinding } from '@/app/capsuleProjections';
import { EnvironmentPeek } from './components/EnvironmentPeek';

/** The capability id the app registry uses for Environment. */
export const ENV_CAPABILITY_ID = 'env';

export const envProjection: CapsuleProjectionBinding = {
  id: ENV_CAPABILITY_ID,
  // The same glyph the Workspace view uses (`app/workspace/viewBindings`).
  // Declared here because the capsule lists a capability by its Terminal
  // projection; there is no env view binding contributed whole.
  icon: FileCog,
  // A Session Environment projection needs a Session. Without one the
  // capability remains available in Workspace (profile library) but must not
  // occupy the capsule.
  requiresSession: true,
  body: ({ sessionId, openWorkspace, disabled }) =>
    sessionId ? (
      <EnvironmentPeek
        sessionId={sessionId}
        openWorkspace={openWorkspace}
        disabled={disabled}
      />
    ) : null,
};
