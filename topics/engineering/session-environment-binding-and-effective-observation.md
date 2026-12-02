---
title: "Session environment binding and effective observation"
description: "One Session-owned Environment Binding with desired, materialized and observed layers; an Agent-authoritative effective-variable read that is value-free by default, reveals only an exact operator allowlist, separates source freshness from runtime convergence, and feeds one Session-keyed Web controller"
topic: engineering
categories: ["architecture", "protocol", "agent", "web", "security", "session", "ownership"]
status: candidate
created_at: 2026-11-30T15:28:17Z
updated_at: 2026-12-02T03:13:00Z
sources: ["https://github.com/BestNathan/nession/issues/4711", "https://github.com/BestNathan/nession/pull/4799", "https://github.com/BestNathan/nession/issues/170", "https://github.com/BestNathan/nession/issues/4080", "https://github.com/BestNathan/nession/blob/178452c1fbda779bbfd74c6c2b13dd7a6f602129/docs/architecture/session-env-binding.md", "https://github.com/BestNathan/nession/blob/178452c1fbda779bbfd74c6c2b13dd7a6f602129/crates/nession-protocol/src/contracts/env/v1.rs", "https://github.com/BestNathan/nession/blob/178452c1fbda779bbfd74c6c2b13dd7a6f602129/crates/nession-agent/src/tmux/env.rs", "https://github.com/BestNathan/nession/blob/178452c1fbda779bbfd74c6c2b13dd7a6f602129/crates/nession-server/src/server/handler/server_session_env_effective_get_v1.rs", "https://github.com/BestNathan/nession/blob/178452c1fbda779bbfd74c6c2b13dd7a6f602129/web/src/capabilities/env/state/sessionEnvironmentStore.ts", "https://github.com/BestNathan/nession/blob/178452c1fbda779bbfd74c6c2b13dd7a6f602129/docs/design/design-system/patterns/terminal-capsule.md", "https://github.com/BestNathan/nession/issues/4729", "https://github.com/BestNathan/nession/pull/4805", "https://github.com/BestNathan/nession/blob/ca79926c15193fa544ec3b67f0d60c5d69b64d6e/docs/architecture/session-parent.md", "https://github.com/BestNathan/nession/issues/4800", "https://github.com/BestNathan/nession/pull/4850", "https://github.com/BestNathan/nession/blob/e9b30ee664d207e4d0a08447bfe0303cb3814c8e/docs/architecture/session-env-binding.md", "https://github.com/BestNathan/nession/blob/e9b30ee664d207e4d0a08447bfe0303cb3814c8e/crates/nession-agent/src/tmux/env_baseline.rs"]
---

# Session environment binding and effective observation

## Decision

A Session owns exactly one **Environment Binding**. The Server owns intent and
snapshot identity; the Agent owns what was actually applied. #4711 adds a
read-only **effective observation** without turning the binding wire into a
secret channel: the default answer is key names, provenance and redaction
markers, and a value is returned only for an exact key the Agent operator
explicitly allowlisted.

