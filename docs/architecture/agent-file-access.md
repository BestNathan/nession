# Agent file access policy

> Scope: the Agent's file service used by the Files capability and by
> Agent-scoped directory discovery (`agent-file-list/v1`,
> `agent.directory.list/v1`). Session Sandbox policy is a different owner:
> [sandbox-filesystem-policy.md](sandbox-filesystem-policy.md).

## Decision: the file root is an anchor, not a security boundary

`PathSandbox` (`crates/nession-agent/src/fs/sandbox.rs`) anchors relative paths
at the Agent's configured file root. It is deliberately **not** a chroot:

- an empty path lists the root; a relative path resolves under it;
- absolute paths are canonicalized and used as given;
- `..` is permitted;
- symlinks are followed, including links whose target is outside the root.

This is intentional, not an oversight. The file surface follows the terminal it
belongs to: a Session can address any path its OS account can reach, and a
root-only file policy would reject valid existing Sessions and Existing
Locations that legitimately point outside the configured root. A future
root-only policy would be a visible contract change with a compatibility plan,
not a silent tightening.

## Effective authorization

The effective boundary is:

1. the host account the Agent process runs as (the OS decides read/execute
   permission; an OS refusal is reported as `permission_denied`), and
2. the authenticated client session that reaches the Agent through its Server.

`agent_id` routing selects **which Agent answers**, not a per-Agent filesystem
sandbox. Two Agents running as the same host account can each read the other's
absolute paths; Agent identity is a routing and provenance fact, not an
isolation claim. A Server validates the shape of an Agent answer (absolute
path, directory entries only, requested bound) but is not the authorization
boundary.

Consequences to preserve when building on this service:

- Never describe directory discovery as expanding access. It uses the same
  resolver and the same OS authority as an ordinary file listing.
- Never treat UI filtering as authorization. The Agent resolves the path; the
  OS admits or refuses it.
- Do not add an implicit root-only check to satisfy a UI expectation. Existing
  valid host paths must keep working.

## Directory discovery bounds

`agent.directory.list/v1` is the read-only, explicit-Agent operation added for
Project Existing Locations (#4869):

- returns only immediate child **directories**, name-sorted; files are not
  entries;
- default limit 200, maximum 500, requested limits are clamped;
- at most 10,000 directory entries are scanned before an explicit
  `truncated: true`, so a huge directory cannot masquerade as complete or
  unbounded scan work;
- no recursion, file content, mutation, `mkdir` or command execution;
- failures keep a stable taxonomy: `not_found`, `not_a_directory`,
  `permission_denied`, `unsupported`, `invalid_request` from the Agent/Server,
  and `offline`/`timeout` when no Agent answer can exist.

The Server refuses a malformed Agent answer rather than filtering it into a
plausible one, so a compromised or buggy Agent cannot smuggle relative paths or
file entries into the picker.

## Evidence

The behavior is pinned by executable tests, not this prose:

- `crates/nession-agent/src/fs/sandbox.rs` tests pin absolute, `..` and
  outside-root symlink resolution;
- `crates/nession-agent/src/fs/ops.rs` `list_directories_*` tests pin
  directory-only sorted output, truncation, missing/file taxonomy, outside-root
  reads, symlink following and a real OS permission denial;
- `crates/nession-agent/tests/integration/full_chain.rs` proves two isolated
  Agents with different roots answer the Agent named in the request;
- `crates/nession-server/tests/integration/websocket.rs` proves the command is
  delivered only to the named Agent, that an Agent without the manifest unit is
  refused as `unsupported`, and that an unknown Agent is `offline` — never
  borrowed from another online Agent.

## Limits and when to revisit

This policy assumes Agents run under a trusted host account for a trusted
Server audience. Revisit it if Agents become multi-tenant or run as distinct
principals per Project, if a root-only file policy becomes a product
requirement, or if the Server starts exposing Agent file access to audiences
that cannot reach the Agent's terminal. Each of those is a contract and
compatibility decision owned by the Agent filesystem scope, not a local UI
change.
