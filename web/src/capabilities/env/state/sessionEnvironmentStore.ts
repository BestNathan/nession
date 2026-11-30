import {
  PullController,
  type PullRefreshPolicy,
  type RefreshReason,
  type RefreshRuntime,
} from '@/platform/refresh';
import type { ConnectionState } from '@/platform/socket/types';
import type { EnvFileRef } from '@/types';
import { envApi } from '../envApi';
import type {
  EnvChangedEvent,
  SessionEnvBindingResponse,
  SessionEnvBindingState,
  SessionEnvChangedEvent,
  SessionEnvEffectiveObservation,
} from '../types';

/** What every Environment surface reads for one Session. */
export interface SessionEnvironmentSnapshot {
  sessionId: string;
  binding: SessionEnvBindingState | null;
  effective: SessionEnvEffectiveObservation | null;
  loading: boolean;
  refreshing: boolean;
  stale: boolean;
  pending: boolean;
  /** The last replace/reapply was refused because another writer won. */
  conflict: boolean;
  error: string | null;
  effectiveError: string | null;
  lastSuccessAt: number | null;
  connection: ConnectionState | 'unknown';
}

interface ReadResult {
  binding: SessionEnvBindingState | null;
  error: string | null;
  effective: SessionEnvEffectiveObservation | null;
  effectiveError: string | null;
}

interface Entry {
  snapshot: SessionEnvironmentSnapshot;
  listeners: Set<() => void>;
  retain: number;
  controller: PullController<ReadResult> | null;
  /** Fences mutation completions so only the latest may write UI state. */
  mutation: number;
}

const FAILED: SessionEnvBindingResponse = {
  success: false,
  binding: null,
  warnings: [],
  error: 'Environment update failed',
};

function initialSnapshot(sessionId: string, connection: ConnectionState | 'unknown'): SessionEnvironmentSnapshot {
  return {
    sessionId,
    binding: null,
    effective: null,
    loading: true,
    refreshing: false,
    stale: false,
    pending: false,
    conflict: false,
    error: null,
    effectiveError: null,
    lastSuccessAt: null,
    connection,
  };
}

function matchesChange(ref: EnvFileRef, event: EnvChangedEvent): boolean {
  return (
    ref.name === event.name &&
    ref.source === event.source &&
    (ref.agent_id ?? null) === (event.agent_id ?? null)
  );
}

function policyFor(sessionId: string): PullRefreshPolicy {
  const [agentId] = sessionId.split(':');
  return {
    // Demand-driven: the controller reads on show, activation, reconnect,
    // foreground, invalidation and explicit refresh. There is deliberately no
    // interval; a second ENV poll beside the binding/observation is exactly the
    // competing refresh path this state exists to remove.
    minIntervalMs: 2_000,
    coalesceMs: 350,
    timeoutMs: 15_000,
    onForeground: true,
    onReconnect: true,
    onActivate: true,
    autoRetry: true,
    ...(agentId === undefined || agentId === '' ? {} : { target: agentId }),
  };
}

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/**
 * The one Session-keyed Environment state controller (#4711).
 *
 * Every surface — the Context Capsule disclosure, the Environment Peek and the
 * Workspace Session view — reads this store. It owns one canonical
 * `PullController` per Session (the shared refresh lifecycle from #4602), so
 * opening a Peek beside an open Workspace, or two views of the same Session,
 * produce one read rather than competing stores.
 *
 * The controller fences Session switches by context: a reply for a retired
 * Session cannot publish into another Session's entry. Mutation completions are
 * additionally fenced by `entry.mutation`, so a late replace/reapply cannot
 * clear a newer pending operation or show its result under a different base.
 *
 * Invalidation notifications carry identities and versions only. Profile
 * changes invalidate the binding freshness of Sessions whose desired selection
 * names that profile; Session changes refresh the one Session they name; the
 * physical connection gates reads and mutations.
 */
