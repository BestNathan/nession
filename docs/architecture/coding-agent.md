# Coding Agent integration

The Agent owns one Coding Agent service. Web/App, the typed Rust client and
MCP reach it through the Nession Protocol Kernel and authenticated routes.
The Agent composes providers by unique ID, exposes their display names, and
authorizes Session control and history scope resolution. The Session runtime
owns the PTY, tmux, input ordering and control leases.
[Requirement #5093](https://github.com/BestNathan/nession/issues/5093)

## Registry and runtime

Listing providers reads registration metadata. Each adapter implements status,
enter, submit, cancel, exit, conversations and messages. The addressed
operation reports Unsupported when the adapter cannot provide its semantics.
Executable lookup belongs to launch. A failed launch has no effect on registry
membership, history, or unrelated operations. CLI, App Server, native APIs and
ACP are adapter implementation choices.

A Session incarnation and opaque process instance fence a runtime reference.
A manually started CLI is eligible when the provider can verify membership.
Observation records process presence, activity, conversation binding, source
and freshness independently. Ambiguity blocks control until the target is
verified.

The authenticated mutation lane checks the caller-observed Session incarnation.
The service verifies the current process, freshness and any expected exact
conversation. A verified binding requires the caller to name it, while an
unbound runtime can proceed with no expected conversation. The adapter must
recheck the target and prove readiness and writer ownership where input is
applied. Busy, waiting and unknown activity block submit. Cancel requires
proof of the current work and confirms only observed termination. Exit
preserves the Session shell and workspace.

An applied literal PTY write reports input dispatched. Accepted requires native
evidence associated with the addressed conversation. If a write may have crossed
the boundary and the result is uncertain, return indeterminate. A same-ID retry
replays the original receipt for the same authenticated operator, operation and
payload. Conflicting reuse is refused. Receipts are bounded and live within an
Agent process. Reconcile uncertain sends before resubmitting, including after
an Agent restart.

## Persistent history

The owning Agent resolves a history scope from an authorized default profile,
Session execution context, or explicit opaque scope ID. IDs denote provider
storage authorized for the Agent, effective user/profile and filesystem or
Sandbox boundary. Scope identity survives runtime exit and Agent restart while
the storage and authorization remain. The resolver refuses ambiguity and
unauthorized selectors. A cwd filter narrows an authorized result.

A conversation reference combines an authorized scope with an exact native
ID. List orders by newest activity first, missing timestamps last, with the
conversation reference as deterministic tie-breaker. Message pages retain
native chronology and available native item/turn IDs. Both reads are bounded
and preserve completeness. A continuation is bound to the resolved scope,
query and snapshot generation. Resume checks authorization and delegates the
exact conversation to the adapter, which checks launch-context compatibility.

## Codex native integration

Codex launches through the managed native tmux Session. At enter, the Agent
uses the environment inherited by a new window to resolve PATH, HOME and
CODEX_HOME. Codex registers independently of the installed CLI. Enter invokes
the resolved executable directly without a product version pin, a version or
capability probe, or a cached startup availability decision. Both the Remote
TUI and its private App Server inherit the launch environment and share native
Threads and Turns. Managed Sandbox launch
requires a proven equivalent execution and storage boundary. The Agent
refuses it with the current integration.

Status asks the Session process owner for executable evidence
in its Panes. The Session incarnation, Pane, PID and native start identity
produce a stable observation reference while that process survives. A manual
TUI, or a surviving managed TUI whose control ownership cannot be recovered,
can be observed as running with unknown activity and unbound conversation.
The Agent refuses mutations that require an endpoint it cannot verify.
Multiple candidates are ambiguous. Process evidence does not read argv or
environment or derive structured history from terminal content.

The managed adapter verifies the current native Thread before applying a
mutation. The native idle check can race terminal input from the Remote TUI.
Cancel acknowledges a request and clients use status to observe termination.
Exit requires idle, closes the owned TUI and App Server, and preserves the
original Session and Codex storage. Resume checks storage authorization and
the exact native ID before launch, then checks the restored Thread. A verified managed server records its exact conversation claim in the Session so another
managed runtime on that Agent can refuse a duplicate restore after service recreation. Runtime
references change when the TUI process changes, including on resume.

Codex inventory and messages read native JSONL rollouts in the authorized
CODEX_HOME, including archived rollouts. The default is the Agent user's
configured Codex home. A live Session can resolve its own native storage.
The Agent seals authorized roots into opaque scope IDs using a private
persistent key. The same Agent and OS user can resolve the scope after the
Session exits. Transcript contents remain in Codex storage. Inventory uses rollout modification time
as observed activity time and reports unknown runtime activity. Message reads
preserve the rollout order and native identifiers where recorded. Incomplete
or unsupported records may reduce completeness. The common service binds
bounded page cursors to the query and the adapter snapshot generation. The
[adapter's capacity guards](../../crates/nession-codex/src/provider.rs) bound
concurrent managed runtimes and history reads. The
[rollout reader](../../crates/nession-codex/src/history.rs) bounds directory
walking, record size, and total message work. Exhausting capacity refuses the
affected operation. A read that reaches its transcript budget reports partial
completeness.

[#5094](https://github.com/BestNathan/nession/issues/5094) owns native
acceptance and evidence for this integration.

## Transport succession

The eight Coding Agent Protocol Units retain their identities. The
[Protocol Kernel](protocol.md) selects contract versions independently of
provider product versions. Registry, conversations and messages offer v2 with
the ID/name descriptor, scope selectors and exact conversation references.
Registry v1 projects unknown availability, no detected version and an empty
capability list. History v1 translates explicit references through the scope
resolver and returns Unsupported for the obsolete runtime selector. Status and
mutation wire contracts remain v1. The existing MCP tools publish typed schemas
from the current arguments.

The [#4949 framework design](../superpowers/specs/2026-12-04-coding-agent-runtime-standard-design.md)
and [#4950 Codex design](../superpowers/specs/2026-12-04-codex-provider-design.md)
record the original delivery and acceptance. Claude and AGY retain their
existing route and transcript contracts.
