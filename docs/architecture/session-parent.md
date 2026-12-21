# Session parent association (#4729)

> Requirement: [GitHub #4729](https://github.com/BestNathan/nession/issues/4729).
> Related owners: [protocol.md](protocol.md) (Protocol Kernel contracts),
> [mcp.md](mcp.md) (creation/list Tools), [../design/product-model.md](../design/product-model.md)
> (Session product meaning), [../design/design-system/patterns/session-list.md](../design/design-system/patterns/session-list.md)
> (list interaction), and the Agent's Session/tmux ownership rules in
> [../../crates/nession-agent/AGENTS.md](../../crates/nession-agent/AGENTS.md).

A Session may declare **one optional parent Session** when it is created. The
association is immutable for that incarnation and is not metadata: it cannot be
edited, moved, queried as a graph, or used as an authorization decision.

## The contract

`nession-protocol` `contracts::session::v1` owns one reusable shape:

```text
SessionRef {
    session_id: String,   // canonical Session id: agent_id:session_name or #4601 s1_… scoped id
    instance_id: String,  // durable tmux incarnation (@nession_instance_id)
}
```

`parent: Option<SessionRef>` is carried by the canonical create payloads
(`SessionCreatePayload`, `ServerSessionCreatePayload`,
`ClientSessionCreatePayload`, `WebSessionCreatePayload`), by the create replies
(`SessionCreateResponse`, `ClientSessionCreateResponsePayload`,
`WebSessionCreateResponse`), and by the existing list projections
(`SessionInfo`, `WebSessionInfo`, `AgentSessionUpdatePayload`).

Both identifiers are required. The address uses the canonical Session id owned
by #4601: the legacy `agent_id:session_name` form or a scoped `s1_…` id.
Validation reuses that owner's `decode_session_id` rather than maintaining a
second route parser; a scoped id's embedded incarnation must equal the sibling
`instance_id`, which is the canonical lowercase hyphenated UUID the Agent
stores. Unknown keys in the parent object are refused. No root/children field,
dispatch id, generic graph, reverse index or second metadata store exists.

## Trust boundary

The parent is **caller-declared context**, not authenticated provenance and not
authority. It grants no access to the parent, its Agent, its ENV or its
terminal. There is no automatic caller discovery, session-scoped MCP
credential, relationship-specific Tool/CLI command, or permission expansion.

Validation happens before side effects where the owner can know the answer:

- the MCP Tools, Server create route and Agent create routes validate shape,
  nonempty canonical identifiers and reject a self reference;
- the Server refuses a **known** incarnation mismatch against its session
  registry and never rebinds a stale reference to the current same-name row;
- scoped creation requires an observed parent incarnation. Legacy unscoped
  protocol calls may retain an unobserved reference as an opaque declaration;
- the direct-Agent route cannot verify a remote parent, so it preserves the
  declaration and makes no verified-provenance claim.

On the Server create path, an exact parent instance with a persisted Project
membership supplies the child's Project context. An explicit Project must
agree with that membership. The chosen Project still validates the child's
target and supplies its own create defaults. A conflict is refused before an
Agent command. This uses the Server's binding for the observed parent, so an
opaque reference or caller-supplied Project claim cannot establish a parent's
membership.

A peer that cannot persist a supplied parent must refuse or report an explicit
partial outcome. The create reply therefore carries the committed parent; a
requested parent missing from the reply is an error telling the caller to read
back, never a successful create with a dropped field.

## Ownership, persistence and recovery

The **target Agent is the only writer**. It validates the reference, then
writes the pair into the child incarnation's durable tmux record as
`@nession_parent_session_id` and `@nession_parent_session_instance_id`, as
required post-create steps before the create reports success. This is the same
per-incarnation device the instance identity already uses: it survives an Agent
restart, dies with the tmux Session, and a same-name replacement starts without
it. There is no second relation database or reverse index.

The create's ordinary compensation applies: a failure after `new-session`
removes the Session it created and its binding state, so a retry starts with no
partial association. Duplicate names are refused before any write, and
identity-guarded cleanup from #4302 keeps a replacement untouched.

The Server's session table is a restart-recovery cache, not the owner. It
mirrors the pair for listing and restores it after restart; a partial report
from a legacy peer preserves a known value for the same incarnation, and a
replacement inherits nothing. Parent deletion/offline or Project rebinding does
not change the stored association or stop the child; terminating a child never
terminates its parent. No historical backfill is attempted.

## Session context environment

The Agent's existing environment composition injects four reserved variables
into the initial process (native and managed launch paths):

```text
NESSION_SESSION_ID
NESSION_SESSION_INSTANCE_ID
NESSION_PARENT_SESSION_ID              (only with a declared parent)
NESSION_PARENT_SESSION_INSTANCE_ID     (only with a declared parent)
```

These are **context, not credentials**. They are pushed after the caller's ENV
overlay, the four keys are reserved by the Environment profile policy, and
reapply cannot overwrite them. Inherited values are withheld from a new
Session, so a child Agent or an independent incarnation never inherits a prior
parent's context.

## List and client projection

Existing Agent inventory, Server list/cache/refresh, Project-filtered list,
MCP list Tools and the CLI's existing list JSON all carry the optional parent
and the instance identity. A row is linked only when both ids match a visible
row; a same-name replacement is a different incarnation and is rendered
unavailable, never as the child's parent. Web/App build adjacency locally from
the visible list and keep the ordinary flat/history view as the default.

## Verification owners

- `crates/nession-protocol/src/contracts/session/tests.rs` — shape, optional
  parent round trip, unknown keys, instance format.
- `crates/nession-agent/src/tmux/manager.rs` (`parent_create_tests`) — real
  tmux env/options, no-parent replacement, refusal before creation.
- `crates/nession-agent/src/tmux/env.rs` — reserved keys/profile refusal.
- `crates/nession-server/src/server/handler/tests/server_session_create_v1.rs`
  — forward/confirm, known mismatch, self/malformed refusal, partial outcome.
- `crates/nession-server/src/registry/session.rs` — same-incarnation preserve
  and replacement isolation.
- `crates/nession-server/src/db/mod.rs` — cache round trip and replacement.
- `web/src/product/session/model/__tests__/unit/sessionRelations.test.ts` and
  the SessionList pattern tests — exact linking, collapse/search, cycles.
