---
name: nession
description: Diagnose a Nession failure by finding the boundary that actually broke: how to connect and authenticate, the seven stable tool error kinds and what each one means for a retry, the verbatim refusals you will see, and the safe recovery order.
---

# Troubleshooting

## The recovery order

1. **Establish which layer failed** — credential, transport, catalog, target
   liveness, or the owner's own business rule.
2. **Read the real state** with a Tool that reads, on the explicitly named target.
3. **Identify the owner** of that state (Server, Agent, or the extension).
4. **Act on the owner**, once, with the revision/incarnation you observed.
5. **Read again** to confirm the effect. Never infer success from the call
   returning.

Skipping step 1 is what turns a stale token into a deleted Session.

## Connecting

| Symptom | Layer | What it means |
|---|---|---|
| HTTP `401` with `WWW-Authenticate: Bearer` | credential | no valid bearer token. The endpoint logs `MCP request refused: no valid credential` |
| HTTP `404` | path | you are not on the configured MCP path (default `/mcp`) |
| `403` on a browser-originated call | origin policy | an empty `allowed_origins` refuses **every** request presenting an `Origin`; name the exact scheme/host/port the browser uses |
| Host rejected | host allowlist | the `Host` header is not in the derived or configured list; a public ingress must state `allowed_hosts` explicitly |
| Connects, but a Tool errors | catalog/target | the endpoint is fine; go read state |

## The seven stable error kinds

A failed Tool call returns a structured refusal, not a transport failure:

```json
{ "error": { "kind": "<kind>", "message": "<one caller-facing sentence>" } }
```

`kind` is one of exactly these (`crates/nession-mcp/src/error.rs`), and each one
carries a different retry decision:

| `kind` | Meaning | Retry? |
|---|---|---|
| `invalid_argument` | the arguments do not satisfy the Tool's contract | no — fix the arguments |
| `not_found` | the named resource (or the target of a baseline `nession_agent_*` Tool) does not exist | no — re-discover the target |
| `unavailable` | the target exists but cannot answer right now | yes, after the condition clears |
| `unsupported` | the named contributed-Tool target cannot serve this Tool under the approved public contract | no — name a compatible target or wait for an approved upgrade |
| `timeout` | the deadline passed **without an answer** | **inspect state first** |
| `conflict` | your view is stale: a revision or Session incarnation changed | no — re-read, then decide |
| `backend` | the owner refused, or answered outside its contract | depends on the message |

`unsupported` carries a stable `reason`: `tool_not_advertised` (the target did
not claim the name), `tool_contract_incompatible` (same name, different
semantic input/output/routing/owner contract), `manifest_unvalidated` (no
validated manifest for that target), `tool_retired` (the owner retired the
name), or `tool_not_approved` (a foreign owner claimed a public name). It is a
per-target capability answer, never a missing resource: do not retry it against
the same target, and never treat it as `not_found`.

An unrecognized wire spelling is classified `backend` — never a success and never
silently dropped. So a `backend` refusal can mean "the owner said no" *or* "the
owner spoke outside its contract"; the message tells you which, and the second case
is a defect to report rather than a condition to work around.

## `timeout` is the dangerous one

The MCP timeout text is explicit:

> `tool {name} timed out before returning a result. A write may already have
> started or completed; inspect the affected state before retrying. The timeout
> does not imply rollback`

So after a timeout on a write: read the state, decide whether the effect landed, and
only then retry or repair. Retrying a blind write can duplicate it.

`unavailable` with "the MCP tool executor is saturated; retry later" is a different
condition: the endpoint is at its concurrency bound (`max_concurrent_calls`, default
16). Back off; do not open more parallel calls.

## Refusals you will see verbatim

**Target naming.** A per-Agent contributed Tool names its owning Agent exactly; a
resource-routed read may omit `agent_id` and be searched across authorized
Agents:

- "`agent_id` must name the Agent that owns this Tool" — a per-Agent routing
  call with no or blank `agent_id`.
- "this Claude provider is Agent '{local}', not '{agent_id}'" — an Agent-embedded
  endpoint refuses a target it does not own.
- "`session_id` must name a Session on the named Agent as `agent_id:session_name`" —
  Session identity is a qualified spelling, not a bare name.

**Manifest and routing.**

- "Agent '{id}' advertised an MCP Tool manifest this Server could not validate" —
  `unsupported` (`manifest_unvalidated`); the Agent itself still registered and
  serves its Sessions, but its contributed Tools are unroutable.
- "Agent '{id}' cannot serve `{tool}` under the approved contract (…)" —
  `unsupported`; the parenthesized target state and the `reason` say whether the
  Tool is not advertised by that target (`tool_not_advertised`) or advertised
  with a different semantic contract (`tool_contract_incompatible`). This is a
  per-target capability refusal, not a missing resource.
- "Agent '{id}' is not in the registry" — for a **contributed Tool** call this is
  `unavailable` (`agent_unknown`); the baseline `nession_agent_*` route, which
  uses a different owner, still reports `not_found` for an unknown Agent. Check
  which Tool you called before interpreting the kind.
