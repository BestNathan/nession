/**
 * The single-flight read controller behind `useGitRequest` (#4456).
 *
 * React-free on purpose: the ordering rules are the part that must be tested
 * deterministically, and keeping them out of the hook lets the hook own only
 * React lifecycle wiring. The controller holds no data after a flight — it is
 * a coordinator, not a cache.
 *
 * ## One active read, one pending dirty bit
 *
 * A same-key demand while a read is active sets `trailing` instead of
 * dispatching another read. When the active read settles, exactly one trailing
 * read is drained; a demand arriving during that read sets the bit again. A
 * demand that arrives when nothing is active starts immediately.
 *
 * ## Fences
 *
 * `generation` moves when the target changes, an invalidation asks for a fresh
 * context, or the view unmounts. `requestSequence` identifies the most
 * recently started read. Data, errors and loading may only be published by a
 * read whose target key, generation and sequence are all still current, so a
 * stale answer cannot overwrite a newer one or end a newer read's loading.
 *
 * ## Adoption wins
 *
 * `apply` is the authoritative post-state of a mutation. It takes the newest
 * request identity, detaches any active read and clears the pending bit, so
 * neither can replace the mutation's answer.
 */

export interface GitRequestTarget {
  agent_id: string;
  session: string;
}

/**
 * Identity of one Session's Git target.
 *
 * A mutation captures the target it was dispatched for and passes it back when
 * its answer arrives. The answer may only be adopted while that same target is
 * still the one the hook serves — a late A answer must not overwrite B.
 */
export function gitRequestTargetKey(target: GitRequestTarget): string;
export function gitRequestTargetKey(
  target: GitRequestTarget | null | undefined,
): string | null;
export function gitRequestTargetKey(
  target: GitRequestTarget | null | undefined,
): string | null {
  return target ? `${target.agent_id}\u0000${target.session}` : null;
}

export interface GitRequestState<T> {
  data: T | null;
  loading: boolean;
  /** A transport failure — distinct from a state the agent answered with. */
  error: string | null;
}

export interface GitInvalidationLike {
  agent_id: string;
  session: string;
  epoch: number;
  reason?: string;
}

interface Flight {
  key: string;
  generation: number;
  sequence: number;
}

interface TrailingDemand {
  key: string;
  generation: number;
}

/** What the React layer does with the controller's decisions. */
export interface GitRequestSink<T> {
  /** A read started: keep the data, mark loading and clear the old error. */
  loading: () => void;
  /** A read settled and is still current. */
  publish: (state: GitRequestState<T>) => void;
}

type ReadOutcome = 'stop' | 'drain';

export class GitRequestFlight<T> {
  private target: GitRequestTarget | null = null;
  private generation = 0;
  private requestSequence = 0;
  private lastInvalidationEpoch = 0;
  private flight: Flight | null = null;
  private trailing: TrailingDemand | null = null;
  private mounted = true;

  constructor(
    private load: (target: GitRequestTarget) => Promise<T>,
    private readonly sink: GitRequestSink<T>,
  ) {}

  /** The hook's `load` prop is allowed to change identity between renders. */
  setLoad(load: (target: GitRequestTarget) => Promise<T>): void {
    this.load = load;
  }

  mount(): void {
    this.mounted = true;
  }

  /** Unmount: a late answer may not publish and no trailing refresh is drained. */
  unmount(): void {
    this.mounted = false;
    this.detach();
  }

  /**
   * Point the controller at a target (or none).
   *
   * A target change detaches the previous flight and starts the new target's
   * read immediately, without waiting for the old one to answer.
   */
  setTarget(target: GitRequestTarget | null): void {
    this.generation += 1;
    const forGeneration = this.generation;
    this.target = target;
    this.flight = null;
    this.trailing = null;
    this.requestSequence += 1;
    this.lastInvalidationEpoch = 0;
    this.sink.publish({ data: null, loading: Boolean(target), error: null });
    if (target) {
      void this.run(forGeneration);
    }
  }

