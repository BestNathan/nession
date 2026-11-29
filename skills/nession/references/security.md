---
name: nession
description: Nession's security boundaries as an operator must respect them: which token opens what, why origins and Host headers are validated, what a published digest does and does not authorize, approval rules for destructive work, and what must never be exposed.
---

# Security and trust boundaries

Every rule here exists because of a specific failure mode. Read the boundary, then
the rule.

## One credential opens exactly one surface

Nession has **several distinct secrets that look interchangeable and are not**.

| Secret | Opens | Never opens |
|---|---|---|
| Server `auth_token` | the Server WebSocket control plane, Server-embedded MCP | an Agent's P2P listener or an Agent-embedded MCP |
| Agent `agent_token` | that Agent's P2P listener (first `client.auth` frame) and its embedded MCP Bearer | the Server |
| MCP inbound token (`[mcp].auth_token`, `NESSION_MCP_INBOUND_TOKEN`) | one MCP endpoint | a Server or Agent backend |
| Standalone backend tokens (`NESSION_MCP_BACKEND_SERVER_TOKEN`, `NESSION_MCP_BACKEND_AGENT_TOKEN`) | the MCP host's **outbound** connection to a Server/Agent | the MCP endpoint itself |

The rules that follow from this:

- **Never reuse the MCP inbound token as a Server or Agent credential.** It is the
  only credential the inbound endpoint verifies and it is never forwarded to a
  backend.
- Configuring a literal token and its environment variable simultaneously is an
  error, not a precedence rule. Fix the configuration, do not pick one silently.
- An Agent provisions its own inbound token when none is configured and persists it
  as `<config>.token` with mode `0600`. Never publish that file, and never treat a
  provisioned token as disposable: an unreadable or malformed persisted token is a
  startup error rather than a reason to generate another, because silently minting
  a new one disconnects every legitimate client while leaving the endpoint looking
  healthy.
- MCP is **disabled by default**, and enabled-with-no-token is a startup error:
  `refusing to expose an anonymous MCP endpoint (fail closed)`. Do not "fix" that
  failure by supplying an empty token.

## Rotation

Credential values are read at process startup. After rotating a Kubernetes Secret
or rewriting a config file, **restart the process** — a reload does not pick up a
new value. Rotation invalidates every client holding the old credential, so
schedule it against the clients you can see, not the ones you remember.

## Origin and Host validation are the rebinding boundary

- An **empty `allowed_origins` list means no browser origin is allowed**: a request
  presenting an `Origin` header is refused. Requests without one (native MCP
  clients) pass. This is the default and it is the safe default.
- An origin is **not a credential**. It only bounds which browser pages may attempt
  authentication; it never replaces a token. Adding an origin makes a browser
  *able to try*, not able to get in.
- `allowed_hosts` bounds the `Host` header. An empty list disables the check —
  which is what an unspecified bind (`0.0.0.0`, `::`) forces, because the client
  chose whichever interface address it dialled. A public ingress must therefore
  state `allowed_hosts` explicitly with its own DNS name. Authentication and the
  origin policy remain mandatory in that configuration.

## TLS

Prefer a TLS-terminating proxy when the platform already owns certificates; native
`tls_cert_path`/`tls_key_path` exist for hosts that do not. Both paths must be
readable by the container user, and both must be configured together. If you enable
`allow_query_token` on a standalone host, you must also ensure every proxy and edge
in the path omits or redacts query strings in its logs — a query credential leaks
through access logs, browser history and copied links.

## A digest proves integrity, not trust

Published Skill manifests carry `sha256:<hex>` digests and byte sizes. They let a
client prove the bytes it read are the bytes that were advertised, and detect a
package that changed between a listing and a read.

A digest does **not** say the content is trustworthy, and it does **not** authorize
anything. It is not a signature and not an allowlist decision.

Consequences:

