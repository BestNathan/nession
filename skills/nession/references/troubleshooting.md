---
name: nession
description: Diagnose a Nession failure by finding the boundary that actually broke: how to connect and authenticate, the six stable tool error kinds and what each one means for a retry, the verbatim refusals you will see, and the safe recovery order.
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

## The six stable error kinds

A failed Tool call returns a structured refusal, not a transport failure:

```json
{ "error": { "kind": "<kind>", "message": "<one caller-facing sentence>" } }
```

`kind` is one of exactly these (`crates/nession-mcp/src/error.rs`), and each one
carries a different retry decision:

| `kind` | Meaning | Retry? |
|---|---|---|
| `invalid_argument` | the arguments do not satisfy the Tool's contract | no — fix the arguments |
| `not_found` | the named target does not exist / is not advertised | no — re-discover the target |
| `unavailable` | the target exists but cannot answer right now | yes, after the condition clears |
| `timeout` | the deadline passed **without an answer** | **inspect state first** |
| `conflict` | your view is stale: a revision or Session incarnation changed | no — re-read, then decide |
| `backend` | the owner refused, or answered outside its contract | depends on the message |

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

**Target naming.** A contributed Tool always names its owning Agent:

- "`agent_id` must name the Agent that owns this Tool" — a routing call with no
  `agent_id`.
- "this Claude provider is Agent '{local}', not '{agent_id}'" — an Agent-embedded
  endpoint refuses a target it does not own.
- "`session_id` must name a Session on the named Agent as `agent_id:session_name`" —
  Session identity is a qualified spelling, not a bare name.

**Manifest and routing.**

- "Agent '{id}' advertises no validated MCP Tool manifest" — the Agent exists but
  never advertised the capability, so its Tool is unroutable.
- "Agent '{id}' does not advertise contributed Tool `{tool}`" — the Tool is not in
  that Agent's validated manifest.
- "Agent '{id}' is not in the registry" — `not_found`, the Agent is gone.
- "Agent '{id}' is offline" — `unavailable`. The capability stays advertised and will
  answer when the Agent returns; an offline Agent is a connectivity state, not a
  removed one. The status vocabulary also carries `degraded`, which this build
  projects but does not currently produce, so treat `offline` as the state you will
  actually observe.
- "Agent '{id}' disconnected before answering" / "did not answer `{tool}` in time" —
  the owner vanished mid-call or exceeded its own deadline.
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

Verified against `17243f7f1` on `main` (workspace version `1.1.0`) at:
`crates/nession-mcp/src/error.rs` (`ToolErrorKind::as_str`, `from_wire`),
`crates/nession-mcp/src/service.rs` (the stable result shape,
`execution_timeout`, the saturation and credential-refusal log lines,
the Skills refusals), `crates/nession-mcp/src/backend.rs`,
`crates/nession-mcp/src/provider.rs` and `crates/nession-mcp/src/remote.rs`
(routing refusals), `crates/nession-mcp/src/catalog.rs`
(`UnsupportedManifest`), `crates/nession-claude-code/src/tools/mod.rs`
(`validate_target` messages), `crates/nession-server/src/server/extension_tools.rs`
(per-Agent manifest and liveness refusals), `crates/nession-agent/src/server/mcp.rs`
and `crates/nession-mcp/src/standalone.rs` (the standalone cluster message), and
`crates/nession-common/src/{config.rs,paths.rs,logging.rs}` (startup refusals, log
and runtime layout). Quoted strings are verbatim from this build; a later release
may reword them, so match on `kind` rather than on prose.
