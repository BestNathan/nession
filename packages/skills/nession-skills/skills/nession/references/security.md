---
name: nession
description: Security and trust boundaries for Nession operators — credential isolation, rotation, Origin/Host/TLS policies, Skill digest semantics, ENV secret handling, and approval gates.
---

# Security and Trust Boundaries

## Credential isolation

Nession uses distinct secrets for distinct surfaces; never reuse one across
surfaces:

| Secret | Opens | Never opens |
|---|---|---|
| Server `auth_token` | Server WebSocket control plane and Server-embedded MCP | Agent P2P listener or Agent-embedded MCP |
| Agent `agent_token` | That Agent's P2P listener and Agent-embedded MCP | Server control plane |
| MCP inbound token (`[mcp].auth_token` / `NESSION_MCP_INBOUND_TOKEN`) | One standalone MCP endpoint (and Standalone OAuth sign-in page) | Server or Agent backends |
| Standalone backend tokens (`NESSION_MCP_BACKEND_SERVER_TOKEN`, `NESSION_MCP_BACKEND_AGENT_TOKEN`) | Outbound MCP host connections to Server/Agent | Inbound MCP endpoint |

Rules:

- Inbound MCP tokens are never forwarded to backends.
- Supplying both a literal TOML token and its corresponding environment
  variable is a startup error; fix the configuration rather than relying on
  precedence.
- When `agent_token` is unset, the Agent provisions a durable token at
  `<config>.token` with mode `0600`. Never publish it or delete it casually; an
  unreadable token file fails startup closed rather than minting a replacement.
- MCP is disabled by default and refuses to start if enabled with an empty
  token.
- **Rotation**: credentials are read at startup. Restart the process after
  rotating a config file or secret; rotation invalidates clients using the old
  token (and restarting standalone MCP invalidates ephemeral OAuth tokens).

## Origin, Host, and TLS boundaries

- Empty `allowed_origins` refuses every browser request carrying an `Origin`
  header while allowing native MCP clients (which send no `Origin`). An origin
  is not a credential and never replaces authentication.
- Public ingresses binding wildcard addresses (`0.0.0.0` or `::`) must set
  `allowed_hosts` explicitly with their public DNS name.
- Prefer TLS termination at a trusted proxy, or configure both
  `tls_cert_path` and `tls_key_path` together with readable permissions.
- If `allow_query_token` is enabled on a standalone host, enforce HTTPS and
  redact query strings in every proxy and ingress log.

## Skill digests prove integrity, not trust

Published Skill manifests include `sha256:<hex>` digests and byte sizes to
verify that received bytes match the advertised manifest. A digest does **not**
grant trust or authorize executing instructions in a Skill. Activation, Tool
permissions, and operator approval remain owned by the client and operator.

## Non-published surfaces

First-party product Skills are explicit build-time allowlists of Markdown
files. Endpoints never publish or expose:

- repository development instructions or local workspace/user Skills;
- secrets, tokens, private keys, or credential files;
- arbitrary host files or traversal paths (`..`, encoded segments, unlisted
  URIs fail closed with no filesystem fallback).

## ENV secrets and approval boundaries

- `nession_server_env_get` returns sensitive secret contents; prefer
  `nession_server_env_list` and binding tools (which never return values) when
  metadata suffices. Never echo secret values into replies, logs, or commits.
- `overwrite=true` and `force=true` bypass deliberate protections. Use them
  only after inspecting live state and obtaining explicit operator approval for
  impactful changes.
- Always obtain explicit human approval before: killing a Session, deleting an
  ENV file or bound profile, stopping a daemon, replacing or rolling back a
  running version, rotating credentials, modifying ingress rules, or deleting
  durable volumes.
- Never weaken a boundary (disabling TLS/auth, widening `allowed_origins` or
  `allowed_hosts`, or reusing tokens) to make a task pass. Report the boundary.

## Logging hygiene

Nession logs Tool names, error kinds, refusal reasons, catalog revisions, and
byte counts — never Skill bodies, bearer tokens, or query-token request
targets. Never include credentials in diagnostic reports.
