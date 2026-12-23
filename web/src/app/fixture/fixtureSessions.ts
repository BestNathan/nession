import { FIXTURE_SESSIONS } from './fixtureData';
import { PROJECT_ONE, PROJECT_TWO } from './fixtureProjects';
import type { Session } from '@/types';

export type FixtureSessionProjectScenario =
  | 'unbound'
  | 'bound'
  | 'bound-ab'
  | 'bound-offline'
  | 'deleted'
  | 'sidebar';

/** The focused-Session Project input a fixture route advertises (#3082). */
export function fixtureSessionProjectScenario(
  search: string,
): FixtureSessionProjectScenario {
  const value = new URLSearchParams(search).get('sessionProject');
  if (
    value === 'bound' ||
    value === 'bound-ab' ||
    value === 'bound-offline' ||
    value === 'deleted' ||
    value === 'sidebar'
  ) {
    return value;
  }
  return 'unbound';
}

/**
 * Initial Session→Project bindings for a fixture route.
 *
 * Canonical routes are unbound so existing goldens and capability entries do
 * not move. `deleted` deliberately names a Project the fixture list does not
 * contain, so the capability can be tested for a safe unavailable state.
 */
export function fixtureSessionBindings(
  search: string,
): Record<string, string | null> {
  switch (fixtureSessionProjectScenario(search)) {
    case 'bound':
      return {
        'devbox-01:fix-terminal-reconnect': PROJECT_ONE,
        'devbox-01:staging-deploy': PROJECT_ONE,
      };
    case 'bound-ab':
      return {
        'devbox-01:fix-terminal-reconnect': PROJECT_ONE,
        'devbox-01:design-system': PROJECT_TWO,
      };
    case 'bound-offline':
      return { 'sg-prod:prod-shell': PROJECT_ONE };
    case 'deleted':
      return { 'devbox-01:fix-terminal-reconnect': 'project-00000000-0000-4000-8000-000000000099' };
    case 'sidebar':
      return {
        'devbox-01:fix-terminal-reconnect': PROJECT_ONE,
        'macbook:review-pr-561': PROJECT_ONE,
        'sg-prod:prod-shell': PROJECT_ONE,
        'devbox-01:design-system': PROJECT_TWO,
        'retired-node:missing-agent': 'project-00000000-0000-4000-8000-000000000099',
      };
    case 'unbound':
      return {};
  }
}

/**
 * The revision generation behind each initial membership (#4234).
 *
 * A bound Session starts at revision 1; `0` is the unassociated token. The
 * fixture advances this generation monotonically across remove/reassociate so
 * a stale editor is exercised exactly like the Server's CAS.
 */
export function fixtureSessionProjectRevisions(search: string): Record<string, number> {
  return Object.fromEntries(
    Object.entries(fixtureSessionBindings(search)).map(([sessionId, projectId]) => [
      sessionId,
      projectId === null ? 0 : 1,
    ]),
  );
}

/**
 * Overlay the fixture's current membership and revision on its Session set.
 *
 * Every Session carries `project_revision`: an unassociated one reports the
 * `0` token, mirroring the Server read model (#4234).
 */
export function applySessionProjectBindings(
  sessions: Session[],
  bindings: Record<string, string | null>,
  revisions: Record<string, number>,
): Session[] {
  return sessions.map((session) => {
    const bound = Object.prototype.hasOwnProperty.call(bindings, session.session_id);
    const projectId = bound ? bindings[session.session_id] : (session.project_id ?? null);
    return {
      ...session,
      ...(bound ? { project_id: projectId } : {}),
      project_revision:
        projectId === null ? 0 : (revisions[session.session_id] ?? session.project_revision ?? 1),
    };
  });
}

/**
 * The Session set a canonical fixture route advertises (#1083 §9).
 *
 *   /#/fixture/app              → the canonical route: six Sessions
 *   /#/fixture/app?sessions=none → the server reports none
 *
 * The App's empty state had no route that could produce it. `?selection=none`
 * looks like it should — but it only deselects, and the list still holds six
 * rows, so "no Sessions" was unreachable from every canonical screen and the
 * visual gate had nothing to protect. This is the input that was missing.
 *
 * It names the *input* — what the server answered — rather than asking for a
 * rendering, on the line `fixtureStaleAgents` and `fixtureSelection` draw: a
 * route that could ask for "the empty state" directly would let a test assert a
 * rendering the app never decided on.
 *
 * Absent, or anything other than `none`, is the canonical route, so the
 * existing golden screenshots do not move. `none` is deliberately the only
 * meaningful value: the state under test is *zero* Sessions, and a route that
 * could name an arbitrary subset would be a filter, which the product already
 * has (`useDashboard.filterSessions`) and which the fixture already expresses
 * through `statusFilter` and the search field.
 */
