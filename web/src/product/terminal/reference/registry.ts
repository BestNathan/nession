import type { ReferenceViewDefinition, TerminalReferenceContribution } from './types';

/**
 * Capability-neutral registry for Terminal Reference contributions (#4877).
 *
 * Enforces unique `capabilityId` values and capability-namespaced `view.id`
 * identifiers (`<capabilityId>:<viewName>`). Holds zero business/domain
 * special cases.
 */
export class TerminalReferenceRegistry {
  private readonly contributions = new Map<string, TerminalReferenceContribution>();
  private readonly views = new Map<string, { contribution: TerminalReferenceContribution; view: ReferenceViewDefinition<unknown> }>();

  register(contribution: TerminalReferenceContribution): () => void {
    const capId = contribution.capabilityId.trim();
    if (!capId) {
      throw new Error('TerminalReferenceContribution capabilityId must be non-empty.');
    }
    if (this.contributions.has(capId)) {
      throw new Error(`Duplicate TerminalReferenceContribution capabilityId "${capId}".`);
    }
    if (contribution.views.length === 0) {
      throw new Error(`TerminalReferenceContribution "${capId}" must declare at least one view.`);
    }
    const prefix = `${capId}:`;
    const seenViewIds = new Set<string>();
    for (const view of contribution.views) {
      if (!view.id.startsWith(prefix) || view.id.length <= prefix.length) {
        throw new Error(
          `Reference view "${view.id}" must be namespaced under "${prefix}".`,
        );
      }
      if (this.views.has(view.id) || seenViewIds.has(view.id)) {
        throw new Error(`Duplicate Reference view id "${view.id}".`);
      }
      seenViewIds.add(view.id);
    }

    this.contributions.set(capId, contribution);
    for (const view of contribution.views) {
      this.views.set(view.id, { contribution, view });
    }

    return () => {
      if (this.contributions.get(capId) !== contribution) {
        return;
      }
      this.contributions.delete(capId);
      for (const view of contribution.views) {
        if (this.views.get(view.id)?.contribution === contribution) {
          this.views.delete(view.id);
        }
      }
    };
  }

  list(): readonly TerminalReferenceContribution[] {
    return [...this.contributions.values()];
  }

  getContribution(capabilityId: string): TerminalReferenceContribution | undefined {
    return this.contributions.get(capabilityId);
  }

  getView(viewId: string): { contribution: TerminalReferenceContribution; view: ReferenceViewDefinition<unknown> } | undefined {
    return this.views.get(viewId);
  }

  has(capabilityId: string): boolean {
    return this.contributions.has(capabilityId);
  }
}