**Reserved Session context (#4729).** The runtime-owned launch composition adds
`NESSION_SESSION_ID`, `NESSION_SESSION_INSTANCE_ID` and, for a declared
parent, `NESSION_PARENT_SESSION_ID` / `NESSION_PARENT_SESSION_INSTANCE_ID`
to the initial process. They are context, not credentials, and the same
reserved-key policy that refuses runtime ENV keys also refuses all four from a
Profile or reapply. They are not binding-managed keys and never appear as a
user Environment override.

The Terminal only offers the projection for a focused Session, including an
empty binding. The user's `+` choice opens a host-owned Peek; the full variable
list and binding editor remain in the existing Workspace for that Session.

**Agent-owned Environment Baseline and Shell Provenance (#4800).** Agent runtime
composition owns one immutable `AgentEnvironmentBaseline`
(`crates/nession-agent/src/tmux/env_baseline.rs`) per startup generation, built
once after Agent identity and state-root resolution and before Session creation.
Typed shell provenance (`ZshOriginKind`: `DefaultHome` / `ExplicitDirectory` /
`Unknown`; `ZshOriginSource`; `TargetAvailability`) is resolved once with
precedence: explicit `[session_env] zsh_origin` config → positively clean host
launch → owner-verified non-secret durable record
(`~/.nession/agent/env-baseline.json`, mode `0600`, `schema_version = 1`,
symlink/corrupt/foreign fail-closed; never stores raw ENV or secrets; degraded
startup never overwrites last known good) → one-time bounded legacy recovery →
`Unknown` with safe `$HOME` fallback. One `assemble_session_environment` owner
composes `TERM`/`LANG` < sanitized baseline < image defaults & composed `PATH`
(capturing exact `pre_binding_baseline` here with no second `std::env` read) <
Session Binding overlay < reserved `RuntimeControls` (including `TMUX_PANE`).
`AgentSessionEnvironment::agent_variable` (#4080) reads the same baseline.
Bound/Sandbox/adapter Sessions require pre-start tmux delivery (`tmux >= 3.0`,
`NewSessionEnvContract::require_prestart_env = true`, never falling back to
post-start `send-keys export`) and mask stale tmux global canaries via pre-start
`/usr/bin/env -u` and `tmux set-environment -r` (`-NAME` removal markers)
without mutating tmux's global table. Generated zsh `.zshenv` preserves dynamic
user `ZDOTDIR` changes via non-exported `__nession_dynamic_user_zdotdir`, and
generated bash rcfiles carry a non-exported `__nession_bashrc_active`
reentrancy guard.

## Three layers, one binding

- **Desired** — ordered `EnvFileRef[]` plus a durable revision in
  `session_env_bindings`, keyed by `agent_id:session_name`.
- **Materialized** — the ordered Profile content hashes and the tmux/shell
  materialization the Server resolved for that revision. A Profile edit does
  not change it; only an explicit Reapply or a binding replacement advances it.
- **Observed** — the Agent's applied revision, managed keys, shell convergence
  and error. The Server's observed cache is rebuildable from an Agent report or
  a live query; it is never the authority.

`binding.set` is a replace-whole request with an optional durable
compare-and-swap on `expected_revision`. A stale first-party draft is refused
before any Agent dispatch, keeps its ordered draft, re-reads and requires an
explicit review/retry. There is no force or silent rebase.

## Effective observation boundary

`server.session.env.effective.get` / `agent.session.env.effective.get` answer
from the durable materialization record plus `tmux show-environment`. They do
not enumerate the Agent's inherited environment, and they never substitute the
latest Profile content for a missing observation.

- **Scope** is binding-managed keys only. A key the Session inherited from the
  Agent is not a Session override.
- **Revision consistency** carries the applied revision, the shell revision the
  Agent observed, `observed_at`, status and shell.
- **Availability** is `available`, `empty` (explicitly empty), `redacted`
  (present but not displayed), `absent` (managed but no longer held by tmux) or
  `error`.
- **Provenance** is the Profile that last set the key at that revision, or
  `unknown` for a pre-#4711 record. It is never guessed from current content.
- **Unbound vs untrusted**: no record is a verified `unbound`; an unreadable
  record is also `bound: false` but carries an explicit error, never a synthetic
  empty binding.
- **Security**: `include_values` asks; it does not grant. The Agent's
  `[session_env] value_allowlist` is exact-name only (no prefix/wildcard and no
  key-name heuristic), and redaction happens at the Agent before the Server
  relay. The Browser cannot widen it. The existing binding wire remains
  value-free.

## Freshness is not convergence

A selected Profile whose current content hash differs from the hash materialized
at the applied revision makes the binding **outdated** (source freshness). The
observed revisions and status describe runtime convergence. “In sync with an
update available” is coherent. Only an explicit Reapply materializes the new
content. A foreground process keeps its old environment; a supported bash/zsh
Session shell converges at its next prompt; an unsupported shell is explicit;
new panes inherit the materialized environment.

## Invalidation and client state

The Server pushes two identity-only notifications: `server.env.changed` names a
Profile file, and `server.session.env.changed` names a Session plus desired/
observed revisions and a coarse status. Neither carries key values or Profile
content.

The first-party Web keeps one Session-keyed controller
(`capabilities/env/state/sessionEnvironmentStore.ts`) shared by the Context
Capsule disclosure, the Environment Peek and the Workspace. It uses one
canonical `PullController` per Session (demand-driven, coalesced
invalidations, no per-view poll), fences a retired Session's late answer, gates
mutations on a known pinned revision and online transport, and keys Profile
preview bodies to a content generation. The projection itself is declared by
the capability (including a generic `requiresSession` flag); the capsule host
has no Environment branch.

## Evidence

- Canonical architecture:
  [Session Environment Binding](https://github.com/BestNathan/nession/blob/178452c1fbda779bbfd74c6c2b13dd7a6f602129/docs/architecture/session-env-binding.md).
- Contracts: `crates/nession-protocol/src/contracts/env/v1.rs` and the
  catalog-generated Web bindings.
- Agent owner: `crates/nession-agent/src/tmux/env.rs`
  (`observe_effective`, provenance capture, exact allowlist).
- Server unit: `server_session_env_effective_get_v1.rs`, plus the identity-only
  `WebClientRegistry` notification tests.
- Web controller and tests: `web/src/capabilities/env/state/sessionEnvironmentStore.ts`,
  `sessionEnvironmentShared.test.tsx`, `EnvironmentPeek.test.tsx`.
- Issue-owned staging Cases cover the Peek/Workspace browser flow, real-tmux
  applied values and prompt convergence, canary/allowlist denial, CAS refusal,
  clear/restore, damaged-record divergence, session-switch fencing and the
  offline/unavailable states.
- The published interactive prototype is
  <https://bestnathan.github.io/nession/prototypes/session-env-capsule-4711/index.html>
  (design evidence, not Acceptance proof).

## Limits / when to revisit

- Status is `candidate` while #4711 is in PR/staging; re-verify against the
  merged staging SHA and then promotion to `main`.
- Only bash and zsh have a Session-local shell adapter. Other shells still
  materialize Layers A/B and report `unsupported_shell`.
- Session-addressed provider reads (#4080) resolve explicit Session overrides
  before the inherited Agent environment; the effective observation is a UI
  observation, not a new provider resolution path.
- Revisit if the allowlist grows beyond exact names, if raw values are exposed
  outside the Agent boundary, or if a second Web ENV store/poll is introduced.

## Related knowledge

- [Terminal tools capsule chord and command ownership](../terminal/terminal-tools-capsule-chord-and-command-ownership.md) — the upper Capsule slot that the Environment Peek shares.
- [Nession runtime directories and daemon process state ownership](nession-runtime-directories-and-daemon-process-state-ownership.md) — durable `$NESSION_HOME` state, including env bindings, is separate from process-lifecycle state.
- [Nession Sandbox policy and execution isolation architecture](nession-sandbox-policy-and-execution-isolation-architecture.md) — Sandbox policy is separate from the Session-owned environment binding.
- [Project declaration and workspace location ownership](project-declaration-and-workspace-location-ownership.md) — Project defaults are resolved into a Session binding at creation; later Project edits affect future Sessions only.