  /** Drop the current flight without publishing a terminal state. */
  detach(): void {
    this.generation += 1;
    this.flight = null;
    this.trailing = null;
  }

  /** Explicit demand for current data. */
  refresh(): void {
    void this.run(this.generation);
  }

  /**
   * The caller's `load` now describes a different request under the same
   * target (a selected commit, a selected file). Re-read from a fresh
   * generation, exactly as a target change does, but only while a target is
   * active — the initial `setLoad` runs before the target effect on mount.
   */
  reload(): void {
    if (!this.target) {
      return;
    }
    this.setTarget(this.target);
  }

  /**
   * An invalidation or reconnect asks for a fresh context. The old flight is
   * detached (its answer cannot publish) and a new read starts.
   */
  invalidated(event: GitInvalidationLike): void {
    const current = this.target;
    if (!current) {
      return;
    }
    if (event.reason === 'reconnect') {
      this.restart();
      return;
    }
    if (event.agent_id !== current.agent_id || event.session !== current.session) {
      return;
    }
    if (event.epoch <= this.lastInvalidationEpoch) {
      return;
    }
    this.lastInvalidationEpoch = event.epoch;
    this.restart();
  }

  /** Adopt an authoritative answer the caller already holds. */
  apply(data: T, forTarget?: GitRequestTarget): void {
    if (
      forTarget &&
      gitRequestTargetKey(this.target) !== gitRequestTargetKey(forTarget)
    ) {
      return;
    }
    this.requestSequence += 1;
    this.flight = null;
    this.trailing = null;
    this.sink.publish({ data, loading: false, error: null });
  }

  private restart(): void {
    this.generation += 1;
    this.flight = null;
    this.trailing = null;
    void this.run(this.generation);
  }

  private async run(forGeneration: number): Promise<void> {
    const current = this.target;
    if (!current) {
      return;
    }
    const key = gitRequestTargetKey(current);
    if (!key) {
      return;
    }
    const active = this.flight;
    if (active && active.key === key && active.generation === forGeneration) {
      // One pending dirty bit: repeated demand is one trailing refresh.
      this.trailing = { key, generation: forGeneration };
      return;
    }

    const loopKey = key;
    for (;;) {
      const outcome = await this.readOnce(loopKey, forGeneration);
      if (outcome === 'stop') {
        return;
      }
    }
  }

  /**
   * One read. Returns `drain` when a pending demand asks for exactly one more
   * read, and `stop` in every other case (settled, superseded or detached).
   */
  private async readOnce(key: string, generation: number): Promise<ReadOutcome> {
    const targetNow = this.target;
    if (
      !this.mounted ||
      !targetNow ||
      gitRequestTargetKey(targetNow) !== key ||
      this.generation !== generation
    ) {
      return 'stop';
    }

    const sequence = ++this.requestSequence;
    this.flight = { key, generation, sequence };
    this.sink.loading();

    let next: GitRequestState<T>;
    try {
      const data = await this.load(targetNow);
      next = { data, loading: false, error: null };
    } catch (error) {
      next = {
        data: null,
        loading: false,
        error: error instanceof Error ? error.message : 'Could not reach the agent',
      };
    }

    if (!this.isCurrent(key, generation, sequence)) {
      return 'stop';
    }
    this.sink.publish(next);
    if (this.flight?.sequence === sequence) {
      this.flight = null;
    }

    const pending = this.trailing;
    this.trailing = null;
    if (
      !pending ||
      pending.key !== key ||
      pending.generation !== generation
    ) {
      return 'stop';
    }
    return 'drain';
  }

  private isCurrent(key: string, generation: number, sequence: number): boolean {
    return (
      this.mounted &&
      this.generation === generation &&
      this.requestSequence === sequence &&
      gitRequestTargetKey(this.target) === key
    );
  }
}
