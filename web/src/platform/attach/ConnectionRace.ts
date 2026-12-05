export const ROUTE_FOREGROUND_MS = 8000;
export const ROUTE_DISCOVERY_MS = 2000;

const STAGGER_MS = 250;
const MAX_PER_RACE = 3;
const MAX_GLOBAL = 8;
let reserved = 0;
const waiting = new Set<() => void>();

interface Preparation<T> {
  result: Promise<T>;
  cancel(): void;
}

export type ConnectionRaceResult<T> =
  | { type: 'ready'; url: string; value: T }
  | { type: 'exhausted' | 'timeout' | 'refused' };

interface ConnectionRaceOptions<T> {
  candidates(): readonly string[];
  prepare(url: string): Preparation<T>;
  isRefusal?(error: unknown): boolean;
  isReady?(value: T): boolean;
  finish(result: ConnectionRaceResult<T>): void;
  deadline: number;
}

/** A bounded race of preparation work. Only its single winner is handed to the caller. */
export class ConnectionRace<T> {
  private readonly attempted = new Set<string>();
  private readonly flights = new Map<string, Preparation<T>>();
  private readonly ready = new Map<string, T>();
  private closed = false;
  private launchAt = 0;
  private launchTimer: ReturnType<typeof setTimeout> | undefined;
  private deadlineTimer: ReturnType<typeof setTimeout> | undefined;

  constructor(private readonly options: ConnectionRaceOptions<T>) {}

  start(): void {
    this.deadlineTimer = setTimeout(() => this.update(), this.options.deadline - performance.now());
    this.update();
  }

  cancel(): void {
    this.close();
  }

  update = (): void => {
    if (this.closed) { return; }
    const now = performance.now();
    if (now >= this.options.deadline) {
      this.finish({ type: 'timeout' });
      return;
    }
    const candidates = this.options.candidates();
    this.retireRemoved(candidates);
    const next = candidates.find((url) => !this.attempted.has(url));
    if (!next) {
      if (this.flights.size === 0) { this.finish({ type: 'exhausted' }); }
      return;
    }
    if (this.flights.size >= MAX_PER_RACE || this.ready.size > 0) { return; }
    if (now < this.launchAt) {
      this.clearLaunchTimer();
      this.launchTimer = setTimeout(this.update, this.launchAt - now);
    } else if (reserved >= MAX_GLOBAL) {
      waiting.add(this.update);
    } else {
      this.launch(next, now);
    }
  };

  private retireRemoved(candidates: readonly string[]): void {
    for (const url of this.flights.keys()) {
      if (!candidates.includes(url)) {
        this.release(url, true);
        this.launchAt = 0;
      }
    }
  }

  private launch(url: string, now: number): void {
    waiting.delete(this.update);
    this.clearLaunchTimer();
    this.attempted.add(url);
    this.launchAt = now + STAGGER_MS;
    const flight = this.options.prepare(url);
    this.flights.set(url, flight);
    reserved += 1;
    void flight.result.then(
      (value) => this.onPrepared(url, flight, value),
      (error: unknown) => this.onFailed(url, flight, error),
    );
    this.update();
  }

  private onPrepared(url: string, flight: Preparation<T>, value: T): void {
    if (this.flights.get(url) !== flight) { return; }
    this.ready.set(url, value);
    // Let other settlements queued in the same turn report before choosing.
    queueMicrotask(() => this.selectWinner());
  }

  private onFailed(url: string, flight: Preparation<T>, error: unknown): void {
    if (this.flights.get(url) !== flight) { return; }
    if (this.options.candidates().includes(url) && this.options.isRefusal?.(error)) {
      this.finish({ type: 'refused' });
      return;
    }
    this.release(url, true);
    this.launchAt = 0;
    this.update();
  }

  private selectWinner(): void {
    if (this.closed) { return; }
    if (performance.now() >= this.options.deadline) {
      this.finish({ type: 'timeout' });
      return;
    }
    for (const [url, value] of this.ready) {
      if (this.options.isReady?.(value) === false) { this.release(url, true); }
    }
    const winner = this.options.candidates().find((url) => this.ready.has(url));
    if (!winner) {
      this.update();
      return;
    }
    const value = this.ready.get(winner)!;
    this.release(winner, false);
    this.finish({ type: 'ready', url: winner, value });
  }

  private release(url: string, cancel: boolean): void {
    const flight = this.flights.get(url);
    if (!flight) { return; }
    this.flights.delete(url);
    this.ready.delete(url);
    reserved -= 1;
    if (cancel) { flight.cancel(); }
    for (const wake of waiting) { queueMicrotask(wake); }
  }

  private clearLaunchTimer(): void {
    clearTimeout(this.launchTimer);
    this.launchTimer = undefined;
  }

  private close(): void {
    this.closed = true;
    waiting.delete(this.update);
    this.clearLaunchTimer();
    clearTimeout(this.deadlineTimer);
    for (const url of this.flights.keys()) { this.release(url, true); }
  }

  private finish(result: ConnectionRaceResult<T>): void {
    this.close();
    this.options.finish(result);
  }
}