class SessionEnvironmentStore {
  private readonly entries = new Map<string, Entry>();
  private runtime: RefreshRuntime | null = null;
  private connection: ConnectionState | 'unknown' = 'unknown';
  private unsubscribeRuntime: (() => void) | null = null;

  /** Attach the app's shared refresh runtime. Idempotent per runtime. */
  attachRuntime(runtime: RefreshRuntime): void {
    if (this.runtime === runtime) {
      return;
    }
    this.detachRuntime();
    this.runtime = runtime;
    this.connection = envApi.connectionState;

    const signalSub = runtime.signals.subscribe((event) => {
      const reason = event.signal === 'reconnect' ? 'reconnect' : 'foreground';
      for (const entry of this.entries.values()) {
        if (entry.retain > 0) {
          void entry.controller?.refresh(reason);
        }
      }
    });
    const profileSub = envApi.subscribeProfileChanges((event) => {
      this.onProfileChanged(event);
    });
    const sessionSub = envApi.subscribeSessionChanges((event) => {
      this.onSessionChanged(event);
    });
    const connectionSub = envApi.subscribeConnection((state) => {
      this.setConnection(state);
    });
    this.unsubscribeRuntime = () => {
      signalSub();
      profileSub();
      sessionSub();
      connectionSub();
    };

    for (const entry of this.entries.values()) {
      this.rebuildController(entry);
      this.publish(entry, { ...entry.snapshot, connection: this.connection });
    }
    this.setConnection(envApi.connectionState);
  }

  private detachRuntime(): void {
    this.unsubscribeRuntime?.();
    this.unsubscribeRuntime = null;
    for (const entry of this.entries.values()) {
      entry.controller?.retire();
      entry.controller = null;
    }
    this.runtime = null;
  }

  /** Track a mounted surface. Returns the release function. */
  retain(sessionId: string): () => void {
    const entry = this.ensure(sessionId);
    entry.retain += 1;
    this.ensureController(entry);
    entry.controller?.setActive(true);
    return () => {
      entry.retain = Math.max(0, entry.retain - 1);
      if (entry.retain === 0) {
        entry.controller?.setActive(false);
      }
    };
  }

  subscribe(sessionId: string, listener: () => void): () => void {
    const entry = this.ensure(sessionId);
    entry.listeners.add(listener);
    return () => {
      entry.listeners.delete(listener);
    };
  }

  getSnapshot(sessionId: string): SessionEnvironmentSnapshot {
    return this.ensure(sessionId).snapshot;
  }

  /** The desired revision currently known for a Session, when one is. */
  currentRevision(sessionId: string): number | null {
    return this.entries.get(sessionId)?.snapshot.binding?.desired_revision ?? null;
  }

  /** The binding state currently known for a Session, when one is. */
  currentBinding(sessionId: string): SessionEnvBindingState | null {
    return this.entries.get(sessionId)?.snapshot.binding ?? null;
  }

  refresh(sessionId: string, reason: RefreshReason = 'manual'): Promise<void> {
    const entry = this.entries.get(sessionId);
    if (!entry?.controller) {
      return Promise.resolve();
    }
    return entry.controller.refresh(reason).then(() => undefined);
  }

  clearConflict(sessionId: string): void {
    const entry = this.entries.get(sessionId);
    if (entry && entry.snapshot.conflict) {
      this.publish(entry, { ...entry.snapshot, conflict: false });
    }
  }

  /**
   * Replace the whole ordered binding.
   *
   * The caller must supply the revision its draft was based on; a caller that
   * has not read the binding passes nothing and is refused rather than sending
   * an unconditional legacy write. The store never substitutes "latest" for a
   * pinned base — a background refresh must not silently rebase an open draft.
   */
  async replace(
    sessionId: string,
    refs: EnvFileRef[],
    expectedRevision?: number | null,
  ): Promise<SessionEnvBindingResponse> {
    const entry = this.ensure(sessionId);
    const base =
      expectedRevision === undefined
        ? entry.snapshot.binding?.desired_revision
        : expectedRevision;
    const refusal = this.mutationRefusal(base);
    if (refusal) {
      return refusal;
    }
    return this.mutate(
      entry,
      () => envApi.setSessionEnvBinding(sessionId, refs, base ?? undefined),
      'Failed to update the Session binding',
    );
  }