- "Agent '{id}' is offline" — `unavailable` (`agent_offline`). The capability stays
  advertised and will answer when the Agent returns; an offline Agent is a
  connectivity state, not a removed one. The status vocabulary also carries
  `degraded`, which this build projects but does not currently produce, so treat
  `offline` as the state you will actually observe.
- "Agent '{id}' has no control connection to receive `{tool}`" — `unavailable`
  (`agent_unavailable`); the target is registered but its channel is gone.
- "Agent '{id}' replaced the registration that advertised `{tool}` before the
  call was dispatched; it was not executed" — `unavailable`
  (`capability_generation_changed`); re-read the target's capability and decide,
  and never assume a mutation happened.
- "Agent '{id}' disconnected before answering" — `unavailable`; "Agent '{id}' did
  not answer `{tool}` in time" — `timeout`. The owner vanished mid-call or
  exceeded its deadline; inspect state before retrying, and never replay a
  mutation blindly.
- "MCP Tool `{tool}` has been retired by its owner and is never routed" —
  `unsupported` (`tool_retired`); the name must not return to service through an
  old Agent's manifest.
- "MCP Tool `{tool}` is not in the approved public catalog" — `unsupported`
  (`tool_not_approved`); only the source-pinned owner inventory can approve a
  public name.
- "MCP Tool manifest version {n} is not supported by this host" — a version mismatch
  between a peer and this build: upgrade the older side rather than guessing.

**Standalone / no cluster.** An Agent started with an empty `server_url` reports:

> this Agent is standalone (no server_url); cluster tools need a Nession Server,
> while the nession_agent_* tools remain available

That is a configuration fact, not a failure: `nession_agent_*` Tools still work
against that Agent; `nession_server_*` Tools need a real Server.

**Knowledge reads.**

- "no product Skill is published at {uri}" — `skills/get` for a URI this generation
  does not publish.
- "{uri} is not a published Nession knowledge file" — `resources/read` for a URI
  outside every published manifest, including any traversal-shaped URI. There is no
  filesystem or alternate-owner fallback.

**Startup refusals.** An endpoint that refuses to start is protecting you:

- "MCP is enabled but its inbound auth token is empty; refusing to expose an
  anonymous MCP endpoint (fail closed)"
- "MCP Tool registry is invalid: {reason}" — the composed catalog broke its own
  contract, so nothing is advertised rather than a partial set.

## Sessions and incarnations

A Session is owned by an Agent and backed by tmux; a client attachment is not its
lifetime. Distinguish:

- **detached client** — the Session is alive and running; reconnect.
- **offline Agent** — the Session may still exist on that node; the endpoint keeps
  advertising it and answers `unavailable`. Wait or reach that Agent directly.
- **killed or missing Session** — `not_found`; the work surface is gone.
- **replaced incarnation** — a same-named Session that is not the one you read.
  Anything carrying `expected_instance_id`/`expected_revision` will be refused with
  `conflict`. Re-read and act on the new identity; never reuse the old one.

## Logs

Component logs live under the durable root: `~/.nession/server/logs/`,
`~/.nession/agent/logs/`, each with bounded `startup/` records and managed-service
captures underneath `logs/`. Runtime markers (PID, readiness) live under the
separate runtime directory, not under `NESSION_HOME`.

The MCP endpoint logs Tool names, error kinds, refusal reasons, catalog revisions
and byte counts. It does **not** log Skill bodies, tokens or user data, and it does
not log the request target on the credential path because that may carry a query
token. When you report a problem, include the `kind`, the message and the catalog
revision — not the token.

## Provenance and version scope

Verified against workspace version `1.2.0` (`Cargo.toml:23`), newest observed
release tag `v1.2.0`, at:
`crates/nession-mcp/src/error.rs` (`ToolErrorKind::as_str`, `from_wire`),
`crates/nession-mcp/src/service.rs` (the stable result shape,
`execution_timeout`, the saturation and credential-refusal log lines,
the Skills refusals), `crates/nession-mcp/src/backend.rs`,
`crates/nession-mcp/src/provider.rs`, `crates/nession-mcp/src/remote.rs` and
`crates/nession-mcp/src/distributed.rs`
(routing refusals), `crates/nession-mcp/src/catalog.rs`
(`UnsupportedManifest`), `crates/nession-claude-code/src/tools/mod.rs`
(`validate_target` messages), `crates/nession-server/src/server/extension_tools.rs`
(per-Agent manifest, capability and liveness refusals, `#4825`), and
`crates/nession-agent/src/server/mcp.rs` and
`crates/nession-mcp/src/standalone.rs` (the standalone cluster message), and
`crates/nession-common/src/{config.rs,paths.rs,logging.rs}` (startup refusals, log
and runtime layout). Quoted strings are verbatim from this build; a later release
may reword them, so match on `kind` rather than on prose.
