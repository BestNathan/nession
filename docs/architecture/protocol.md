# Protocol Architecture

How Nession's protocol is organised, who owns what, and where new code goes
(#678). Product design truth lives in [`docs/design/`](../design/README.md);
this document describes the protocol layer's vocabulary and rules.

## The model

Nession does not have one protocol version. It has a set of independently
evolving **Protocol Units**:

```text
Consumer ──▶ Contract ──▶ Provider ──▶ Generation
```

| Term | Means | Lives in |
|---|---|---|
| **Protocol Unit** | One independently evolving, consumer-visible protocol semantic — `git.status`, `session.attach` | the owner's `protocol/`, or `contracts/` when the owner is Nession itself |
| **Contract Version** | The wire/semantic version of that unit | the unit's contract |
| **Provider** | Who implements it | a crate (`nession-git`, `nession-agent`, …) |
| **Consumer** | Who depends on it | Web, CLI, Server, MCP |
| **Generation** | A provider's implementation lineage under one contract version | the provider's `runtime/` |
| **Protocol Kernel** | The stable mechanism: identity, envelope, descriptor, manifest, resolution | `crates/nession-protocol` |
| **Protocol Manifest** | What a runtime actually offers, derived from what it composed | runtime output |

### Two evolution speeds

```text
Unit   evolves by succession.   New versions are added beside old ones.
Kernel evolves by convergence.  Its shape settles, because everything depends on it.
```

A bug fix, a race fix, a performance change: same contract version, new
generation. A renamed field, a changed unit, a new required field, changed error
semantics: new contract version. Collapsing those two into one number is how a
bug fix starts looking like a breaking change.

### Identity and the message type

`git.status` is the protocol. Its contract also declares the message types it
travels as — and since `#912` those are the same string, because the wire *is*
the id. The two remain separately *modelled* so a transport rename can be told
apart from a semantic change: only one of those is a breaking event, and
otherwise both would look like "the string changed".

That the separation is currently unexercised is a fact about today's units, not
a licence to collapse the fields — `protocol-identity.md` records why it is
kept, and it is what would let one unit answer on a second wire without a second
identity.

Message types therefore live on the contract as data, never as the only
definition of a protocol.

### Transport field names

**Every Nession-owned object field that crosses a transport boundary is
`snake_case`**, across WebSocket, HTTP and MCP: request, response,
notification and control payload properties, envelope fields, typed error
fields, nested objects, Nession MCP tool arguments/results, and Nession HTTP
JSON and query names (#3371). A field name is part of the wire contract — a
producer writing `originalPath` and a consumer reading `original_path` agree
with themselves and disagree with each other, and the failure is a silent
`undefined` a long way from either side.

The rule is about **keys that cross the boundary**, not coding-language
properties:

- Protocol Unit ids, `msg_type`/wire names and operation names are identities,
  not fields. They keep their lowercase/hyphen spelling (`git.create-commit`,
  `claude-code.read`); this rule does not ban hyphens in ids.
- Enum values, statuses and error-code values are not fields.
- Rust/TS/React field names follow their language conventions internally.
  A different internal spelling is allowed only behind an explicit typed
  adapter that translates at the boundary.
- Keys defined by an external protocol remain standard-compliant: MCP/JSON-RPC
  `protocolVersion`, `jsonrpc`, `method`, `_meta`, `clientInfo`; HTTP standard
  headers. Third-party GitHub API responses and Claude Code JSONL are external
  inputs and are converted at their adapters.
- Opaque provider maps are not renamed: kernel resource keys such as
  `memory.max`, Git metadata, user-defined maps and arbitrary blobs.

The canonical spelling is enforced by rule 6 of `scripts/protocol-gate.mjs`
(the `protocol-integrity` Gate). It inspects the generated protocol bindings
(the Web's actual projection, nested shapes included), `serde` field renames
in protocol contracts and MCP Tool argument DTOs, hand-written JSON payloads
in Server/Agent/client/MCP paths, and literal Web transport send/request
payloads. Opaque keys are exempt only inside their owning maps, not merely
because their names contain a dot or start with an underscore. Computed
payloads still require typed contracts or explicit boundary adapters; the
static Gate does not infer arbitrary JSON value or TypeScript object flow.

#### Pre-release in-place normalization (#3371)

These Nession communication contracts had **not been published** when the rule
was adopted. The existing v1/v2 contracts were therefore corrected **in place**
— including their fixtures and generated projections — with no new Contract
Version, no version bump, no dual names and no compatibility alias. This was an
owner-approved, coordinated pre-release normalization, not a new operation and
not a claim of released-peer interoperability.

This exception is exhausted once a contract has been published. From then on,
renaming a transmitted field is a consumer-observable change and follows
[Publish a new Contract Version](#publish-a-new-contract-version).

### One wire per operation

**A request and its reply share the same wire name.** They are told apart by the
envelope's `id`, never by `msg_type`: a caller holds the id it sent and treats
the message carrying it as its answer. Everything else — a request that is still
in flight, a notification, a message whose requester has given up — is routed by
name as before.

`<unit>.<operation>.response` was the previous spelling, and it is gone. It made
every operation two names that had to agree, and the second one bought nothing:
the Web's router has always keyed its pending map by `id`
(`platform/socket/MessageRouter.ts`), so `msg_type` was never what correlated a
reply there. The CLI matched `msg_type` against the reply's name, which is the
one place the suffix was load-bearing — it correlates by `id` now, in the same
change as the wire names.

Two consequences worth knowing:

- **Pending wins.** When a message arrives whose `id` is in the caller's pending
  map it *is* the reply, whatever else subscribes to that name. This is not an
  accident of one implementation: `MessageRouter.handleIncoming` returns as soon
  as it has correlated, so a reply never reaches subscribers. The edge case is a
  reply that arrives *after* its request timed out — its id is no longer pending,
  so it fans out to subscribers as an unsolicited message of that name.
- **A one-way unit is one wire, not half of two.** A unit that is sent and not
  waited for (`server.agent.session-update`) has `response: None`: the reply
  slot names a *shape under this unit's wire*, so it is the wrong place to
  describe a message that is not an answer at all.

### One wire, several generations

**The wire locates the Protocol Unit; `contract_version` selects which
generation of its contract answers.** Since the wire *is* the id, a unit serving
v1 and v2 travels as **one** wire — `git.status`, not `git.status.v1` and
`git.status.v2`. Those would be two names for one identity, and they would encode
the version into the very thing that is supposed to carry no version.

```text
git.status                       wire / Protocol Unit
    ├── contract_version 1  ──▶  the v1 contract's handler
    └── contract_version 2  ──▶  the v2 contract's handler
```

The manifest still says one thing about the unit — `versions: [1, 2]` — and
picks nothing. Selection is the resolver's, per target, by highest common
version.

Three consequences that are easy to get wrong:

- **"One wire per operation" is about the Unit, not about a generation.** Two
  arms on one wire are not two routes on one wire. A dispatch table matching
  `wire` alone cannot express this — the second arm would be an unreachable
  pattern, which an `-D warnings` build turns into a failure rather than a
  surprise. The tables match `(wire, version)`.
- **A message naming no version resolves to v1**, because that is the only thing
  it could have meant before versions existed. That rule is what makes the
  tuple matchable at all, and it is stated where it is implemented rather than
  left to the reader.
- **The version rides in the payload.** It is where the contract puts it, and
  both paths that dispatch — the relay and the direct/P2P socket — read it the
  same way. Whether it should move to the envelope is an open question, taken
  only if dispatch proves the payload position insufficient.

Refusing an *unversioned* call is where this meets callers, and it is confined
to the ambiguous case: see *Resolve as a consumer* below.

### The three wire categories

Every wire is one of three kinds, and its **name says which**. This is the whole
of the naming model; the rest of this section is why each row is what it is.

| | wire | who may send | reply | who handles |
|---|---|---|---|---|
| **Operation** | `<answerer>.<subject>.<operation>` | the caller | yes — paired by `id` | **one** runtime |
| **Notification** | `<emitter>.<subject>.<event>` | **one** runtime | none | whoever subscribes |
| **Control** | `control.<verb>` | **any** runtime | none | **every** runtime |

The difference is structural, not stylistic. An operation has exactly one
runtime that answers it; a notification has exactly one that sends it; control
has **neither**, which is why it is not a kind of operation and why it gets a
prefix instead of a runtime name. The first segment of an operation answers
"who answers this?", of a notification "who sends it?" — the same position
answering two different questions is what this model removed, and it is why a
wire whose category you cannot tell from its name is a wire to rename.

`scripts/protocol-gate.mjs` checks the last two rows (`just check-protocol`):
a notification's first segment must be a runtime name, and every control wire
must have a branch in every runtime's dispatch table. Its selftest injects each
rule, positive and negative, into a fixture tree.

**A unit is an operation**, and it is the only category a manifest describes.
That is what makes the other two visible to a gate: a declared wire that no
generated binding carries is a notification or a control, and nothing else.

#### Notification

A message a peer pushes on its own initiative, on a wire of its own:

```text
server.agents.changed      the server pushes the agent list
server.sessions.changed    the server pushes the session list
server.commands.changed    the server pushes the saved-command list
agent.terminal.output      the agent streams terminal bytes
```

Nothing answers one, so no route table has an arm for it and no contract carries
it — which is why `just codegen` emits nothing for it and the Web subscribes to
the name rather than importing a binding. Its declaration is a `pub const` in
the file that sends it (`web_client_registry.rs` for the three above).

`sessions.changed` and `agents.changed` were the previous spellings, and the
emitter segment is not decoration: without it the first segment meant "who
answers" on an operation and *nothing at all* here, so a reader could not tell
which peer emitted a wire, or whether it was an offer at all.

#### Control

A message **any peer may send**, that **needs no reply mechanism**, and that
**every peer must handle**:

```text
control.heartbeat   the agent tells the server it is alive
control.ping        a peer asks whether the far end is there
control.pong        and a peer says it is
```

The three properties are one property. Because no single runtime owns a control
message — unlike an operation's answerer or a notification's emitter — there is
no "who" to name it after, and no counterpart for a reply to travel back to. So
it takes a prefix that is not a runtime, and carries no reply.

**`control.pong` is not a reply to `control.ping`.** It is a one-way message of
its own; the protocol performs no pairing for control wires, and nothing derives
a correlation between the two. A peer *may* answer a ping with a pong, and that
is two independent messages rather than one request and its response. (The pong
the agent sends carries the ping's `id` because the envelope's `id` is the
sender's to set — not because a router reads it as a pairing.)

**There is no acknowledgement.** `server.heartbeat.ack` existed and has been
deleted rather than renamed: control has no acknowledgement, and the agent's
handler for it only logged. (An older comment claimed it reset a "miss counter";
the counter does not exist in `nession-agent`, and never did.)

Because control is symmetric, **every runtime handles every control wire**,
whether or not today's senders reach it. That is the one thing about the
category a static check can hold, so `scripts/protocol-gate.mjs` holds it as
rule 5. "Every runtime" means every runtime with a dispatch table — the three in
the tree: the server's (`server_routes!`), and the agent's two (`core_routes!`
for the server connection, `p2p_routes!` for its own socket). A browser has no
route table (it subscribes by name) and the CLI dispatches nothing, so neither
is one of these; the check is over what it can see, and that limit is stated
here rather than left to be discovered from a passing run.

A control wire is handled **beside** the route table, never as an arm of it.
The macros emit a descriptor per arm, so an arm would advertise a unit — and an
offer is the wrong description of a message every peer handles.

## Ownership and the dependency rule

```text
Protocol Unit  ──▶  Protocol Kernel
Protocol Kernel ──✗──▶ concrete Protocol Unit
```

This is enforced, not documented-and-hoped:

- `crates/nession-protocol`'s `Cargo.toml` has no path to `nession-common`,
  `nession-agent`, `nession-server`, `nession-git`, `nession-claude-code`, MCP or
  Web. A resolver that cannot name a concrete provider cannot depend on one.
- A concrete provider owns its DTOs, operation identity, contract metadata,
  compatibility adapters and fixtures. The kernel does not centrally own
  extension DTOs — the crate that *implements* a contract is the only one that
  can answer "what changed?" when it moves.
- The Server's generic relay depends on **no** concrete provider crate. It
  routes by manifest, not by knowing a payload schema.

### What is not a Protocol Unit

A **unit is an operation**, and that is the whole of it. Two wire categories are
not units — **notification** and **control** — and three things are not protocol
at all:

- **Notification** — one runtime pushes it and nothing answers it. It has a wire
  and a payload type, which is why it is the one that gets mistaken for a unit.
- **Control** — any runtime may send it, every runtime must handle it, and
  nothing pairs it. Also mistaken for a unit, and for a worse reason: it *is*
  dispatched everywhere, so "something handles it" is true of it.
- **Product Capability** — a user-visible thing with a presence state (Files,
  Git, Claude Code in the Web UI). It *consumes* contracts; it is not one.
- **Transport Plugin** — a client-side adapter with no presence. Also not a
  contract.
- **Transport mechanism** — TLS, framing, serialisation. These are kernel, and
  they do not get generations.

Five concepts, five names. A sentence where "capability" could mean any of them
is a sentence to rewrite.

#### Why neither is a unit

The two non-operation categories are *inside* the protocol — each has a wire and
a payload — which is why they are the ones that get mistaken for units. The test
is one question, and it is about the **manifest**, which is a statement of what
you can ask a peer for:

> **Is it an offer this peer makes to a caller?**

An operation is. A notification is not — nothing can ask for one, and no route
table has an arm for it. A control message is not either, and that is the part
worth stating: every peer *handles* one, so "a dispatcher answers it" is
half-true of it, but no peer *offers* it and none answers it. Advertising one
would claim an offer that does not exist in exactly the way advertising an
acknowledgement would have.

Both are still declared. A notification's wire is a `pub const` in the file that
sends it; a control wire's is a `pub const` beside the code that handles it.
That declaration is how `scripts/protocol-gate.mjs` knows the wire exists at
all — nothing else can carry it — and it is why the gate reads declarations
rather than route tables.

Neither has a generated binding, because `just codegen` emits what the contracts
declare and neither is a contract. For a notification that is a live concern
rather than a curiosity when the receiving peer *is* the Web: a shape no unit
carries gets no binding, so the Web names the wire as a string. `server.agents.
changed` is that case, and the string is checked by rule 1 like any other.

##### How a notification is negotiated

A manifest describes operations, so a notification has no manifest entry to
resolve. When only some peers can accept one, the capability travels on the
operation reply the consumer already has: `agent.attach` states
`terminal_capabilities`, and a client that does not find
`terminal-progress-notifications-v1` keeps sending the v1
`agent.terminal.output.applied` operation.

`client.terminal.output.progress` is the Web → Agent half of that negotiated
pair: the same cumulative parser-applied facts as the v1 operation, sent as a
notification whose emitter is `client`. Nothing answers it; an accepted,
duplicate, stale or malformed report is internal bookkeeping. Its exception
path is `agent.terminal.reconcile-required`, an Agent → Web notification sent
only to the exact authenticated subscription whose progress it could not
accept (or whose renderer/epoch binding it must replace). A Relay forwards both
unchanged; it does not mint a subscriber generation, validate the report,
credit bytes or synthesize the notice.

The two are deliberately **not** a conversion of the v1 operation. Old Web,
Agent and Relay combinations keep the request/reply path until the attach
reply states the capability, which is why the v1 operation's shape and wire
stay untouched.

The same test, in the form that fits a catalog entry, is on the `Unit` type in
`crates/nession-protocol-codegen/src/catalog.rs` — which is where someone arrives
when the schema reports that a unit has no `response`.

#### What the heartbeat taught

`server.agent.heartbeat` was a unit with `response: None`, and its
acknowledgement travelled on `server.heartbeat.ack`. Read together with rule 1
(one wire per operation) that arrangement said: the heartbeat is an operation
whose answer is a *notification*. It was not — nothing answered the heartbeat,
and the ack's handler on the agent logged and returned.

The unit and the ack are both gone. The heartbeat is `control.heartbeat`, the
ack does not exist, and the `response: None` that used to explain the ack is no
longer needed: there is no reply to have a shape. Three separate comments had
each been written to justify the arrangement — one on the catalog entry, one on
the agent's protocol module, one on the server's handler — and the cost of it
was a reader hunting for the unit that carried the ack's payload, which did not
exist and should not.

## Directory layout

### The kernel

```text
crates/nession-protocol/src/
├── lib.rs
└── kernel/
    ├── mod.rs
    ├── identity.rs     ProtocolId, ContractVersion
    ├── envelope.rs     the one Message envelope
    ├── descriptor.rs   what a unit declares about itself
    ├── manifest.rs     what a runtime actually offers
    ├── resolver.rs     requirements ∩ manifest
    └── error.rs        what resolution can refuse
```

### Core contracts

The units Nession itself owns live under `contracts/` — one module per family,
one file per contract version:

```text
crates/nession-protocol/src/contracts/
├── agent/v1.rs       agent.register, agent.address.update
├── session/v1.rs     session.create, session.attach, session.env.apply
├── env/v1.rs         env.{list,get,write,delete} at both ends
├── commands/v1.rs    commands.{list,add,remove,update}
└── server/v1.rs      server.info
```

The family is the segment the protocol id names: `server.session.attach`
belongs to `session`, `server.env.list` to `env`. Placement is then a lookup
rather than a judgement, which is what keeps the directory from decaying into a
`misc/`. A cross-family reference is normal and expected — an attach response
carries env snapshots — and it is an ordinary `use` that the compiler checks.

A family becomes a version *directory* when it holds a second version; a `v1/`
directory holding the only version is structure without content. So each family
is a directory today (it will grow one day) and each version is a single file —
the same rule as the provider layout below, applied to the units Nession owns.

A contract's tests live beside it, in `contracts/<family>/tests.rs`. A contract
whose tests sit in a shared file two directories up is one that can change
without its tests being read.

`contracts/` is not a central DTO repository, and the distinction is the whole
point of the ownership rule: `nession-protocol` owns the units *Nession itself*
serves, and a concrete provider owns its own. What makes them different is not
who reads them but who can answer "what changed?" — for `session.attach` that
is Nession, for `git.diff` it is `nession-git`.

### A provider

```text
crates/nession-git/src/
├── protocol/          the contract: typed request/response + wire shape
│   ├── status/
│   │   └── v1.rs      request, ok-payload, descriptor, and every type it carries
│   └── diff/
│       └── v1.rs
├── runtime/           the implementation: what answers those contracts
│   ├── cmd.rs         the one place a `git` process is spawned
│   ├── security.rs    the input boundary
│   └── status.rs …    the parsers, and the `impl` blocks for the shapes
├── agent.rs           the erased dispatch boundary
└── lib.rs
```

The split is load-bearing rather than tidy. `protocol/` is what a consumer
codes against and what a version bump changes; `runtime/` is what may be
rewritten freely under the same contract version — which is the "two evolution
speeds" distinction above, made visible in the tree instead of stated only in
prose.

**Every type on the wire is a type in `protocol/`, including the payloads.**
That was not true until `#678` Phase 5 needed it: the requests and ok-wrappers
were typed, but their payloads (`RepoStatus`, `Branches`, `History`, …) were the
*parser's* types, living under `runtime/`. Nothing enforced the rule, so nothing
noticed — until a generator asked "what shape is this contract?" and the answer
was in the implementation half. `runtime/` now imports those shapes instead of
declaring them, and keeps only what it does with them.

The `impl` blocks stayed in `runtime/` on purpose. A shape is what the wire
carries; `RepoStatus::is_clean()` is a question someone asks *about* one.

Typed at the contract boundary; erased only at the dispatcher boundary. The
outermost `handle_command(command: &str, payload: Value) -> Value` stays — it is
how a registry dispatches without knowing every type. What changes is that the
`Value` is decoded into a typed request **once, at the boundary**, and never
carried through the provider as the contract.

## How to evolve a Protocol Unit

### Add a Protocol Unit

1. Choose the canonical id: lowercase segments joined by `.`, at least two
   segments (`unit.operation`), no underscores. `git.status`, `claude-code.read`.
   The `protocol://` prefix is a display convention and is rejected by
   `ProtocolId::new`.
2. Write the contract **where its provider lives** — a typed request, a typed
   response, and a `ProtocolDescriptor` naming the owner and the contract
   versions. For an extension that is the provider's crate
   (`nession-git/src/protocol/<unit>/v1.rs`); for a unit Nession itself serves
   it is `nession-protocol/src/contracts/<family>/v1.rs`. What does **not** go
   in `nession-protocol` is another crate's DTOs — see "What this crate is not"
   in `lib.rs`, and the ownership test below.
3. Declare the wire message types on the contract. They are the transport
   projection, and since `#912` the wire **is** the id — a unit whose id is not
   also a wire is one no peer can call. The kernel still models the two
   separately, because that separation is what makes a transport rename a
   non-event rather than a semantic change; it is simply not exercised today.
   `protocol-identity.md` owns the rule and the one boundary it has.
4. Register the provider at the composition root. The manifest is derived from
   what is composed — nothing advertises a contract no runtime serves.

### Publish a new Contract Version

Upgrade the version when a consumer-observable thing changes: a new **required**
field, a removed or renamed field, a changed type or unit, changed defaults,
changed error semantics, a new enum value that breaks an old consumer, or a
permission change that alters observable behaviour.

Do **not** upgrade for a bug fix, an internal refactor, a new optional field
whose absence preserves the old meaning, or a new response field consumers
already tolerate. For example, `AgentAddress.probe_url` (#4618) is an additive
`Option<String>` (`serde(default, skip_serializing_if = "Option::is_none")`):
a peer that omits it is probed through the legacy WS-upgrade compatibility path,
so mixed-version clients/servers/agents stay compatible without a version bump.

The same rule covers the scoped Session identity (#4601): `server_instance_id`
and `native_session_id` are additive `Option<String>` fields on the existing
session contracts, and a peer that omits them keeps the legacy
`agent_id:session_name` meaning. The canonical route shape, codec and
name-key migration status are owned by
[session-identity.md](session-identity.md); do not add a second id codec or a
private wire convention for it.

The only in-place field rename is the owner-approved **pre-release**
normalization documented in [Transport field names](#transport-field-names);
it applies to unpublished contracts only and does not weaken this rule once a
contract has a released peer.

Add the new contract **beside** the old one: a new `v2.rs` next to `v1.rs`,
both listed in the family's `mod.rs`. Never edit a shipped version in place to
express a new one — that is the "optional fields and serde defaults instead of
versions" failure, and it makes the old wire shape unrepresentable.

A family whose versions diverge — `session.create/v2` while `session.attach`
is still v1 — promotes its version files to directories, `session/v1/` and
`session/v2/`, so a version is one addressable thing rather than a suffix
scattered across a file. Until then the files stay files.

### A peer with no manifest is refused

`#678` is a **breaking upgrade**, and this is where that is decided. An agent
that advertises no manifest does not connect.

The alternative — a legacy adapter, with each contract declaring an old wire
shape and a downgrade rule — was designed and is deliberately not built. It
would be machinery for serving peers that will never exist here, and every part
of it is a place where a wrong guess is invisible: a relay that went through an
adapter looks exactly like a relay that did not need one. Refusing cannot be
wrong quietly.

Two things follow, and they are the whole mechanism:

- **Registration refuses.** `agent.register` without a `protocol_manifest` is
  answered `status: "rejected"` and the agent's connect fails. The field stays
  `Option` on the wire so this is a *clear rejection* rather than a parse error —
  an old agent's payload deserializes, and the answer says why.
- **The relay refuses.** A target the registry holds *no* manifest for is not
  relayed to. Registration already turns those away, so reaching this means a
  **straggler**: one that registered before the server was upgraded and has not
  reconnected since. It answers `contract_not_supported`, which is a
  unit-scoped refusal that leaves the connection and every other unit alone.

So the vocabulary changes with it. There is no **Legacy Peer** — a peer whose
answer is unknown — because there is no state in which the server has to
proceed without one. The only two states are *has a manifest* and *has not
reconnected*.

### What is refused, and what is not

The same section has to be read together with the one above, because "refuse"
means two different scopes:

| Situation | Scope | Answer |
|---|---|---|
| No manifest at `agent.register` | connection | rejected; the agent never comes up |
| No manifest in the registry (straggler) | unit | `contract_not_supported` on each call; the socket stays |
| Manifest present, unit not advertised | unit | `contract_not_supported`; the socket stays |
| Manifest present, named version not offered | unit | `contract_not_supported`, naming both sides |

Only the first is a connection-level answer, and it is the only one that is
about the *peer* rather than about a *call*. The rest are the design's
"a unit with no common version disables that unit and does not take the
connection with it", which is why a target that simply lacks one extension still
serves every other one.

### Resolve as a consumer

A consumer declares what it can read, per unit, and resolves that against each
target's manifest. Both halves exist and the Rust one is
`nession-protocol`'s `select_version`:

```text
Consumer Requirements  ∩  Provider Manifest  →  the contract version to use
```

The Web's copy is `web/src/platform/protocol/` — `resolveContract`,
`addressedPayload`, and the per-connection `ProtocolDirectory` that
`product/agent` fills from `server.agent.list`. A capability declares its
requirements next to the wire strings it already owns
(`capabilities/git/GitPlugin.ts`), because the versions and the DTOs it reads
them with are the same fact written twice, and today only a comment keeps them
in step — `### Generate consumer types` is what removes the comment.

Four rules, each of which is a way this goes wrong quietly:

- **Per target, never per connection.** The Web reaches several agents through
  one server, and one agent's versions say nothing about another's. Resolving
  once and reusing it is the failure the design names outright.
- **Highest common version**, not the target's newest. A consumer speaking v1
  talking to a target offering v1 and v3 lands on v1.
- **Versions are not contiguous.** `[1, 3]` is a legitimate answer set.
- **Naming no version is refused only where it is ambiguous.** This used to read
  "naming no version is not a refusal": a caller that named nothing was relayed,
  because absence is not a claim about versions. The premise still holds and the
  conclusion was wrong — a claim is exactly what a caller *cannot* make when the
  target serves more than one generation of the unit, and relaying it hands the
  target a request whose version nobody checked. So the relay refuses an
  unversioned call **when the target serves more than one version of that unit**,
  and relays it when it serves exactly one, where the call has one possible
  meaning. Refusing on absence alone would refuse essentially all traffic:
  every `agent.file.*`, `agent.env.*` and `agent.session.*` call is unversioned,
  and every one of those units is in the target's manifest.

  A consumer that *knows* it shares no version with the target still refuses
  locally: sending nothing puts a v1-shaped payload in front of a v2-only
  target. The server's check is a second boundary against a stale manifest, not
  the first one.

A refusal names both sides, on the client exactly as on the server:
`` `agent-a` offers `git.status` at [v2], which this client cannot read ``.

### Generate consumer types

Rust contracts are the source of truth. Generated TS carries the DTOs, the
protocol id constants, the operation request/response map and manifest metadata.
Generated output is deterministic, committed, never hand-edited, and CI
regenerates and diffs it so drift fails the build.

**The same contracts project a second way**, for a consumer that validates a
message rather than imports a shape:

```bash
just protocol-schema > protocol-schema.json   # every protocol, one document
just protocol-schema agent.session.create     # one operation, and only the
                                              # definitions it references
```

JSON Schema (2020-12), from the same catalog the TypeScript comes from, so the
two cannot describe different contracts. A unit whose handler reads raw JSON
rather than a named type has `request: null` — the document says so instead of
inventing a shape it cannot vouch for.

Product Capability UI state stays hand-written — only real wire contracts are
generated. `capabilities/git/types.ts` is the shape that leaves behind: 238
lines of hand-copied shapes became alias declarations, and the plugins read
`WIRE`, `PROTOCOL` and `VERSION` out of the generated files instead of writing
the strings themselves.

**What replacing them found is the argument for doing it.** Thirteen type errors
appeared the moment the imports changed, one per place the copy had drifted from
the contract — `truncatedBytes` where the wire says `truncated_bytes` (so a
truncation notice had been rendering `NaN`), `reason` read off variants that do
not have it, a two-variant union flattened into one interface, and a field the
contract never had. None was visible by reading the mirror, because the mirror
defined what the code was written against. One of them is worth keeping in mind
when a test suite looks reassuring: a component test asserted the truncation
notice said "4.0 KB" and **passed**, because the test's mock and the component
agreed on a field name the agent never sends.

It runs as `just codegen` and reads:

```text
crates/nession-protocol-codegen/src/catalog.rs   which types are which contract
        ↓  ts-rs answers "what TypeScript shape is this Rust type?"
web/src/generated/protocol/git/status/v1.ts            a provider's unit
web/src/generated/protocol/claude-code/read/v1.ts      a provider's unit
web/src/generated/protocol/core/session-create/v1.ts   the kernel's
```

The directory is the id with the owner's prefix removed and dots as dashes —
one rule for both kinds. For a provider the prefix *is* the owner, so
`git.status` under `git` is `status`. The kernel's units are nobody's prefix:
`server.session.create` and `agent.session.create` are both the kernel's, and
truncating them to their last segment would put both in `create`, as it would
`agent.attach` and `server.session.attach` in `attach`. Two units writing one
file fails nothing — the second write wins and the Web imports a contract it did
not ask for — so `check_paths_are_unique` refuses it rather than letting the
last writer through.

**ts-rs owns the type translation; this repository owns everything else** — the
layout, the identity constants, the request/response aliases and which types a
contract is made of. A generator that also translated types would be a second,
worse ts-rs; one that let ts-rs own the layout would emit one file per type with
imports, which is not the layout above.

Four things about the output that are decisions rather than details:

- **One file per unit, self-contained.** No imports between generated files, so
  a reader answers "what does `git.status` look like?" by opening one file. The
  duplication that costs is generated, so it cannot drift — and it is *checked*,
  not assumed: the generator refuses to write a file that refers to a name it
  does not declare, using ts-rs's own dependency data.
- **`WIRES`, and `WIRE` only when there is one of them.** A contract carried by
  two transports has no single wire, and `session.create` is carried by three.
  Emitting a `WIRE` for it would mean picking one and dropping the rest
  silently; instead the multi-wire unit has no `WIRE` at all, so a caller that
  needs one is made to say which it means by a `tsc` error rather than by a
  string that compiles and is wrong.
- **There is no `index.ts`.** The first version had one and `tsc` refused it —
  every unit exports `PROTOCOL`, `WIRES` and `VERSION`, so a barrel is a wall of
  ambiguity errors. The fix is not to rename the constants: a barrel would let a
  consumer import a shape without saying which contract version it is, which is
  the thing this whole document is against. The version is in the import path.
- **`u64` is `number`, not ts-rs's default `bigint`.** Every integer here
  arrives through `JSON.parse` as a `number`, so `bigint` would describe a value
  the runtime never produces. The design requires the number range be explicit;
  this is where it is, in one `Config`.
- **The gate compares against a scratch directory**, not against the working
  tree. Regenerating in place and diffing with `git diff --exit-code` repairs
  the condition it is testing: the run after a failure would diff an already-
  regenerated tree, pass, and leave the committed files stale.

**A skippable `Option` needs both serde attributes, and that is not obvious.**
ts-rs makes a field optional in TypeScript only when `skip_serializing_if` **and**
`default` are both present. Serde needs only the first — measured: a missing
`Option` field deserializes to `None` with no `default` — so the two disagree
about twenty-four fields, and ts-rs's answer (`branch: string | null`) was wrong
twice: the wire omits it, and it is never null. The fix is not a codegen
annotation. It is adding `default`, which is the spelling the rest of these
contracts already used and is a **no-op on the wire** — `default` affects
deserialization only, and serde's `Option` behaviour is unchanged by writing it
down. So: `#[serde(default, skip_serializing_if = "Option::is_none")]` wherever
a field may be absent. `field?: T | null` is ts-rs's `Option` rendering and the
`| null` is loose — no such field ever serialises as null — but it rejects
nothing that is valid, which is the direction that matters.

Still unhandled, and it should land with the first consumer: a `#[serde(default)]`
field on a **non-`Option`** is emitted as required. `#[ts(optional)]` is refused
on anything but `Option`, so `AgentMetadata.image_tag`, `protocol_version`,
`preferred_mode` and the `Vec`s beside them are omittable on the wire and
required in the generated type. Nothing consumes these bindings yet, so nothing
is broken by it.

### Retire a contract

1. Mark the descriptor `Lifecycle::Deprecated`. It stays advertised: if it
   stopped being served at the moment you told consumers to migrate, their
   migration would start with an outage.
2. Move consumers. Watch the manifest to see which providers still offer it.
3. Mark it `Lifecycle::Retired`. It leaves every manifest and stops being
   served. **Keep the descriptor** — a retired id that disappears is an id that
   comes back meaning something else.

### Non-business envelope hints and deprecation metadata (`#5677`)

Lifecycle and migration guidance travel **outside** business `data` / `result` /
`structuredContent` payloads via canonical `snake_case` types in
`crates/nession-protocol/src/kernel/hints.rs`:

- `ProtocolHint` (`kind`, `code`, `subject`, optional `replacement`, `since`,
  optional `removal_version`, `action`, `message`, optional
  `security_exception`) rides additively as `hints: Vec<ProtocolHint>`
  (`#[serde(default, skip_serializing_if = "Vec::is_empty")]`) on
  `McpToolCallReply`.
- `DeprecationNotice` (`deprecated`, optional `replacement`, `since`,
  `removal_version`, `action`, `message`, optional `security_exception`) rides
  additively as `deprecation: Option<DeprecationNotice>`
  (`#[serde(default, skip_serializing_if = "Option::is_none")]`) on
  `ContractSupport` and `McpToolDescriptor`.
- Transport framing (`Message<T>` in `kernel/envelope.rs`) remains strictly
  pinned to its 4 fields (`msg_type`, `id`, `timestamp`, `payload`). No
  non-standard top-level JSON-RPC keys are introduced.

### Command-response framing and typed Server → Agent RPC (`#5885`)

`nession-agent` replies to Server-initiated commands on
`server.agent.command-response` (`SERVER_AGENT_COMMAND_RESPONSE_WIRE`) in two
distinct payload shapes:

- **`CoreFlat`** — core handlers invoked through `core_routes!` place business
  fields directly at the top level of `Message.payload` alongside `request_id`
  and `command`.
- **`ExtensionWrapped`** — handlers dispatched through `ExtensionRegistry`
  wrap the inner contract payload inside `ExtensionCommandResponse<T>`
  (`{ request_id, command, result }`). On handler error, `result` carries
  `ExtensionHandlerErrorPayload` (`{ error, available: false }`).

`crates/nession-protocol/src/kernel/command_response.rs` is the single
canonical owner of `ExtensionCommandResponse<T>`, `CommandResponseFraming`,
`CommandResponseError`, and the pure encode/decode helpers
(`extension_command_response_message`, `encode_extension_command_response`,
`encode_extension_error_result`, `encode_core_command_response`,
`core_command_response_message`, `decode_command_response`,
`decode_extension_command_response`, `decode_core_command_response`,
`unwrap_extension_command_response_value`, and
`unwrap_relayed_command_response`). Both `nession-agent`
(`src/connection/server_client.rs`) and `nession-server` consume this single
owner; duplicate wrapper definitions across crates are forbidden.

- **Structured vs string error distinction.** When unwrapping
  `ExtensionWrapped` responses, a top-level `success: false` or top-level
  string `error` maps to `CommandResponseError::AgentRefused`, and a JSON
  **string** `result.error` maps to `CommandResponseError::ExtensionError`.
  Structured contract error objects (such as `CodingAgentError` on
  `EnterResponseV2` / `SubmitResponseV2`) are preserved for typed contract
  decoding.
- **Typed Server → Agent RPC boundary.** New Server callers implement
  `AgentCommandSpec` (`crates/nession-server/src/server/agent_rpc.rs`) binding
  `const WIRE`, `const FRAMING`, `type Request`, and `type Response`, and call
  `ConnectionHandler::call_agent_typed<Spec>`. `scripts/protocol-gate.mjs`
  validates `AgentCommandSpec::WIRE` declarations under Rule 1 and counts them
  as callers under Rule 2.
- **Shared real-frame test encoders.** Server unit tests reuse
  `encode_extension_command_response` / `encode_core_command_response` instead
  of hand-crafting unwrapped contract mocks, and
  `crates/nession-workspace-tests/tests/integration/typed_agent_rpc.rs` covers
  non-mocked in-process Server + Agent loopback framing.
- **Ratcheting static Gate.** `server-typed-agent-rpc` (with deterministic
  mutation suite `server-typed-agent-rpc-selftest`) enforces the shrink-only
  baseline `gates/baselines/server-typed-agent-rpc-baseline.json` over
  production `crates/nession-server/src/` files. New raw
  `agent_command_with_timeout` call sites, count increases, and stale baseline
  entries all fail closed; migrate callers to `call_agent_typed<Spec>` and
  shrink the baseline with `node scripts/server-typed-agent-rpc.mjs --ratchet`.

### Canonical Coding Agent provider IDs (#5886)

`nession-protocol/src/contracts/coding_agent/provider_id.rs` owns the single
canonical Coding Agent provider identity type (`CodingAgentProviderId`,
`#5886`). Canonical runtime/wire IDs are `"claude"`, `"codex"`, and `"agy"`.
That module is also the sole production legacy-compatibility boundary accepting
persisted/v1 `"claude-code"` inputs (and CLI/process aliases such as
`"claude.exe"`, `"antigravity"`, and `"agy-cli"`):

- `CommandEnvelope.provider_id` is typed `CodingAgentProviderId` (deserializing
  both canonical `"claude"` and legacy `"claude-code"` via serde alias while
  always serializing canonically as `"claude"`). Its `ts-rs` projection stays
  `string` so shipped Web consumers require no wire-breaking churn.
- `WorkerProviderId` (`contracts/worker/v1.rs`) is a `#[repr(transparent)]`
  newtype projection over `CodingAgentProviderId` with zero competing enum:
  `as_str()` preserves Worker v1 wire/SQLite `"claude-code"` backward
  compatibility, while `canonical()` and `coding_agent_provider_id()` return
  canonical `"claude" | "codex" | "agy"`.
- `supported_provider_capabilities` (`contracts/timer/v1.rs`) delegates to
  `CodingAgentProviderId::parse_legacy_compat_exact` and returns canonical IDs.
- Non-routing identifiers (`nession-claude-code` crate name, `claude-code.*`
  Protocol Unit IDs, `CLAUDE_SKILL_OWNER`, CLI binary name) and scoped
  config/skill enums (`McpAdapterId`, `SkillAdapterId`) remain distinct.

## Where the rules are enforced

| Rule | Enforced by |
|---|---|
| Kernel depends on no unit | `crates/nession-protocol/Cargo.toml` |
| A core contract cannot reach a concrete provider either | the same file — `contracts/` sits inside that crate, so the rule covers it without a second mechanism |
| Ids are canonical | `ProtocolId::new`, `#[serde(try_from)]` on the way in too |
| One contract per version; one version per wire type | `ProtocolDescriptor::validate` |
| Manifest lists only what was composed | `ProtocolManifest::from_descriptors` |
| Retired units are not advertised | the same function |
| Highest common version, not newest | `select_version` |
| Compatibility is never read from a software version | the resolver takes no version; pinned by a test |
| A unit with no common version does not kill the connection | `ProtocolError::is_unit_scoped` |
| Two providers cannot claim one wire type or one protocol | `ExtensionRegistry::new` → `RegistryError`, naming both claimants |
| An extension that declares nothing is a composition mistake | the same function |
| What is routed is what is advertised | the routes are *derived* from the descriptors — there is no second list |
| The same holds for the agent's core units | `core_routes!` (`crates/nession-agent/src/protocol/mod.rs`) — one invocation emits `core_descriptors()` **and** `dispatch_core()` |
| One wire type, one claimant, across both halves | `ExtensionRegistry::new` — `DuplicateCoreWireType` names both, whichever side lost |
| One *version* of a unit per declaration | `ProtocolDescriptor::validate` — a second contract at one version is ambiguous, so it is refused rather than resolved by iteration order |
| Two versions of one unit share its one wire | the same `validate`, which no longer refuses it — the wire locates the unit and the version selects the generation, so a second wire would be a second identity |
| One wire cannot locate two units | `ProtocolManifest::validate_wires` — refused at composition, because `unit_for_wire` scans and a dispatch table takes the first arm, so a shared wire is a wrong answer presented as a right one |
| A router selects by version, not only by wire | the route tables match `(wire, version)`; `serve`-side `named_contract_version` resolves an absent version to v1 |
| A named version the target does not serve is refused | `ExtensionRegistry::check_named_version` on the agent, the relay on the server — the same words on both, because two boundaries disagreeing about "unsupported" is how a negotiation is bypassed |
| A contract version cannot be overwritten in the schema document | `schema::entry_key` — `protocols` is keyed `<id>@v<N>`, because a JSON object cannot raise on a duplicate key and `Map::insert` would have replaced silently |
| Completeness is compared per version, not per id | `nession-protocol-codegen`'s `declared()` is keyed `(id, version)` — an id-keyed map would agree with itself while the catalog and the providers disagreed |
| A core unit the agent does not serve is not advertised | the same invocation — `CORE_WIRES` and `core_descriptors()` are the same list |
| The same holds for the Server's units | `server_routes!` (`crates/nession-server/src/protocol/mod.rs`) — one invocation, and `every_unit_the_server_dispatches_is_in_its_manifest` says so |
| A client can ask the Server what it serves | `server.info` → `ServerInfoResponse.protocol_manifest` |
| A router can name a protocol without knowing any provider | `ContractSupport.wire` — the projection is declared by the provider, not derived by the router |
| A target is never asked for a wire type it does not carry | the Server's extension relay, gated on the target's manifest |
| A peer with no manifest does not connect | `handle_agent_register` — `protocol_manifest` is required, and its absence is a rejection |
| A straggler is refused per call, not disconnected | the same gate as any other unsupported unit — `contract_not_supported` |
| A consumer resolves per target, not per connection | `ProtocolDirectory` is keyed by agent id and replaced wholesale by each agent-list snapshot |
| A consumer never sends a version it cannot read | `addressedPayload` refuses locally — it has no unversioned branch at all, so a consumer with nothing to resolve has nothing to send |
| A target the directory has not heard from is not relayed to | `ProtocolDirectory.targetProtocols` — `unknown` is its own answer, and `addressedPayload` refuses it rather than treating "not fetched yet" as "advertises nothing" |
| An unversioned call is refused where it is ambiguous | the relay, when the target serves more than one version of that unit — one version has one possible meaning, so it still relays |
| Every path that learns an agent list publishes it | `AgentsPlugin.listAgents` and the `server.agents.changed` push, both calling one `publishProtocols` |
| A manifest does not outlive the physical socket it was learned on | `WebSocketService` invalidates `ProtocolDirectory` at every generation boundary (loss, teardown, replacement open); `AgentsPlugin` refuses a list response that settles on a later generation, so a delayed G1 reply cannot repopulate G2 (#3990) |
| The agent list carries the same fields on every path | `server/agent_view.rs` — one builder, because the two hand-built ones had already drifted |
| Generated bindings are what the contracts say | `just check-codegen` (`scripts/check-codegen-drift.sh`) — regenerate into a scratch directory, diff |
| Every advertised contract has generated bindings | `nession-protocol-codegen`'s `every_advertised_contract_is_in_the_catalog`, against all four runtimes' own declarations — the agent's `served_descriptors`, the server's `server_manifest`, and the two providers' `descriptors()` |
| Two units cannot generate to one file | the same crate's `check_paths_are_unique`, run by the generator |
| A generated file refers to nothing it does not declare | the same crate's `check_self_contained`, run by the generator *and* as a test |
| The wire a *call site* names is one some runtime carries, in the direction that call site is on | `just check-protocol` (`scripts/protocol-gate.mjs`) — rule 1, over senders and subscribers alike |
| Every advertised protocol has a caller | the same gate — rule 2 |
| `server.agent.command-response` extension framing has one owner and no new untyped Server RPC calls enter | `crates/nession-protocol/src/kernel/command_response.rs`, `ConnectionHandler::call_agent_typed<Spec>`, and `server-typed-agent-rpc` (+ `server-typed-agent-rpc-selftest`) against `gates/baselines/server-typed-agent-rpc-baseline.json` |
| A notification's first segment names the runtime that emits it | the same gate — rule 4, over the declared wires no generated binding carries |
| Every control wire has a branch in every runtime | the same gate — rule 5, over the same set filtered by the `control.` prefix |
| The gate still catches each of those | `just protocol-check-selftest` — each rule injected into a fixture tree, **with a negative case**, and the run must fail with that rule named |
| Cross-binary handshake invariants hold across Chrome extension/bridge, CLI, and MCP | `cross-boundary-handshake-contract` (`scripts/cross-boundary-handshake-gate.mjs` + `cross-boundary-handshake-contract-selftest`, `#5887`) — single-source versions (no `0.1.0` placeholder), synchronized protocol constants, fail-closed mismatch handling, and capability-gated optional push frames |
| Every Server-owned protocol domain and extension owner has an explicit MCP exposure decision | `domain-mcp-exposure-contract` (`scripts/domain-mcp-exposure-gate.mjs` + `domain-mcp-exposure-contract-selftest`, `#5887`) against `crates/nession-mcp/catalog/domain-mcp-exposure.v1.json` |
| Coding Agent provider IDs converge on one canonical owner without hardcoded `"claude-code"` routing literals or competing enums | `provider-id-canonical` (`scripts/check-provider-id-canonical.mjs` + `provider-id-canonical-selftest`) — enforces `CodingAgentProviderId` ownership across governed production crates while allowing non-routing crate/unit/owner identifiers and compatibility fixtures (#5886) |

### Cross-boundary handshake and capability negotiation (`#5887`)

Independently packaged clients (Chrome extension JS, `nession-chrome-bridge`,
CLI, and MCP) are governed by the `cross-boundary-handshake-contract` Gate
(`scripts/cross-boundary-handshake-gate.mjs`) and its deterministic selftest
(`cross-boundary-handshake-contract-selftest`):

- **Single-source versions and constants:** release versions derive from
  `Cargo.toml` / `web/package.json` with zero `0.1.0` placeholders, and
  `BRIDGE_PROTOCOL_VERSION` and MCP `SUPPORTED_PROTOCOL_VERSIONS` stay aligned
  across their owning binaries and canonical catalog.
- **Fail-closed mismatch handling:** version or protocol incompatibility reports
  `upgrade_required` (Chrome Rust `readiness()` and extension
  `evaluateCompatibility()`), refuses mismatched CLI/Agent releases, or fails
  with `tool_contract_incompatible` (remote MCP negotiation) — never silent
  `ready`.
- **Capability-gated optional push frames:** legacy clients that omit explicit
  capability advertisement (`supports_extension_reload: true`) never receive
  `reload_extension` push frames, and legacy `2025-03-26` MCP peers never receive
  modern Skills/Resources capabilities.

### The one thing two lists cannot see (the gate)

Everything above is about the contracts and the runtimes agreeing with each
other. None of it can see a **call site**.

`agent.env.resource` had a sender and no receiver for long enough that the
symptom was diagnosed as something else entirely: the Server's forced env write
asked the agent to re-source through a wire no agent has ever answered, so every
forced write reported a re-source failure and the running session kept its old
values (#913). Nothing failed. Nothing was refused. The reply simply never came,
because an unrecognised wire is ignored rather than rejected.

The route tables and the catalog cannot catch that — both are correct. What is
wrong is a string in a caller. So `just check-protocol` reads the call sites, in
both directions:

- **Every wire a call site names is one a runtime carries, in the direction that
  call site is on.** A sender — `send`, `request` — names a wire something must
  *answer*; a subscriber — `subscribe` — names one something must *send*. The
  listening half was read by nothing at all until #949, which is the same
  silence from the other end: a handler that never fires is indistinguishable
  from a push that never came. A name that is not a valid `ProtocolId` is
  reported as malformed; a name that is valid but advertised nowhere is reported
  as one no runtime carries. Kept apart because the fixes differ: one is a
  spelling, the other is a wire that does not exist.
- **Every advertised protocol has a caller.** A unit nothing calls is a protocol
  this workspace maintains and cannot use.

The advertised set is not a list the gate keeps. It is read from the generated
bindings (which `just check-codegen` holds equal to the contracts) and from the
`pub const` declarations that stand for the wires no contract carries — the
notifications, which no route table can describe because nothing answers them,
and the control wires, which no manifest may describe because every peer handles
them.

It used to be read from a third source as well: `<wire>.response` for every
wire, which the gate derived itself because that was the spelling every reply
carried. One wire per operation removed it — see *One wire per operation* above
— so the gate no longer derives anything, and a call site still naming the
suffix is reported like any other name nothing answers.

A name is **resolved**, not required to be a literal. `msg_types::CONTROL_HEARTBEAT`
and an imported `WIRE as BRANCHES_WIRE` are both *better* than a literal — they
cannot drift from the contract — so a gate demanding literals would be asking
for the worse style. What gets reported is a name that resolves to nothing,
which is where a misspelling hides.

Resolution has one exception, and it is `subscribe`'s. That name is also what
every in-process observer in the tree is spelled as — `store.subscribe(listener)`,
`rt.subscribe(changes)`, and the socket layer's own `router.subscribe(type, …)`
forwarder — and no shape tells a wire subscription from a store subscription. So
a `subscribe` argument is read only when it is a dotted literal; measured with
that restriction removed, seven correct call sites were reported. The cost is
that the four subscriptions written as an imported binding
(`connection.subscribe(SESSION_LIST_WIRE, …)`) go unread, and that is deliberate
rather than the gap it resembles: the binding *is* the contract's own output, so
it resolves to its unit's `PROTOCOL`, which is advertised by construction.
Resolving it could never produce a finding.

Two escape hatches, and both are printed on every run so an exemption cannot
spread unnoticed: `// not-protocol: <reason>` on a line, and
`// not-protocol-file: <reason>` in a file's header, for a file whose subject is
the transport and whose wires are deliberately arbitrary. An excused site is
still counted as a caller — it is excused from being checked, not from
existing, which is a distinction the gate first got wrong.

`just protocol-check-selftest` injects each rule into a fixture tree and
requires the gate to fail with that rule named. A gate that has quietly stopped
matching reports success, and success looks exactly like nothing being wrong.
Every rule carries a **negative case** beside its positive one, because a rule
whose conforming shape is untested regresses into a false-alarm machine — and a
false alarm teaches people to write exemptions, after which the rule catches
nothing at all. #949 is the case in point: the first attempt at reading
subscriptions had only the positive case, and it reported three legitimate push
subscriptions as violations.

### Why the manifest carries the wire projection

The Server relays `git.status` without knowing what `git` is. To gate that relay
it must answer "does this peer carry this message?", and the answer has to come
from the peer rather than from a transform the router applies to a string: a
transform is a rule the router would have to know, and knowing it would mean
knowing the provider. So the mapping is **declared** by the provider that owns
it and travels in the manifest.

Since `#912` the wire and the id are the same string for every unit in the tree,
so a derivational shortcut would happen to give the right answer today. It would
still be the wrong shape — the projection belongs to the contract, and a router
that computed it would be re-deriving a decision it does not own. The field is
what makes a transport rename the provider's business rather than the router's.

A manifest whose `wire` is absent — a peer predating the field — answers *no* to
every wire query. That is the safe direction: **has not said** is not **said
yes**, and the relay gate is skipped entirely for such a peer rather than
refusing on its silence.

### Where a target's support is served

`server.agent.list` carries each agent's manifest as `protocols`, `null` for a
peer the server holds no manifest for. It is served from the list rather than a
query of its own because that is already the discover-agents call — a consumer
resolving per target gets every manifest without a second round trip per agent.
The CLI's `agents list` reads the same field and prints `no manifest` rather
than `0 units` for such a peer, because those two resolve differently.

### What "derived" buys over "checked"

The design lists *provider advertises no handler* and *handler exists but not
advertised* as startup failures. Both are failures only while the advertised set
and the routed set are two lists. `ExtensionRegistry` builds its routing table
**from** the descriptors, so the two sets are one set and neither state is
constructible. That is a stronger guarantee than detecting either after the
fact — and it is why `AgentExtension` declares descriptors rather than the
`message_types()` it used to, which nothing tied to the provider's own dispatch.

The core units reached the same place by a different route. They have no object
to ask: the handlers are methods on `ServerClient`, reached by a `match` on the
wire type, and a `match` cannot be read to produce the set it handles. The
answer is `core_routes!`, one invocation that emits **both** the descriptor list
and the dispatcher:

```text
core_routes!(agent, msg, responses;
    "session.create" => "server.session.create" => { …the handler… }
    …
);
        ├── core_descriptors()   → the manifest
        └── dispatch_core()      → the message loop
```

The routing half is additionally exported as `CORE_WIRES`, a constant the
message loop tests before dispatching, so the notification match beside it keeps
handling only notifications. All three come from the one invocation, so a unit
cannot be advertised without a handler or handled without being advertised —
the same guarantee as the extensions, arrived at without a registry of boxed
futures and without disturbing what the handlers can reach.

Two things this deliberately does **not** do. The bodies are the arms that used
to sit in `handle_server_message`, moved verbatim: a table of function pointers
would have boxed every future for no gain in guarantee. And a wire type claimed
by both halves is refused at composition rather than resolved by whichever
dispatch runs first — `ExtensionRegistry::new` names the extension and the core
unit, because the loser of that collision would be advertised and never
reached.

## The three questions Phase 6 had to answer

Written down as open before the work started, because a guess would have been a
decision nobody recorded. Answered here, with what answered them — two of the
three turned out to be answerable by the code rather than by preference.

### Which direction does a manifest describe?

**Served only.** A manifest lists what the peer *answers*.

The manifest exists to answer one question — "may I send this peer this
message?" — and that question is about the receiver, never the sender. A peer
that sends `agent.register` is not thereby callable at `agent.register`; the one
that answers it is the server. Reading 2 (a direction field on
`ContractSupport`) and reading 3 (a set of units rather than of roles) would
both model something true and nothing asks for it: the relay gate needs the wire
projection, which `ContractSupport.wire` already carries.

The implementation made this concrete rather than a matter of taste.
`core_routes!` covers exactly the arms where the agent **answers** a server-sent
command. The arms it left behind are messages the agent does not answer — the server's
acceptance of `server.agent.register`, and the three control wires — and
advertising them would claim an offer that does not exist. `server.agent.register`
is a unit all the same: the **server** serves it, and its own route table has the
arm. The agent only reads the acceptance, under
the wire name it sent, which is one wire per operation working as intended. So
the agent's slice of Phase 6 is the units the agent serves, and the other three
units the phase names are served by the **server** — which composes a manifest of
its own, so all four are declared, two of them on each side:

| Phase 6 unit | Served by | Declared in |
|---|---|---|
| `session.create` | the agent for the server (`agent.session.create`) and the server for a browser (`server.session.create`) — two units, since `#912` gave each side the id its own handler earns | both manifests |
| `session.attach` | the **server** (`server.session.attach`) | the server's |
| `agent.register` | the **server** (`server.agent.register`) | the server's |
| `agent.heartbeat` | the **server** — as `control.heartbeat` it is no longer a unit, and no manifest carries it | — |

### Where does a core unit's descriptor live?

**The contract in `nession-protocol/src/contracts/`; the descriptor with the
implementer** — for the agent, `crates/nession-agent/src/protocol/mod.rs`.

The collision above is real, but only while "the contract" and "the declaration"
are treated as one artifact. They answer different questions. The contract asks
*what shape is this message*, and Nession owns it, because a router must be able
to read it without having heard of any agent. The descriptor asks *what does
this runtime offer, and what does it answer to*, and only the implementer knows
the wire string its own dispatch is keyed on — as `session.capture_preview`
shows, where the id and the wire are not derivable from each other.

That is also why the two rules agree rather than fight. "The crate that
implements a contract owns its declaration" is about the declaration; "no
concrete provider inside `nession-protocol`" is about the contract. A core unit
is an extension whose two halves live in different crates, and this is where a
version bump is written: the contract in `contracts/<family>/v2.rs`, adopted by
the descriptor the implementer composes. Today every core unit is one version on
one wire type — `v1_descriptor` says so and exists so that eleven units do not
each restate it — and a unit that needs a second version states it itself
rather than going through that helper.

### How does a core unit stay derived rather than listed?

**One macro invocation emits both halves**, so the guarantee holds without a
registry of boxed futures. Described under *What "derived" buys over "checked"*
above; the point here is only that option 1's guarantee was reachable without
option 1's blast radius, and that neither a behavioural test nor "do not
advertise core units yet" was needed.

### The Server is a provider too

For most of `#678`'s life it was not, in the only sense that mattered: it served
`agent.register`, `session.attach`, `env.*`, `commands.*` and the rest, and
declared none of them. Its dispatch was a `match` in `server/handler.rs`, and a
`match` cannot be read to produce the set it handles — the same problem the
agent's core units had, and the same answer.

`crates/nession-server/src/protocol/mod.rs` carries `server_routes!`, one
invocation emitting `server_descriptors()`, `SERVER_WIRES` and
`dispatch_server()`. Deliberately the same shape as the agent's `core_routes!`:
two mechanisms for one rule would be a second thing to keep in step, and the
hygiene workaround is identical — `self` cannot be captured by a `$body`, so the
dispatcher is a free function taking the handler and the bodies say `handler`
where they said `self`.

One difference is worth knowing, because it is not cosmetic. The agent's
dispatcher matches on `$msg.msg_type.as_str()`; this one clones the wire type
first. The agent's handlers *borrow* the message, so a borrow held across the
match is fine — these take it **by value**, and a borrow in the scrutinee would
conflict with every arm that moves it.

The ids are the **operations**, not the wire types, which is what lets one
contract have a provider on each side: `session.create` is served by this server
for a browser and by the agent for this server, both declare the same id, and
each declares its own wire projection in `ContractSupport.wire`. That is the
model working rather than a coincidence — a browser asking for a session and a
server asking for one are the same operation seen from two sides.

**Where it is read.** `server.info` carries it as `protocol_manifest` —
one field on the call a client already makes to ask what this server is, rather
than a message of its own. The Web already calls it (`platform/server/`), and
`ServerInfoResponse.protocol_manifest` is the contract.

### The agent answers on two sockets

An agent serves its own units over two transports — the connection it opens to
the central server, and the WebSocket it listens on for a browser to reach it
directly — and until now only the first was declared. `server/websocket.rs`
dispatched a second, larger `match` that no manifest described.

`p2p_routes!` is the second invocation, deliberately the same shape as
`core_routes!` and for the same reason: a `match` cannot be read to produce the
set it handles, so a hand-written list of peer-to-peer wires would be a second
list free to drift from the arms it claims to describe. Thirty-five payload
types moved into `contracts/` with it, including `FileEntry` and `FileData` —
the agent's filesystem model *was* the wire shape, exactly as `SessionInfo`
was — and four responses that were `json!({ … })` at the handler are now named
types. No `json!` remains on that path.

**One provider, so one list.** `main` unions `core_descriptors()` with
`p2p_descriptors()` and composes one registry from the result, because it is one
agent offering one set of units over two wires. `agent.session.create` is the
clearest case: the agent answers it on the connection it opens to the server and
on the socket a browser reaches it by, and it is one unit with one wire on both.
The manifest's `ProtocolManifest::from_descriptors` already unions wire sets by
id, so the union is what states that rather than a coincidence of ordering.

What it is *not* is `server.session.create`, which is a different unit. A browser
asking the Server to create a session and the Server asking the Agent to are
different protocols answering different questions — that distinction is
`protocol-identity.md`'s subject, and `#912` is where the tree came to agree
with it.

External MCP clients use `nession_session_create` to reach `server.session.create`.
The Server admits the declared scope and attempt before it asks the Agent to
materialize a Session. The shared Agent unit remains the runtime primitive.
See [MCP Session creation](mcp.md#project-context-session-access-3910) for
retry and readback semantics.

**One unit can share a wire name across transports.** `agent.session.capture-preview`
arrives from both halves — the server sends it to the agent, and a browser
connecting directly sends it too — and that is one unit, so both dispatchers
serving it is not a conflict. The registry's core-against-core check exists so
that two *units* cannot claim one wire, which would leave one of them advertised
and never dispatched; it compares units rather than wire types alone, because
the same unit arriving twice is both dispatchers serving it. The two payloads
differ only by the server's `request_id` correlation — framing, not contract
semantics.

**What remains here.** The server's own `json!` payloads, which are a larger and
separate ledger (276 uses in `server/handler.rs`). `#884` is no longer on it:
the five wires the kernel declared under two unit ids, one of them carrying two
payload shapes, were resolved by `#912` — every unit now has one id and one
wire, and the shape difference is gone with the duplicate unit.

**And what no longer does.** This section used to say that `contracts/` did not
feed the TypeScript codegen at all, so an advertised contract need not have
generated bindings — the codegen's coverage was not the guarantee it read as.
That was true until `#876` and is not any more: the catalog now carries the
kernel's units beside the providers', and
`every_advertised_contract_is_in_the_catalog` checks it against **all four
runtimes** — the agent's `served_descriptors`, the server's `server_manifest`,
and the two extension providers — instead of the two it used to compare. Both
runtimes are `dev`-dependencies of the generator, which is why nothing that ships
links it.

An advertised contract having bindings is now a checked property. Filing the
check as a test rather than a comment is the reason it stayed true.

### What is still not versioned

- **The global `protocol_version`.** Gone. It rode in `agent.register` and no
  consumer ever read it — not the server, the CLI, the Web, or the database —
  so it was the *shape* of a compatibility statement rather than one, and
  leaving it there was an invitation for the next reader to branch on it. What
  replaced it is the per-unit resolution above.

## Where a protocol's identity comes from

`#678` gave Protocol Units an `id` and left the naming to convention. What the
convention turned out to be — the sender — could not express which of two
handlers is answering, so five wires in this tree carried one name and two
different handlers (`#884`). The rule that replaced it, what it changed, and the
one boundary it has are in [`protocol-identity.md`](protocol-identity.md).

## The routing pipeline, as it actually runs

`handle_relayed_message` (`crates/nession-server/src/server/handler.rs`) is where
a browser's request reaches an agent, and it is the place a reader is most
likely to have been told the wrong thing. What it does, in order:

1. **Is this connection authenticated?** Checked *before the payload is read*,
   deliberately — everything below answers differently depending on the named
   agent, and an unauthenticated caller must not be able to tell a target that
   does not exist from one that exists but cannot carry the wire. Both are
   `contract_not_supported`, with different text. This step was missing until
   `#877`; the comment above it says so.
2. **Did the request name an agent?** No `agent_id` is `missing agent_id`.
3. **Does the target say it can carry this wire?** The target's advertised
   manifest is consulted. A target with **no** manifest is refused rather than
   relayed — registration already turns away an agent that advertises nothing,
   so reaching here means a straggler, and relaying to it would be guessing at a
   shape nobody declared. The refusal is *unit-scoped*: it answers the one
   request and leaves the connection alone.
4. **Relay.**

### There is no authorization step, and that is deliberate

There is no `authorize(principal, target, protocol)` relation in this pipeline,
and no `principal` at all — the Server's model is single-principal. `#879` asked
for that relation and is closed; the honest record is that its requirement was
**superseded rather than implemented**, because the product does not have
multiple principals to distinguish and the pipeline's job today is
authentication, not per-principal authorization.

Stated here rather than left implied, because the opposite was previously
implied: a reader looking for a `authorize` step that the docs described as
required would find nothing in the source and no statement about why. A
single-principal allow-all is a decision, and a decision that is not written
down reads as an omission.

When principals do exist, this is the seam: step 1 becomes "who is this", and the
relation belongs between steps 3 and 4, where the target and the unit are both
already resolved.

## The WebSocket frame vocabulary

`#3439` made Axum the HTTP/WebSocket upgrade owner; `#3548` separates the frame
vocabulary from both transports. `nession_runtime::frame::WsFrame` —
`Text`/`Binary`/`Ping`/`Pong`/`Close` — is what the Server's and Agent's inbound
dispatch, handler actions, registries/brokers and bounded outbound queues
(`nession_runtime::outbound::QueuedFrame`) consume and produce.

Conversion belongs to an adapter edge, never to a second vocabulary:

- `nession_runtime::ingress::AxumWebSocket` converts Axum frames at the
  connection the listener hands to the runtime;
- the Server's Relay and the Agent's central Server connector dial with
  `tokio-tungstenite` and convert through `WsFrame::from_tungstenite` /
  `WsFrame::into_tungstenite` (the Relay wraps its Agent halves in
  `AgentRead`/`AgentWrite`), so forwarding, classification and queue policy stay
  transport-neutral. Those private client adapters are allowed to keep the
  dependency;
- `WsFrame` is a **frame** type, not a Protocol Unit. `ProtocolMessage`, the
  control contracts, routing, authentication, close policy and the bounded
  queues keep their existing owners, and Axum remains the only WebSocket
  upgrade owner.

The runtime that carries these frames — the one reader/writer, the Control /
Request / Stream dispatch domains, admission and outbound classes, and
connection settlement — is owned by
[`websocket-runtime.md`](websocket-runtime.md). This section remains the
transport/frame-vocabulary owner; that document does not redefine a protocol
concept.

The vocabulary preserves the semantics the product depends on: a Ping is
answered with the same payload, Binary and Pong are ignored rather than fatal,
Close is a close, `to_text` classifies exactly the frames the previous
transport's classifier did, and the outbound byte charge is unchanged (a close
frame charges its reason, as before). `#3548`'s native Cases assert those
behaviors through real plain and TLS sockets and through the P2P/Relay stall,
order and reconnect paths.

## Endpoint-owned tokens

The Agent's peer-to-peer socket is a **second door** into the Agent process, and
it is not only the terminal data plane: it dispatches session management
(`agent.session.*`) and the file sandbox (`agent.file.*`) too. Until `#1013` the
Server minted a token for it and the Agent validated nothing, so anything that
could reach the Agent's port had unauthenticated session and file management.

`#3440` replaces the minted-credential model with **one durable token per
owning endpoint**:

| Endpoint | Token | Used by |
|---|---|---|
| Server | `auth_token` (Server Token) | Web/CLI/App → Server; Agent → Server control connection; Server-hosted MCP and image HTTP |
| Agent | `agent_token` (Agent Token) | every inbound Agent connection (direct P2P, Relay, embedded MCP) |

The two secrets are not interchangeable. The Server Token never authenticates
to an Agent, and an Agent Token never authenticates to the Server or to another
Agent.

### The Agent provisions, the Server caches, attach hands off

The Agent resolves its token at startup: an explicit `agent_token` in its
config is the operator override; otherwise a cryptographically random value is
generated once and persisted beside the config file with mode 0600, and reused
across restarts. An unreadable or malformed persisted value fails the start
rather than triggering a new secret. Rotation is a restart with a new value;
existing sockets end with the process, so no live connection is re-authorized
under an old token.

The Agent sends the token on its authenticated `server.agent.register` frame.
The Server accepts it only after validating the control connection and the
registration identity, and stores it **in memory** on the authoritative Agent
record. The registration guard fences this write: a stale registration cannot
overwrite a newer token, and re-registration under the current generation
replaces it atomically. The value is never persisted, never serialized into an
Agent view or list, and `Debug` renders it `<redacted>`.

`server.session.attach` returns the resolved target Agent's token —
**only** for the Session/Agent that authenticated client asked for, only in P2P
mode (Relay omits it because the Server dials), and only while the Agent is
online and has synchronized a token. Missing token state is a structured
refusal naming the Agent and the repair, not a credential that can never work.
General discovery/list APIs never carry a token.

### Authentication is the first protocol frame

A WebSocket upgrade grants no authority. The browser cannot set an
`Authorization` header on `new WebSocket()`, so the socket authenticates with
`client.auth { auth_token: <Agent Token>, client_id }` as its first business
frame:

| Question | Where |
|---|---|
| Is this connection authenticated? | `Frame::route` on the reader task, before any lane |
| May this wire run? | the same gate: only `client.auth` before authentication |

An empty or wrong token, a repeated `client.auth` after success, or any business
frame before authentication is refused without granting authority: the refusal
is answered on the connection's own wire, and the socket stays unauthenticated
until it authenticates or the fixed deadline closes it. A socket that never
authenticates is closed after that deadline, so an admitted but silent peer
cannot hold a connection indefinitely. The immutable `AuthContext` is
established once; later frames never re-derive it and a second authentication
cannot rewrite it.

This replaces the previous per-attach scoped credential: there is one static
Agent Token, and it covers the Agent's trusted surface. That is the explicit
0.x tradeoff recorded in `#3440`: a client that receives Agent A's key can use
other capabilities and Sessions on Agent A until that key rotates. It is **not**
per-Session or per-User authorization. Sensitive operations still obey the
active Session/control lease, stream identity and operation preconditions.

### Effective exposure and browser Origin policy

The Server validates the effective configuration before any socket binds, at
one owner (`ServerConfig::validate`) that both the standalone binary and
`nession server start` reach:

- A loopback `listen_address` keeps the documented no-auth mode: an empty
  `auth_token` starts a local Server that accepts unauthenticated clients.
- Any other listener with an empty `auth_token` is refused at startup unless
  `allow_insecure_remote = true` is set explicitly. The opt-in is named unsafe
  because it publishes an unauthenticated control plane; a configured
  `auth_token` needs no opt-in.
- An IP literal is classified by address family: `127.0.0.0/8`, `::1` and
  IPv4-mapped loopback addresses are local, while wildcards (`0.0.0.0`, `::`)
  and every other literal are remote. A hostname is remote unless it is the
  reserved name `localhost`: a name may resolve anywhere, so its spelling is
  not proof of a loopback interface.

A WebSocket upgrade grants no authority. The HTTP upgrade boundary applies a
browser-Origin policy to `/ws` and to the compatibility fallback:

- A request without `Origin` is a non-browser client (CLI, Agent, native
  transport) and passes.
- A request carrying `Origin` is a browser page and must match an entry in the
  Server's `allowed_origins` exactly — RFC 6454 `scheme://host[:port]`, or the
  literal `null` — otherwise the upgrade is refused with `403` before it is
  answered. Reachability, including through a loopback listener, is not
  evidence of trust, and an approved Origin is never a credential: `server.auth`
  still verifies the Server Token.
- The empty default refuses every present browser Origin. The local profile
  generated by `nession config server init` names the Vite dev (`:13000`) and
  preview (`:4173`) origins; a deployment names the Web origin it actually
  serves.

A nonempty Server Token is verified by the same constant-time `TokenVerifier`
as the other endpoint-owned secrets. The refusal answer and the rejection log
name neither the presented nor the configured value.

### Reconnect, rejection and rotation

A reconnect presents the cached token; there is no lease to renew and no issuer
to wait for. While the Server is down, a client that still holds a valid Agent
Token can reconnect its Session directly and keeps its stream cursor, controller
lease and connection generation. An explicit Agent rejection is the shared auth
answer with `status: failed`, not a transport error: the runtime clears the
cached token, refetches once through an authenticated attach when the Server is
available and rebuilds the transport with the current value. If the Server has
not yet observed the Agent's rotation, that one refetch can still return the
previous value, and the Session's recovery degrades to the Server Relay instead
of retrying indefinitely. Logout, Agent change and runtime disposal discard the
cached token; it is memory-only, never browser storage, a URL, a log or an
error message.

### The Relay target is Server-owned

An authenticated browser may express a Relay **preference**, not an endpoint.
`server.session.relay.begin` carries an optional `relay_url`, and until `#2652`
the Server treated it as authoritative: it dialled whatever host, port and path
the browser named, making the relay dial a WebSocket-handshake SSRF primitive.
The endpoint set belongs to the Agent: a manual `relay_url` must resolve to one
of the addresses that Agent registered (or its Server-owned legacy address)
under the WHATWG URL parser; scheme, host, port and path must match, and the
Server dials the **registered** spelling rather than the browser's bytes.
Candidates carrying userinfo, a query or a fragment are refused outright.

The Server dials the Agent with the **Agent Token**, presented as the first
`client.auth` frame on the relay's own socket; the token is never appended to a
candidate URL. The detach path opens a second socket and authenticates it the
same way before sending `agent.detach` — there is no unauthenticated second
dial. Relay diagnostics state a sanitized endpoint (scheme, host, port, path)
and a bounded failure category, never the raw URL or the token.

### Admission is bounded before authentication

The listener still owns a separate pre-authentication budget
([`P2pHandshakePolicy`](../../crates/nession-agent/src/server/websocket.rs)):
how many accepted sockets may be mid-request at once and how long a request may
take. The accept loop takes a slot before spawning anything and closes the
socket when the budget is exhausted. The slot is released when the HTTP upgrade
is answered; the protocol-level authentication deadline then bounds the
unauthenticated `client.auth` window. This remains the `#2653` admission
boundary, distinct from the `#961` per-connection execution bound.

## Server connection lifecycle

A physical Server WebSocket has exactly one teardown owner: `handle_ws_stream`
in `crates/nession-server/src/server/websocket.rs`. The read loop's outcome is
captured, and the teardown runs **after** it for every way the loop ends — a
normal close, a transport read error, an undecodable frame, a handler failure
and a failed Relay. An error path that returned through `?` would skip the rest
of this sequence; `#3547` made the sequencing explicit and its native runtime
Cases assert it.

The teardown settles, in order:

1. **In-flight work** — both execution lanes are shut down within the terminal
   stall grace. An abandoned reply task would otherwise hold a sender and keep
   the writer alive.
2. **The Agent's control channel** — released through the
   **generation-fenced** broker release, and the cached Agent Token is cleared
   only when this connection was actually the owner. A superseded connection
   releases nothing, so a reconnect's newer generation — and the token its
   registration vouched for — survives the old socket's exit (`#960`,
   `#3440`).
3. **The client attachment** — a relay-mode client is removed from the client
   registry.
4. **The writer** — the handler's sender clone is dropped, the writer task is
   awaited within the terminal stall grace, and aborted if it is still parked.
   The task is held by a Drop-abort guard, so a cancelled or panicking
   connection future cannot leave the writer — or the socket's write half —
   alive. The close reason is a bounded, credential-free classification
   (`peer-closed`, `malformed-frame`, `relay-error`, …) logged for correlation
   with the client's own close event (`#3358`).

Session lifetime is not connection lifetime. A browser WebSocket ending —
normally or through any of the error exits above — retires that physical
attachment only; it does not kill the tmux Session the Agent owns.

### Upgraded sockets have their own admission bounds

An HTTP admission slot ends when the request is answered or the upgrade is
accepted; that is what keeps a long-lived WebSocket or MCP stream from being
cut by the pre-authentication bound. The bounds after that point are separate
owners (`#3439` W1/W2/W3):

- **Every HTTP request head** has a per-request deadline (10 s), including the
  idle keep-alive wait for a next request and a partial second request. Hyper
  arms it when it begins reading a head and disarms it when the head is
  complete, so a response body, a long-running tool call and a streaming
  MCP/SSE body are **not** bounded by it (`ingress::serve`).
- **An upgraded socket** has one **absolute** first-authentication deadline:
  `server.auth` for a browser or an authenticated Agent registration on the
  Server, `client.auth` on the Agent. Pings, malformed frames, refused
  authentication and business frames do not reset it.
- **Upgraded-but-unauthenticated sockets** have a concurrency budget separate
  from the pre-upgrade handshake budget. An upgrade beyond it receives `503`
  before a connection task, queue or writer is created.
- **The Agent listener owns its upgraded tasks** in one supervisor. Listener
  shutdown stops accepting, signals every upgraded connection, settles its
  lanes, peer detach and writer within the shutdown grace, and only then closes
  the terminal backends. `ServerHandle::wait_closed` is the completion barrier;
  a tmux Session is not killed by transport shutdown.

## Related
## Related

- `#678` — the requirement this document implements.
- `#1013` / `#3440` — the P2P authentication boundary this section describes.
- `#565` — shared `nession-mcp`, which consumes the same contracts rather than
  copying Nession DTOs; see [`docs/architecture/mcp.md`](mcp.md).
- [`docs/architecture/web.md`](web.md) — the Web layer model this mirrors on the
  client side.
- [`docs/architecture/websocket-runtime.md`](websocket-runtime.md) — the
  runtime mechanism that carries this protocol over one physical socket.

Reached from the root `CLAUDE.md` crate tree, where `nession-protocol` sits, and
from that crate's own `lib.rs`. Deliberately **not** linked from
`docs/design/README.md`: that tree's rule is one canonical owner per concept, and
a wire protocol is not a product design concept — a link there would read as the
design tree owning this one.

### Session creation and Project context

The authenticated Server owns Project admission and persisted membership. The
MCP create request carries an explicit Project or standalone scope and an
attempt ID. Remote MCP consults `server.info` on the same authenticated
connection and resolves `server.session.create` v2 before sending the
mutation. A v1-only Server receives no create command. Both versions use
the same wire, Session key and creation handler.

A parent contributes context only after the Server matches its
observed incarnation and durable binding. The internal create handler can also
receive a Server-loaded Project row from an authenticated product conversation.
The public protocol dispatcher supplies no such row. The current repository
has a Project UI fixture and no production Project conversation Harness that
supplies this argument. Future product integration must supply the row out of
band. An external ChatGPT Project label, environment variable or tool argument
cannot confer that identity.

Project ENV inheritance uses the existing Server-owned binding. Managed
creation also requires the Project image and its artifact grants. Admission
uses the Server's existing authenticated principal. When a Project declares
`session_defaults.sandbox_policy_ref`, the Server resolves it from its
operator-configured, read-only `sandbox_policies_path` catalog (`.toml` or
`.json`, projected by `SERVER_SANDBOX_POLICIES_PATH`, empty by default) on
**every** Project-bound `server.session.create` (v2 scoped, authenticated
Project harness, and legacy v1). Each catalog entry is validated once at
Server startup via the pure `nession_sandbox::compile` compiler and requires
`version = 1`, `enabled = true`, `enforcement = "required"`, and no
`filesystem.composition`. Optional `allowed_projects` and `allowed_agents`
allowlists restrict usage. Unresolvable references, unauthorized Project or
Agent combinations, explicit caller `sandbox` overrides, and Managed EROFS
combinations are refused fail-closed before reserving an attempt, preparing a
managed workspace, or dispatching to an Agent. The resolved policy digest is
included in `session_create_attempts.effective_hash`, and the Server requires
the Agent's `SandboxExecutionReport` to confirm the exact `policy_digest`
before committing Project or ENV bindings or reporting success; authoritative
readback uses `server.session.list` and `server.session.sandbox.context`.

For scoped standalone requests, the Server reads the Projects visible to the
authenticated principal and asks the addressed Agent for directory identities.
The Agent uses its filesystem view and the read-only Git repository probe.
Canonical containment suggests declared locations, including symlink aliases
and nested directories. A declared checkout location also suggests its
corresponding subtree in linked worktrees sharing its Git common directory. Multiple matches are returned
together. Failed observations require correction and retry. Project selection
still uses the declared location or managed target. A standalone reason cannot
override confirmed parent, Harness or location context.

Upgrade and reconnect target Agents before enabling scoped callers. The
Server requires receipt readback v1 in the live Agent manifest before
reserving an attempt or preparing resources and pins the mutation to that
connection generation. For a scoped create, the Agent writes the complete successful command response
to its private Session incarnation directory before acknowledging the Server.
A retry with a pending Server reservation can query the original command on
a reconnected Agent that advertises `agent.session.create-receipt`. The
read requires the current Session, observed instance and original command
identity to agree. The Server applies its normal membership checks to that
receipt. An unsupported Agent, unavailable receipt or changed incarnation
leaves the attempt unresolved. Recovery never sends another create command.

For diagnosis, correlate Server admission and outcome events by correlation ID,
and correlate Agent creation with the create request ID. Admission records the
entry and scope. Resolution records context source and Project identity, the
validated reason on standalone admission, or the refused context classification.
Outcome records the confirmed or partial Session identity when available.
Supply a short operational reason that contains no credentials. These events
do not serialize ENV selections, values or the complete create request.

To inspect unassociated Sessions, query the Server Session List on the
addressed Agent and inspect rows with an absent Project ID. Compare the
observed instance with the Project Session List, declaration and audit events.
Missing historical events leave attribution unknown. An observed path alone
does not authorize a membership change. See the [Session Project binding
contract](../design/project.md) for the metadata and location owners.