  /** Re-resolve the desired profiles at a new revision. */
  async reapply(
    sessionId: string,
    expectedRevision?: number | null,
  ): Promise<SessionEnvBindingResponse> {
    const entry = this.ensure(sessionId);
    const base =
      expectedRevision === undefined
        ? entry.snapshot.binding?.desired_revision
        : expectedRevision;
    const refusal = this.mutationRefusal(base);
    if (refusal) {
      return refusal;
    }
    return this.mutate(
      entry,
      () => envApi.reapplySessionEnvBinding(sessionId, base ?? undefined),
      'Failed to reapply the Session binding',
    );
  }

  private mutationRefusal(base: number | null | undefined): SessionEnvBindingResponse | null {
    if (this.connection === 'disconnected') {
      return {
        ...FAILED,
        error: 'The environment is offline. Reconnect before changing the Session binding.',
      };
    }
    if (base === null || base === undefined) {
      return {
        ...FAILED,
        error:
          'The Session binding has not been read yet. Retry the environment status before changing it.',
      };
    }
    return null;
  }

  private async mutate(
    entry: Entry,
    run: () => Promise<SessionEnvBindingResponse>,
    failureMessage: string,
  ): Promise<SessionEnvBindingResponse> {
    const mutation = entry.mutation + 1;
    entry.mutation = mutation;
    this.publish(entry, { ...entry.snapshot, pending: true });

    let response: SessionEnvBindingResponse;
    try {
      response = await run();
    } catch (error) {
      response = { ...FAILED, error: messageOf(error) };
    }

    if (entry.mutation !== mutation) {
      // A newer mutation owns the entry; this answer still belongs to its
      // caller, but it may not move the visible state.
      return response;
    }

    const conflict = response.refusal === 'revision_conflict';
    this.publish(entry, {
      ...entry.snapshot,
      pending: false,
      conflict,
      binding: response.binding ?? entry.snapshot.binding,
      error: response.success
        ? null
        : (response.error ?? failureMessage),
    });

    // The effective observation and (on conflict) the pinned base are now
    // behind the authority. Re-read through the same controller; a conflict
    // keeps the draft and asks the user to review the newly read state.
    if (response.success || conflict) {
      void entry.controller?.refresh(conflict ? 'invalidate' : 'mutation');
    }
    return response;
  }

  private ensure(sessionId: string): Entry {
    let entry = this.entries.get(sessionId);
    if (!entry) {
      entry = {
        snapshot: initialSnapshot(sessionId, this.connection),
        listeners: new Set(),
        retain: 0,
        controller: null,
        mutation: 0,
      };
      this.entries.set(sessionId, entry);
    }
    return entry;
  }

  private ensureController(entry: Entry): void {
    if (entry.controller || !this.runtime) {
      return;
    }
    this.rebuildController(entry);
  }

