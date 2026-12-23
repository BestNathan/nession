import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import './app.js';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const api = globalThis.NessionAppSessions5670;

test('App Sessions #5670: three views share identical Session ID set and preserve unique rows', () => {
  const fx = api.createInitialFixtures();
  const baseArgs = {
    sessions: fx.sessions,
    agents: fx.agents,
    projects: fx.projects,
    staleAgentIds: fx.staleAgentIds,
    query: '',
    filters: { project: '', agent: '', status: '' },
    sort: 'recent',
    nowMs: fx.nowMs,
  };

  const flat = api.computeNavigation({ ...baseArgs, view: 'flat' });
  const byProject = api.computeNavigation({ ...baseArgs, view: 'project' });
  const byAgent = api.computeNavigation({ ...baseArgs, view: 'agent' });

  const flatIds = flat.results.map((s) => s.session_id);
  const projectGroupIds = byProject.groups.flatMap((g) => g.sessions.map((s) => s.session_id));
  const agentGroupIds = byAgent.groups.flatMap((g) => g.sessions.map((s) => s.session_id));

  assert.equal(flatIds.length, 7);
  assert.equal(new Set(flatIds).size, 7);
  assert.deepEqual([...projectGroupIds].sort(), [...flatIds].sort());
  assert.deepEqual([...agentGroupIds].sort(), [...flatIds].sort());

  // Unbound and unavailable project groups trail real project groups
  const projectKeys = byProject.groups.map((g) => g.key);
  assert.ok(projectKeys.indexOf('project:proj-nession') < projectKeys.indexOf('unbound'));
  assert.ok(projectKeys.indexOf('project:proj-infra') < projectKeys.indexOf('unavailable'));

  // Duplicate Agent display_name ('build-runner') is disambiguated with agent_id
  const agentNames = byAgent.groups.map((g) => g.name);
  assert.ok(agentNames.includes('build-runner · runner-eu-1'));
  assert.ok(agentNames.includes('build-runner · runner-us-2'));
});

test('App Sessions #5670: multi-term cross-field search and intersection facets filter identically across views', () => {
  const fx = api.createInitialFixtures();
  const args = {
    sessions: fx.sessions,
    agents: fx.agents,
    projects: fx.projects,
    staleAgentIds: fx.staleAgentIds,
    query: '  Nession   devbox  ',
    filters: { project: 'project:proj-nession', agent: '', status: 'online' },
    sort: 'name',
    nowMs: fx.nowMs,
  };

  const flat = api.computeNavigation({ ...args, view: 'flat' });
  const byProject = api.computeNavigation({ ...args, view: 'project' });
  assert.equal(flat.filtering, true);
  assert.deepEqual(flat.results.map((s) => s.session_id), ['devbox-01:fix-terminal-reconnect']);
  assert.deepEqual(byProject.groups.flatMap((g) => g.sessions.map((s) => s.session_id)), ['devbox-01:fix-terminal-reconnect']);

  // Stale agent ('runner-us-2') resolves to 'unknown', offline ('sg-prod') resolves to 'offline'
  const unknownOnly = api.computeNavigation({
    ...args,
    query: '',
    filters: { project: '', agent: '', status: 'unknown' },
    view: 'agent',
  });
  assert.deepEqual(unknownOnly.results.map((s) => s.session_id), ['runner-us-2:erofs-cache-bench']);
});

test('App Sessions #5670: history time buckets and exact incarnation relationships (#1083, #4729)', () => {
  const fx = api.createInitialFixtures();
  const allBuckets = api.bucketSessions(fx.sessions, fx.nowMs);
  assert.deepEqual(allBuckets.map((b) => b.label), ['Today', 'Previous 7 days', 'Older']);

  // Single bucket -> length 1 (flat fallback with row recency)
  const todayOnly = api.bucketSessions(fx.sessions.slice(0, 2), fx.nowMs);
  assert.equal(todayOnly.length, 1);

  // Exact incarnation parent/child tree: inst-101 has 2 valid children; inst-OLD-99 is flagged 'replaced'
  const collapsedRel = api.buildSessionRelations(fx.sessions, [], false);
  const rootParent = collapsedRel.bySessionId.get('devbox-01:fix-terminal-reconnect');
  assert.equal(rootParent.hasChildren, true);
  assert.equal(rootParent.expanded, false);
  // 2 valid children hidden while collapsed -> 5 visible rows
  assert.equal(collapsedRel.rows.length, 5);

  const replacedChild = collapsedRel.bySessionId.get('macbook-pro:quick-shell');
  assert.equal(replacedChild.parentState, 'replaced');

  // Filtering forces expansion so matching descendants are never hidden
  const filteredRel = api.buildSessionRelations(fx.sessions, [], true);
  assert.equal(filteredRel.rows.length, 7);
});

test('App Sessions #5670: continuous swipe resistance curve and structured Pages publisher contract', () => {
  assert.equal(api.resistedTravel(120, 312, 358.8), 120);
  const beyond = api.resistedTravel(500, 312, 358.8);
  assert.ok(beyond > 312 && beyond < 358.8);

  const html = fs.readFileSync(path.join(__dirname, 'index.html'), 'utf8');
  assert.match(html, /<body\b[^>]*\bdata-nession-prototype-frame="v1"[^>]*>/i);
  const galleries = [...html.matchAll(/<a\s+data-nession-gallery-link\s+href="\.\.\/\.\.\/#\/prototypes"[^>]*>/gi)];
  const sources = [...html.matchAll(/<a\b(?=[^>]*\bdata-nession-source-link(?:\s|>))(?=[^>]*\bhref="[^"]*")[^>]*>/gi)];
  assert.equal(galleries.length, 1, 'must expose exactly one gallery link');
  assert.equal(sources.length, 1, 'must expose exactly one source link');

  // Ensure no nested directories or symlinks exist inside prototype directory
  for (const entry of fs.readdirSync(__dirname, { withFileTypes: true })) {
    assert.equal(entry.isFile(), true, `unexpected non-file entry: ${entry.name}`);
    assert.equal(entry.isSymbolicLink(), false, `unexpected symlink: ${entry.name}`);
  }
});
