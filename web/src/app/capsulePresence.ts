import {
  resolveCapabilityDisclosure,
  resolveCapabilityPresences,
  type CapabilityFacts,
  type CapabilityId,
  type CapabilitySnapshot,
} from '@/product/capability';
import type {
  CapsuleCapabilityDisclosure,
  CapsuleCapabilityEntry,
} from '@/product/terminal/capsule/types';
import type { DomainState } from '@/product/session/model/domainState';
import type { FileOps } from '@/capabilities/files';
import type { Agent, Session } from '@/types';
import {
  CAPSULE_PROJECTION_IDS,
  projectionBindingFor,
  projectionIconFor,
} from '@/app/capsuleProjections';
import { resolveWorkspaceCapabilities } from '@/app/workspace/capabilities';
import type { Experience } from '@/app/workspace/workspaceContext';
import type { FocusedProject, SessionProjectContext } from '@/product/project/types';
import type { TerminalReferenceRuntime } from '@/app/workspace/useTerminalReferenceRuntime';

/** The capsule's partition of capability presence — one rule, capsule's own limit.
 *
 *  The limit is **zero**: the capsule has no direct slot. Capability state is
 *  expressed inside the `+` expansion instead (terminal-capsule.md, decision of
 *  2026-09-16 / #748), so every present capability is discoverable and the
 *  resting capsule is identical whatever the capability states are.
 */
function capsuleDisclosure(snapshots: readonly CapabilitySnapshot[]) {
  const presences = resolveCapabilityPresences(snapshots, { surface: 'capsule' });
  return resolveCapabilityDisclosure(presences, { directLimit: 0 });
}

/** Everything the capsule presence needs from the shell, plus its three actions. */
/** What the capsule renders: no resting slot; every present capability is in `+`. */
export interface CapsuleCapabilityContribution {
  /** Reachable capabilities, each carrying its state so `+` can mark it. */
  disclosure?: CapsuleCapabilityDisclosure;
}

export interface CapsuleCapabilityInput {
  session: Session | null;
  agent: Agent | undefined;
  agents: Agent[];
  domain: DomainState | null;
  fileOps: FileOps | null;
  experience: Experience;
  facts: CapabilityFacts | undefined;
  onToolChange: (id: CapabilityId) => void;
  /** Reveal the surface the capability lives on. */
  onSurfaceChange: () => void;
  /**
   * Deepen a capability into its Workspace view, carrying what caused it to
   * emerge. `#826`: entering Workspace from a Peek lands on the focused item,
   * not on a capability landing page.
   */
  onOpenWorkspace: (id: CapabilityId, resourceId?: string) => void;
  /** Focused Session's Project resolution (#3082). */
  focusedProject?: FocusedProject;
  /** The capability currently open, for the active state. */
  activeCapabilityId?: CapabilityId;
  /** Project-owned content/actions for the Project Peek. */
  projectContext?: SessionProjectContext;
  /** Session-scoped Terminal Reference runtime shared with Web hover (#4877). */
  referenceRuntime?: TerminalReferenceRuntime | null;
}

/**
 * Resolve what the capsule may show: at most one chip, plus what is reachable
 * on demand.
 *
 * Same capability resolution the Workspace presentation consumes, read for the
 * `capsule` surface: the capsule cannot invent presence the registry did not
 * grant, and it shows at most one chip (see `selectCapsuleCapability`).
 *
 * Activation hands the capability back to the Workspace — the capsule reports
 * that something is relevant here; opening it belongs to the surface that owns
 * the capability's view.
 */
export interface CapsuleCapabilityResolution {
  /**
   * Reachable capabilities, each carrying its state so `+` can mark it and its
   * Terminal glyph so the row can draw identity.
   *
   * Typed as the capsule's own entry rather than the icon-free
   * `CapabilityDisclosureEntry` it extends: this resolution is what fills the
   * icon, so a type that discarded it would describe the data one step behind
   * the code.
   */
  entries: readonly CapsuleCapabilityEntry[];
  /** The capability layer's answer for this Session, which the projection reads. */
  snapshots: readonly CapabilitySnapshot[];
  /** A capability's title, so the capsule never invents one. */
  titleFor: (id: CapabilityId) => string;
}

export function resolveCapsuleCapabilities(
  input: CapsuleCapabilityInput,
): CapsuleCapabilityResolution {
  const { snapshots } = resolveWorkspaceCapabilities({
    session: input.session,
    agent: input.agent,
    agents: input.agents,
    domain: input.domain,
    fileOps: input.fileOps,
    experience: input.experience,
    facts: input.facts,
    onToolChange: input.onToolChange,
    focusedProject: input.focusedProject,
    activeCapabilityId: input.activeCapabilityId,
    sessionProject: input.projectContext,
  });

  const disclosure = capsuleDisclosure(snapshots);

  // Reachable **and** able to say something here, which is not the same set.
  // The disclosure answers "is this capability present for this Session"; this
  // answers "does peeking at it from here lead anywhere". A capability with a
  // Workspace view and no Terminal projection is present and not offered — that
  // is the whole of what this requirement changes, and it is why the filter is
  // here rather than the entry being taught to hide things.
  const entries: CapsuleCapabilityEntry[] = disclosure.discoverable.flatMap((presence) => {
    if (!CAPSULE_PROJECTION_IDS.includes(presence.capabilityId)) {
      return [];
    }
    const binding = projectionBindingFor(presence.capabilityId);
    // A projection may require a focused Session (#4711) or a live reference runtime (#4877).
    // The declaration lives with the capability; the host only reads it generically.
    if (
      !binding ||
      (binding.requiresSession === true && input.session === null) ||
      (binding.requiresReferenceRuntime === true && !input.referenceRuntime)
    ) {
      return [];
    }
    const snapshot = snapshots.find((candidate) => candidate.id === presence.capabilityId);
    // The glyph travels with the entry, resolved from the Terminal binding.
    // It used to be left out here — `{ id, title, state }` — while the row
    // held a 16px column open for it, so every row drew an empty icon column
    // (measured on staging 2026-10-04).
    //
    // The filter above and this lookup read one registry — `CAPSULE_PROJECTION_IDS`
    // *is* the binding list's ids — so they cannot disagree about which
    // capabilities have a glyph. The guard is what makes the required field
    // true rather than asserted; it is also the second half of the snapshot
    // check, since a capability with no snapshot has no entry either.
    const icon = projectionIconFor(presence.capabilityId);
    return snapshot && icon
      ? [
          {
            id: snapshot.id,
            title: snapshot.title,
            state: snapshot.state,
            icon,
          },
        ]
      : [];
  });

  return {
    entries,
    snapshots,
    // A view binding carries no name of its own — the capability does. Same rule
    // the Workspace shell follows for an unavailable-state title.
    titleFor: (id) => snapshots.find((snapshot) => snapshot.id === id)?.title ?? id,
  };
}