export type FixtureSessionParentScenario = 'none' | 'relations' | 'cycle' | 'instances';

/**
 * The declared-parent input a fixture route advertises (#4729).
 *
 * Canonical routes stay `none`, so existing goldens and the ordinary flat list
 * do not move. `relations` gives every fixture Session an incarnation and sets
 * a two-level cross-Agent chain plus an unavailable reference; `cycle` makes
 * two rows reference each other so the cycle guard is reachable in a browser.
 */
export function fixtureSessionParentScenario(
  search: string,
): FixtureSessionParentScenario {
  const params = new URLSearchParams(search);
  const value = params.get('sessionParent');
  if (value === 'relations' || value === 'cycle') {
    return value;
  }
  if (params.get('sessionAttention')) {
    return 'instances';
  }
  return 'none';
}

export const FIXTURE_INSTANCES: Record<string, string> = {
  'devbox-01:fix-terminal-reconnect': '11111111-1111-4111-8111-111111111111',
  'devbox-01:design-system': '22222222-2222-4222-8222-222222222222',
  'devbox-01:staging-deploy': '33333333-3333-4333-8333-333333333333',
  'macbook:review-pr-561': '44444444-4444-4444-8444-444444444444',
  'macbook:dotfiles': '55555555-5555-4555-8555-555555555555',
  'sg-prod:prod-shell': '66666666-6666-4666-8666-666666666666',
};

/** Synthetic instances and declared parents for the relationship fixtures. */
export function applySessionParents(
  sessions: Session[],
  scenario: FixtureSessionParentScenario,
): Session[] {
  if (scenario === 'none') {
    return sessions;
  }
  const fixed = sessions.map((session) => ({
    ...session,
    instance_id: FIXTURE_INSTANCES[session.session_id] ?? null,
  }));
  if (scenario === 'instances') {
    return fixed;
  }
  if (scenario === 'cycle') {
    return fixed.map((session) => {
      if (session.session_id === 'devbox-01:fix-terminal-reconnect') {
        return {
          ...session,
          parent: {
            session_id: 'macbook:review-pr-561',
            instance_id: FIXTURE_INSTANCES['macbook:review-pr-561'],
          },
        };
      }
      if (session.session_id === 'macbook:review-pr-561') {
        return {
          ...session,
          parent: {
            session_id: 'devbox-01:fix-terminal-reconnect',
            instance_id: FIXTURE_INSTANCES['devbox-01:fix-terminal-reconnect'],
          },
        };
      }
      return session;
    });
  }
  return fixed.map((session) => {
    if (session.session_id === 'devbox-01:design-system') {
      return {
        ...session,
        parent: {
          session_id: 'devbox-01:fix-terminal-reconnect',
          instance_id: FIXTURE_INSTANCES['devbox-01:fix-terminal-reconnect'],
        },
      };
    }
    if (session.session_id === 'macbook:review-pr-561') {
      return {
        ...session,
        parent: {
          session_id: 'devbox-01:design-system',
          instance_id: FIXTURE_INSTANCES['devbox-01:design-system'],
        },
      };
    }
    if (session.session_id === 'devbox-01:staging-deploy') {
      return {
        ...session,
        parent: {
          session_id: 'retired-agent:old-coordinator',
          instance_id: '99999999-9999-4999-8999-999999999999',
        },
      };
    }
    if (session.session_id === 'sg-prod:prod-shell') {
      // Same address as a visible row, different incarnation: the replacement
      // must render as unavailable, never as that row's child.
      return {
        ...session,
        parent: {
          session_id: 'macbook:dotfiles',
          instance_id: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa',
        },
      };
    }
    return session;
  });
}

export function fixtureSessions(search: string): Session[] {
  const scenario = new URLSearchParams(search).get('sessions');
  if (scenario === 'none') {
    return [];
  }
  if (scenario === 'sidebar') {
    return [...FIXTURE_SESSIONS, {
      ...FIXTURE_SESSIONS[0],
      agent_id: 'retired-node',
      session_id: 'retired-node:missing-agent',
      session_name: 'missing-agent',
    }];
  }
  return FIXTURE_SESSIONS;
}