- The **host or client owns activation**: consent to load a Skill, verified content
  loading, Tool permissions and execution. Nession publishes Markdown and executes
  nothing on a client's behalf.
- Never treat a matching digest as a reason to run a command a document suggests.
  Commands in a reference are instructions for you to evaluate against the target
  you are operating, with the operator's approval where the action is disruptive.

## What this endpoint will never publish

The published knowledge bundles are an explicit allowlist of first-party Markdown
files embedded at build time. Not published, and not reachable by any path a client
can name:

- the Nession repository's own development instruction assets (`.claude/skills`,
  `.agents/skills`, task Skills, plugin hooks);
- user or project Skills from the execution environment;
- secrets, tokens, credential files, private keys, configuration values containing
  secrets;
- arbitrary files: there is no filesystem registration, no arbitrary mount, no Git
  provider, no marketplace and no runtime Skill installer.

An unknown, unlisted or traversal-shaped URI is a protocol-defined refusal with no
fallback to any other owner.

## ENV files contain secrets

The environment Tools are explicit about this in their own contracts:

- `nession_server_env_get` — "Contents may contain secrets; handle the result as
  sensitive data."
- `nession_server_env_list` — "Does not return file contents or secret values."
- `nession_server_env_write` — "Content can contain secrets. Existing files are
  protected unless `overwrite=true`; files in use remain protected unless
  `force=true`."
- `nession_server_env_delete` — "Refuses to delete files bound to running Sessions
  unless `force=true`."
- the binding tools "Never return ENV variable values."

So: read a value only when the task truly needs the value, never echo one into a
reply, a log line, a commit or another Tool's arguments, and prefer metadata over
content when metadata answers the question.

## `force` and `overwrite` flags are an approval boundary

`overwrite=true` and `force=true` exist to break a protection that is deliberately
there. Using them because a call failed is how an operator destroys work in flight.
Use them only when you have established, from observed state, that the protection is
blocking the intended action — and, for anything the user has not already authorized,
ask.

## Approval for destructive or disruptive work

Get explicit human approval before: killing a Session, deleting an ENV file or a
bound profile, stopping a daemon, replacing or rolling back a running version,
rotating a credential, changing an ingress, or any operation that removes durable
state. A timeout does **not** mean the action did not happen — inspect the affected
state before retrying rather than retrying blindly.

## Never weaken a boundary to make something work

That includes: bypassing repository Gates, disabling TLS or token validation,
widening `allowed_origins` or `allowed_hosts` "temporarily", embedding a credential
in a shareable artifact or configmap, reusing one token where a different one is
expected, or serving a file by adding a path a client can name. If a boundary is the
obstacle, report the boundary.

## Logging

Nession logs Tool names, error kinds, refusal reasons, catalog revisions and byte
counts. It does not log Skill bodies, tokens or user data. A request target is not
logged on the credential path precisely because it may contain a query token. Do not
add client credentials to your own diagnostics.

## Provenance and version scope

Verified against `17243f7f1` on `main` (workspace version `1.1.0`) at:
`crates/nession-mcp/src/service.rs` (`ServiceConfig`, `ServiceConfigError`,
`AuthorizedMcp`, the origin/host policy comments, the no-request-target logging
note), `crates/nession-mcp/src/skills.rs` (packaging allowlist, digest semantics),
`crates/nession-mcp/src/skill_assets.rs` (what is and is not published),
`crates/nession-mcp/src/tools/nession_server_env_*.rs` and
`nession_server_session_env_binding_*.rs` (quoted descriptions),
`crates/nession-agent/src/config.rs` (`agent_token` provisioning, `0600`,
`<config>.token`, distinct-secret rule), `crates/nession-common/src/config.rs`
(`allowed_origins`, `allow_insecure_remote`), and `deploy/mcp.example.toml`
(inbound vs backend secrets, environment credential rules, restart-after-rotation,
query-token leakage warning). Threat posture reflects what this build enforces; a
later release may tighten it, not loosen it without a documented decision.
