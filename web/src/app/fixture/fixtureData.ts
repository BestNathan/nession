import type { ProtocolManifest } from '@/platform/protocol';
import type { Agent, Session } from '@/types';

/**
 * What the fixture's agents advertise (`#678`).
 *
 * The three fixture agents run the same build, so they serve the same set —
 * exactly as three real agents started from one image would. Declared here
 * rather than left off because a fixture agent with no manifest is a **Legacy
 * Peer**: every git and Claude Code request would go out naming no contract
 * version, and the resolution path those capabilities now have would be
 * exercised by nothing on the fixture route.
 *
 * The ids are canonical (`git.status`), not wire strings
 * (`git.status`) — the wire spelling is the projection, and this is
 * the contract.
 */
const FIXTURE_MANIFEST: ProtocolManifest = {
  provider: 'fixture',
  protocols: {
    // v2 carries the reviewed snapshot; v1 stays advertised so a read-only
    // consumer still resolves, exactly as the agent's manifest does.
    // #4869: the Agent-side directory read the Server relays for the Project
    // location picker. Advertised for the same reason as every other unit:
    // address resolution consults the manifest before the surface.
    'agent.directory.list': { versions: [1], wire: ['agent.directory.list'] },
    'git.status': { versions: [1, 2], wire: ['git.status'] },
    'git.diff': { versions: [1, 2], wire: ['git.diff'] },
    'git.preview': { versions: [1], wire: ['git.preview'] },
    'git.root': { versions: [1], wire: ['git.root'] },
    'git.log': { versions: [1], wire: ['git.log'] },
    'git.commit': { versions: [1], wire: ['git.commit'] },
    'git.branches': { versions: [1], wire: ['git.branches'] },
    'git.worktrees': { versions: [1], wire: ['git.worktrees'] },
    // #845: the three local write units.
    'git.stage': { versions: [1], wire: ['git.stage'] },
    'git.unstage': { versions: [1], wire: ['git.unstage'] },
    'git.create-commit': { versions: [1], wire: ['git.create-commit'] },
    'claude-code.list': { versions: [1], wire: ['claude-code.list'] },
    'claude-code.read': { versions: [1], wire: ['claude-code.read'] },
    // The retired `claude-code.conversation` unit became two (#1222): the list
    // plus the exact binding, and one explicitly named conversation's timeline.
    'claude-code.conversations': { versions: [1], wire: ['claude-code.conversations'] },
    'claude-code.messages': { versions: [1], wire: ['claude-code.messages'] },
    // `#1234`: the transcript projection. Advertised here as well as answered
    // below, because a wire lives in two places — the manifest an agent
    // advertises and the surface that answers it — and `addressed()` resolves
    // against the manifest *before* anything is sent. Updating one without the
    // other leaves a route that looks wired and answers nothing.
    'claude-code.transcripts': { versions: [1], wire: ['claude-code.transcripts'] },
    'claude-code.transcript-items': { versions: [1], wire: ['claude-code.transcript-items'] },
    // `#3726`: the raw record page plus bounded full-record lookup. Advertised
    // here for the same reason every other unit is — resolution consults the
    // manifest before the surface.
    'claude-code.transcript-records': { versions: [1], wire: ['claude-code.transcript-records'] },
    'claude-code.transcript-record': { versions: [1], wire: ['claude-code.transcript-record'] },
    // `#2689`: the Session's repository Auto Memory. Advertised on both sides
    // for the same reason as every other unit here — `addressed()` resolves
    // against the manifest before the surface is consulted.
    'claude-code.memory': { versions: [1], wire: ['claude-code.memory'] },
    'claude-code.memory-read': { versions: [1], wire: ['claude-code.memory-read'] },
    // #1290: the GitHub hosting context. Advertised here for the same reason
    // as every other fixture unit: address resolution reads the manifest
    // before the surface is consulted.
    'github.repository': { versions: [1], wire: ['github.repository'] },
    'github.issues': { versions: [1], wire: ['github.issues'] },
    'github.issue-detail': { versions: [1], wire: ['github.issue-detail'] },
    'github.pull-requests': { versions: [1], wire: ['github.pull-requests'] },
    'github.pull-request-detail': { versions: [1], wire: ['github.pull-request-detail'] },
    'github.workflows': { versions: [1], wire: ['github.workflows'] },
  },
};

/**
 * Deterministic fixture for the canonical screen (/fixture route).
 * Static timestamps — screenshots remain comparable across runs.
 * Doubles as the Phase 6 (#561) golden-baseline data source.
 *
 * Viewport matrix (e2e):
 * - Web Active Terminal 1440×900 — fixture-canonical.spec.ts + fixture-visual.spec.ts
 * - Web Workspace 1440×900 — fixture-workspace.spec.ts + fixture-visual.spec.ts
 * - Web compact 1024×768 — fixture-matrix.spec.ts + fixture-visual.spec.ts
 * - App Terminal / Workspace / Sessions 390×844 — fixture-app.spec.ts + fixture-visual.spec.ts
 *
 * Visual baselines: e2e/specs/__snapshots__/fixture-visual.spec.ts/ (Phase 7 #561).
 * Frozen clock: e2e/helpers/fixtureVisual.ts FIXTURE_FROZEN_TIME (visual regression only).
 *
 * Note: without the frozen clock, relative-time labels (formatRelativeTime) drift with the
 * wall clock; the fixture data itself is static.
 */
