import { useCallback, useEffect, useState } from 'react';

import { gitApi } from '../GitPlugin';
import {
  GitRequestFlight,
  gitRequestTargetKey,
  type GitRequestState,
  type GitRequestTarget,
} from '../requestFlight';

export { gitRequestTargetKey };
export type { GitRequestState, GitRequestTarget };

/**
 * One git read for one target, pulled on open and on explicit demand.
 *
 * ## Why this is shared
 *
 * Four questions in this capability are the same request with a different
 * answer: repository state, history, branches, worktrees. Each needs the same
 * three things — the target rebuilt only when the Session actually changes, a
 * fence so a response that arrives after the context moved on is dropped
 * rather than written over the new one, and pull-on-open rather than a poll.
 * Written four times those are four chances to disagree about staleness, which
 * is the failure a view cannot detect: it renders a stale answer as
 * confidently as a fresh one.
 *
 * ## One active read, one trailing refresh (#4456)
 *
 * A same-key burst must not dispatch overlapping reads. The first read starts;
 * every explicit Refresh or invalidation while it is in flight sets a single
 * **pending dirty bit** instead of starting another. When the active read
 * settles, one trailing read is drained. A refresh that arrives during the
 * trailing read sets the bit again, so demand is never lost and never
 * amplified beyond one active plus one pending read per key.
 *
 * The ordering engine is {@link GitRequestFlight}; this hook owns only the
 * React lifecycle and state publication. A target change detaches the old
 * flight instead of waiting for it, so the new Session is read immediately,
 * and a read whose target/generation/request identity is stale can neither
 * publish data nor end a newer read's loading state.
 *
 * ## `apply` still wins
 *
 * A mutation's answer carries authoritative post-state. Adopting it takes the
 * newest request identity, detaches the active read and clears the pending
 * bit, so neither a stale read nor a drained refresh can replace the mutation's
 * state.
 *
 * ## Pull-on-open, never a poll
 *
 * The model `#750`'s Open Question 3 settled on. The repository is resolved
 * agent-side from the Session's *live* working directory on every call, so a
 * `cd` inside the Session is picked up by the next request rather than needing
 * to be pushed.
 *
 * ## Mounting is the request
 *
 * There is no `enabled` flag. A section that should not fetch is a section that
 * is not mounted — which is what `GitWorkspace` does with its sections, and why
 * a reader who never opens Branches never makes the agent run `for-each-ref`.
 * A flag would let a mounted-but-disabled section exist, and that is the state
 * whose cost is invisible.
 *
 * `load` must be stable (wrap it in `useCallback`): this hook depends on it, and
 * an inline arrow would re-run the effect on every render.
 */
export function useGitRequest<T>({
  agentId,
  sessionId,
  load,
}: {
  agentId: string | undefined;
  sessionId: string | undefined;
  load: (target: GitRequestTarget) => Promise<T>;
}): GitRequestState<T> & {
  refresh: () => void;
  /**
   * Adopt an authoritative answer. When `forTarget` is supplied, the answer is
   * dropped unless that target is still the active one.
   */
  apply: (data: T, forTarget?: GitRequestTarget) => void;
} {
  const [state, setState] = useState<GitRequestState<T>>({
    data: null,
    // Optimistic: the effect below starts a read on mount, so starting at
    // "not loading" would render an empty state for a frame before the request
    // had even left.
    loading: true,
    error: null,
  });

  // One controller per hook instance. It holds refs, not state; `useState` is
  // the lazy-initialisation container so React StrictMode cannot construct a
  // second active coordinator for one mounted hook.
  const [flight] = useState(
    () =>
      new GitRequestFlight<T>(load, {
        loading: () =>
          setState((previous) => ({ ...previous, loading: true, error: null })),
        publish: (next) => setState(next),
      }),
  );

  useEffect(() => {
    flight.setLoad(load);
    // A new `load` describes a new question for the same target (a selected
    // commit or file). It must re-read, or the previous answer would be
    // presented as the new selection's.
    flight.reload();
  }, [flight, load]);

  useEffect(() => {
    flight.mount();
    return () => {
      flight.unmount();
    };
  }, [flight]);

  useEffect(() => {
    flight.setTarget(
      agentId && sessionId ? { agent_id: agentId, session: sessionId } : null,
    );
    return () => {
      // A target change or unmount invalidates the generation: a late answer
      // may not publish, and a requested trailing refresh is suppressed.
      flight.detach();
    };
    // The two ids are the dependencies, not a `target` object rebuilt on every
    // render: identity would re-run this effect without anything having changed.
  }, [flight, agentId, sessionId]);

  useEffect(() => {
    // The transport's reconnect notification is the only push signal this
    // capability consumes; the initial connect does not notify (#4455).
    return gitApi.onReconnect(() => {
      flight.reconnect();
    });
  }, [flight]);

  /**
   * An explicit refresh is demand for current data.
   *
   * While a read for this target is active it is one pending dirty bit, drained
   * as a single trailing read. With nothing active it starts immediately.
   */
  const refresh = useCallback(() => {
    flight.refresh();
  }, [flight]);

  /**
   * Adopt an authoritative answer the caller already holds.
   *
   * A mutation's response carries the post-mutation state, and re-querying it
   * would be a second read that can fail, race, or answer an older state than
   * the one the mutation just proved.
   */
  const apply = useCallback(
    (data: T, forTarget?: GitRequestTarget) => {
      flight.apply(data, forTarget);
    },
    [flight],
  );

  return { ...state, refresh, apply };
}
