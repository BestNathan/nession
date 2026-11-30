---
title: "Session parent association and incarnation-exact relationship ownership"
description: "One optional caller-declared SessionRef {session_id, instance_id} at creation; the owning Agent is its only writer, persists it with the child incarnation, injects reserved identity context, and existing lists project it without making a relationship tree the default"
topic: engineering
categories: ["architecture", "session", "identity", "agent", "protocol", "web", "ownership"]
status: verified
created_at: 2026-11-30T16:55:06Z
updated_at: 2026-11-30T16:55:06Z
sources: ["https://github.com/BestNathan/nession/issues/4729", "https://github.com/BestNathan/nession/pull/4805", "https://github.com/BestNathan/nession/blob/6bb97543747a0aec7d2574de448523ec186d4202/docs/architecture/session-parent.md", "https://github.com/BestNathan/nession/blob/6bb97543747a0aec7d2574de448523ec186d4202/crates/nession-protocol/src/contracts/session/v1.rs", "https://github.com/BestNathan/nession/blob/6bb97543747a0aec7d2574de448523ec186d4202/crates/nession-agent/src/tmux/manager.rs", "https://github.com/BestNathan/nession/blob/6bb97543747a0aec7d2574de448523ec186d4202/crates/nession-agent/src/tmux/env.rs", "https://github.com/BestNathan/nession/blob/6bb97543747a0aec7d2574de448523ec186d4202/web/src/product/session/model/sessionRelations.ts", "https://github.com/BestNathan/nession/blob/ebbbe5f13c235d65905d9344ed4757d743cca586/session-parent-4729/index.html"]
---

# Session parent association and incarnation-exact relationship ownership

## Decision

A Session may declare **one optional parent Session** when it is created. The
association is immutable for that incarnation and is not metadata, not a graph,
and not an authorization decision.

- **One protocol shape.** `SessionRef { session_id, instance_id }` lives in
  `nession-protocol` `contracts::session::v1`. `session_id` is the canonical
  existing address; `instance_id` is the durable `@nession_instance_id`. Both
  are required and unknown keys are refused. `parent: Option<SessionRef>` is
  carried by the existing create payloads/replies and by `SessionInfo`,
  `WebSessionInfo` and `AgentSessionUpdatePayload`. No root/children field,
  dispatch id, reverse index or second metadata store exists.
- **Declared context, not authority.** The field is caller-declared at
  creation. It grants no access to the parent, its Agent, ENV or terminal.
  There is no automatic caller discovery, session-scoped MCP credential,
  relationship Tool/CLI command or permission expansion. The Server refuses a
  **known** incarnation mismatch and never substitutes a same-name replacement;
  an unknown/offline reference stays opaque. The direct-Agent route preserves
  the declaration without claiming remote verification.
- **The Agent is the only writer.** It validates shape and self reference
  before host side effects, then commits the pair as the child incarnation's
  `@nession_parent_session_id` / `@nession_parent_session_instance_id` tmux
  options inside the create's required post-create phase. The record survives
  an Agent restart, dies with the tmux Session, and a same-name replacement
  starts without it. Ordinary identity-guarded compensation applies to a
  failure; duplicate names are refused before any write.
- **Reserved identity context.** The Agent's launch environment composition
  injects `NESSSION_SESSION_ID`, `NESSSION_SESSION_INSTANCE_ID` and, only with a
  declared parent, `NESSSION_PARENT_SESSION_ID` /
  `NESSSION_PARENT_SESSION_INSTANCE_ID` before workload start. They are context,
  not credentials; inherited values are withheld, the four keys are reserved by
  the Environment profile policy, and reapply cannot overwrite them.
- **Existing lists, exact instance.** Agent inventory, Server list/cache,
  Project-filtered list, both MCP list Tools and the CLI's existing list JSON
  carry the parent and instance. The Server cache preserves a known association
  for the same incarnation and inherits nothing into a replacement. Web/App
  build adjacency locally and attach a child only when **both** ids match a
  visible row; a missing/filtered/replaced/offline parent leaves the child
  visible and marked unavailable.
- **Quiet default, optional relationship mode.** The ordinary list stays flat
  and history-grouped; a declared parent adds at most one small secondary line.
  The existing list's optional relationship mode groups by the exact parent
  incarnation with expand/collapse, search auto-expansion, selection
  preservation, bounded depth and cycle protection. It is not a separate
  navigation destination and does not make an Agent the parent of anything.

## Evidence

Implementation PR https://github.com/BestNathan/nession/pull/4805 at commit `6bb97543747a0aec7d2574de448523ec186d4202`; the approved interaction prototype is
pinned at `ebbbe5f13` on the shared `prototype` branch. Protocol, Agent
real-tmux, Server route/registry/DB, MCP Tool, list and Web model/pattern tests
are listed in `docs/architecture/session-parent.md` under Verification owners.
Staging Acceptance Cases `e2e/acceptance/cases/4729/SC-02..05` carry the
runtime/browser evidence; SC-01/SC-06 are PR-stage.

## Limits and when to revisit

- No mutable/reparenting operation, lifecycle cascade, message bus or
  orchestration is implied. Parent deletion does not stop the child and child
  termination never stops the parent.
- The association is not authenticated provenance. A future authenticated
  caller-identity contract would be a separate decision, not a reinterpretation
  of this field.
- #4601's scoped route identity can be carried inside `session_id` as an opaque
  canonical address; this contract never parses it.

Related knowledge:

- [Session metadata and display identity ownership](session-metadata-and-display-identity-ownership.md) — mutable user work context, deliberately separate from this immutable creation input.
- [Nession MCP access layer semantic tool ownership and protocol versions](nession-mcp-access-layer-semantic-tool-ownership-and-protocol-versions.md) — both existing create/list Tools carry the field without a new Tool.
- [Session environment binding and effective observation](session-environment-binding-and-effective-observation.md) — the reserved context keys live in the runtime-owned environment composition.
- [Web Session-first navigation, reserved rail and explicit experience mode](../web/web-session-first-navigation-reserved-rail-and-explicit-experience-mode.md) — the ordinary flat list and its optional relationship mode.