export const FIXTURE_AGENTS: Agent[] = [
  {
    agent_id: 'devbox-01',
    hostname: 'devbox-01',
    display_name: 'devbox-01',
    ip_address: '10.0.0.11',
    port: 19091,
    status: 'online',
    session_count: 3,
    last_heartbeat: '2026-09-01T08:00:00Z',
    registered_at: '2026-08-01T00:00:00Z',
    metadata: {
      tmux_version: '3.6b',
      os_version: 'Ubuntu 24.04',
      nession_version: '0.35.0',
      architecture: 'amd64',
      os: 'linux',
    },
    protocols: FIXTURE_MANIFEST,
  },
  {
    agent_id: 'macbook',
    hostname: 'macbook',
    display_name: 'macbook',
    ip_address: '10.0.0.12',
    port: 19091,
    status: 'online',
    session_count: 2,
    last_heartbeat: '2026-09-01T08:00:00Z',
    registered_at: '2026-08-15T00:00:00Z',
    metadata: {
      tmux_version: '3.6b',
      os_version: 'macOS 27.2',
      nession_version: '0.35.0',
      architecture: 'arm64',
      os: 'darwin',
    },
    protocols: FIXTURE_MANIFEST,
  },
  {
    agent_id: 'sg-prod',
    hostname: 'sg-prod',
    display_name: 'sg-prod',
    ip_address: '10.0.0.21',
    port: 19091,
    status: 'offline',
    session_count: 1,
    last_heartbeat: '2026-09-01T07:30:00Z',
    registered_at: '2026-08-20T00:00:00Z',
    protocols: FIXTURE_MANIFEST,
  },
];

/**
 * The Session rows.
 *
 * `foreground_command` is the command the agent reports for the pane
 * (`#{pane_current_command}`), which is what the row's workload hint renders.
 * Five rows carry one and the last does not, so the canonical screen shows both
 * the reported hint and the `unknown` fallback the pattern documents — a screen
 * where every row said `unknown` would depict a Session list the agent has
 * never reported on, which is the one state the fixture should not make
 * canonical. These are raw command names rather than product labels because
 * that is what the wire carries; naming the product here would put capability
 * knowledge in the fixture that the product reads from the capability layer.
 */
/**
 * `last_activity` is spread across three calendar days **on purpose** (#1083).
 *
 * The App groups history into Today / Previous 7 days / Older, and a group with
 * nothing in it is not rendered — so six Sessions on one day would put the whole
 * fixture in one bucket and the canonical screen would show no grouping at all.
 * These three days are what make the grouping visible.
 *
 * Every value sits in the 06:00–09:00 UTC band, which is deliberate rather than
 * tidy: bucket boundaries are *local* midnights, CI runs in UTC and a developer
 * machine may not, and a timestamp near midnight would move between buckets
 * depending on where the test ran. The band leaves both zones on the same
 * calendar day.
 *
 * The frozen clock the canonical routes run under is `2026-09-01T12:00:00Z`
 * (`e2e/helpers/fixtureVisual.ts`), so these are relative to *that*, not to the
 * day you read this. Moving the clock means moving these.
 */
export const FIXTURE_SESSIONS: Session[] = [
  {
    session_id: 'devbox-01:fix-terminal-reconnect',
    agent_id: 'devbox-01',
    session_name: 'fix-terminal-reconnect',
    status: 'active',
    window_count: 1,
    attached_clients: 1,
    // **The selected Session runs something that is not a capability**, and that
    // is load-bearing rather than incidental.
    //
    // `emergence.ts` emerges the capability a Session is *observed running*, so
    // an `active` foreground command here makes Claude Code emerge on the
    // canonical screen at rest. That is correct product behaviour — and it broke
    // `fixture-app.spec.ts`'s dismissal step, which opens Git, dismisses it, and
    // expects the numbers to return to dormant: a second capability legitimately
    // emerged, so they did not.
    //
    // The spec's own invariant (an emerged capability must not reflow the
    // terminal) still held — that test's geometry assertions passed throughout.
    // What broke was its scaffolding, and the fixture is the right place to fix
    // that: a canonical screen should be at rest, and the spec reaches the
    // capability it tests by *opening* it through the picker anyway.
    foreground_command: 'bash',
    last_activity: '2026-09-01T08:00:00Z',
  },
  {
    session_id: 'devbox-01:design-system',
    agent_id: 'devbox-01',
    session_name: 'design-system',
    status: 'detached',
    window_count: 1,
    attached_clients: 0,
    foreground_command: 'codex',
    last_activity: '2026-09-01T07:40:00Z',
  },
  {
    session_id: 'devbox-01:staging-deploy',
    agent_id: 'devbox-01',
    session_name: 'staging-deploy',
    status: 'zombie',
    window_count: 0,
    attached_clients: 0,
    foreground_command: 'bash',
    last_activity: '2026-08-12T08:00:00Z',
  },
  {
    session_id: 'macbook:review-pr-561',
    agent_id: 'macbook',
    session_name: 'review-pr-561',
    status: 'active',
    window_count: 2,
    attached_clients: 1,
    foreground_command: 'claude',
    last_activity: '2026-08-29T09:00:00Z',
  },
  {
    session_id: 'macbook:dotfiles',
    agent_id: 'macbook',
    session_name: 'dotfiles',
    status: 'detached',
    window_count: 1,
    attached_clients: 0,
    foreground_command: 'zsh',
    last_activity: '2026-09-01T06:10:00Z',
  },
  {
    session_id: 'sg-prod:prod-shell',
    agent_id: 'sg-prod',
    session_name: 'prod-shell',
    status: 'active',
    window_count: 1,
    attached_clients: 0,
    last_activity: '2026-08-27T07:30:00Z',
  },
];

export const FIXTURE_SELECTED_ID = 'devbox-01:fix-terminal-reconnect';
export const FIXTURE_CLIENT_SESSION_ID = FIXTURE_SELECTED_ID;