  private rebuildController(entry: Entry): void {
    entry.controller?.retire();
    entry.controller = null;
    if (!this.runtime) {
      return;
    }
    const runtime = this.runtime;
    const controller = new PullController<ReadResult>({
      scheduler: runtime.scheduler,
      clock: runtime.clock,
      pull: () => this.read(entry),
      apply: (result) => {
        this.publish(entry, {
          ...entry.snapshot,
          binding: result.binding,
          effective: result.effective,
          error: result.error,
          effectiveError: result.effectiveError,
          loading: false,
        });
      },
      isPartial: (result) => result.effectiveError !== null,
      policy: policyFor(entry.snapshot.sessionId),
      label: 'env-session',
      onStatus: (status) => {
        this.publish(entry, {
          ...entry.snapshot,
          loading: status.loading,
          refreshing: status.refreshing,
          stale: status.stale,
          error: status.error ?? entry.snapshot.error,
          lastSuccessAt: status.lastSuccessAt ?? entry.snapshot.lastSuccessAt,
        });
      },
      onSuperseded: () => {
        entry.controller?.invalidate('invalidate');
      },
    });
    entry.controller = controller;
    controller.setContext([entry.snapshot.sessionId]);
    controller.setEnabled(this.connection !== 'disconnected');
    controller.setActive(entry.retain > 0);
  }

  private async read(entry: Entry): Promise<ReadResult> {
    const sessionId = entry.snapshot.sessionId;
    const [bindingResult, effectiveResult] = await Promise.allSettled([
      envApi.getSessionEnvBinding(sessionId),
      envApi.getSessionEnvEffective(sessionId, false),
    ]);
    if (bindingResult.status === 'rejected') {
      throw bindingResult.reason;
    }
    const bindingResponse = bindingResult.value;
    const binding = bindingResponse.binding ?? null;
    const error = bindingResponse.success
      ? (bindingResponse.error ?? null)
      : (bindingResponse.error ?? 'Environment status unavailable');

    let effective: SessionEnvEffectiveObservation | null = null;
    let effectiveError: string | null = null;
    if (effectiveResult.status === 'fulfilled') {
      if (effectiveResult.value.success) {
        effective = effectiveResult.value.effective ?? null;
        effectiveError =
          effectiveResult.value.effective === null || effectiveResult.value.effective === undefined
            ? (effectiveResult.value.error ?? 'The Agent did not return an effective observation.')
            : null;
      } else {
        effectiveError = effectiveResult.value.error ?? 'The effective environment is unavailable.';
      }
    } else {
      effectiveError = messageOf(effectiveResult.reason);
    }

    return { binding, error, effective, effectiveError };
  }

  private publish(entry: Entry, snapshot: SessionEnvironmentSnapshot): void {
    entry.snapshot = snapshot;
    for (const listener of entry.listeners) {
      listener();
    }
  }

  private onProfileChanged(event: EnvChangedEvent): void {
    for (const entry of this.entries.values()) {
      if (entry.retain === 0) {
        continue;
      }
      const profiles = entry.snapshot.binding?.desired_profiles ?? [];
      if (profiles.some((profile) => matchesChange(profile.profile, event))) {
        // Source freshness moved; the runtime convergence (applied revision,
        // status) is unchanged until an explicit Reapply, so the read will
        // report source-outdated without mutating anything.
        entry.controller?.invalidate('invalidate');
      }
    }
  }

  private onSessionChanged(event: SessionEnvChangedEvent): void {
    const entry = this.entries.get(event.session_id);
    if (entry?.retain) {
      entry.controller?.invalidate('invalidate');
    }
  }

  /** Test seam: drop every Session entry and runtime subscription. */
  resetForTests(): void {
    this.detachRuntime();
    this.entries.clear();
    this.connection = 'unknown';
  }

  private setConnection(state: ConnectionState): void {
    if (this.connection === state) {
      return;
    }
    const previous = this.connection;
    this.connection = state;
    const reconnected = previous === 'disconnected' && state === 'connected';
    for (const entry of this.entries.values()) {
      this.publish(entry, { ...entry.snapshot, connection: state });
      entry.controller?.setEnabled(state !== 'disconnected');
      if (reconnected && entry.retain > 0) {
        void entry.controller?.refresh('reconnect');
      }
    }
  }
}

export const sessionEnvironmentStore = new SessionEnvironmentStore();

/** The global test setup calls this before each test (#4711). */
export function resetSessionEnvironmentForTests(): void {
  sessionEnvironmentStore.resetForTests();
}
