---
name: nession
description: SOP for Nession Environments — Server/Agent ENV files, Session Environment Bindings with optimistic concurrency, immutable EROFS images, and durable storage layout.
---

# Environments

An Environment in Nession is composed of three distinct, separately owned
primitives:

1. **ENV files**: named `KEY=VALUE` files stored on the Server or an Agent
   (may contain secrets).
2. **Session Environment Bindings**: an ordered list of ENV profiles bound to a
   live Session, versioned by an integer revision.
3. **EROFS images**: immutable, content-addressed read-only filesystem images
   managed by the Server and cached/mounted on Agents.

## ENV files SOP

Inspect `tools/list` for authoritative schemas:

- `nession_server_env_list`: list ENV file metadata across Server and online
  Agents (never returns values).
- `nession_server_env_get`: read raw contents of one named ENV file. Treat the
  response as sensitive secret material.
- `nession_server_env_write`: create or update an ENV file. Existing files
  require `overwrite: true`; files bound to running Sessions require
  `force: true`.
- `nession_server_env_delete`: delete an ENV file; refuses if bound to running
  Sessions unless `force: true`.

Rules:

- Prefer `nession_server_env_list` over `nession_server_env_get` whenever
  metadata suffices.
- Never echo secret values into replies, logs, commits, or other Tool
  arguments.
- `overwrite` and `force` protect different invariants (`overwrite` = existing
  file; `force` = in-use by live Sessions). Obtain explicit operator approval
  before setting `force: true`.

## Session Environment Bindings SOP

- `nession_server_session_env_binding_get`: read ordered desired profiles,
  current `revision`, drift indicators, and the Agent-observed applied revision
  and status (never returns ENV values).
- `nession_server_session_env_binding_set`: replace the **entire** ordered
  profile list (`profiles: []` clears the binding) guarded by
  `expected_revision`.
- `nession_server_session_env_binding_reapply`: re-resolve and materialize the
  currently bound profiles after an underlying ENV file changed, guarded by
  `expected_revision`.

Workflow:

1. Always call `nession_server_session_env_binding_get` first to read the
   current `revision`, desired profiles, and applied status.
2. To add or remove one profile, construct the complete desired ordered list
   and pass it to `nession_server_session_env_binding_set` with the observed
   `expected_revision`.
3. On `revision_conflict`, nothing changed — re-read with `get` and reconcile
   before retrying.
4. Distinguish desired revision (Server) from applied revision (Agent) when
   reporting status.
5. **1-command prompt-hook sync lag (`pending_shell`):** after either
   `nession_server_session_env_binding_set` or
   `nession_server_session_env_binding_reapply`, the new `desired_revision` is
   materialized on tmux (`applied_revision == desired_revision`) and observed
   status transitions to `pending_shell`, where `shell_revision` lags
   `desired_revision` by 1 until the interactive shell's next prompt hook
   executes. The first command run immediately after `set` or `reapply` may
   therefore still observe the previous or empty ENV value; once the prompt
   refreshes (`shell_revision == desired_revision` and `status: "in_sync"`),
   subsequent commands observe the updated values. Already-running child
   processes always keep their original environment. When `status` is
   `pending_shell`, let a prompt refresh run and re-read
   `nession_server_session_env_binding_get` before relying on updated ENV
   values.

## EROFS images

- Use `nession_server_image_pull_policy_get` (`{}`) to inspect the Server's
  non-secret OCI pull allowlist, redirect hosts, and proxy configuration status.
- Use `nession_server_image_list` and `nession_server_image_pull` (per their
  live advertised schemas) to inspect and pull authorized immutable images.
  `nession_server_image_pull` accepts optional
  `storage_mode="cache_on_server"|"reference_only"`, where Phase 1
  `reference_only` registers public/anonymous external OCI metadata without
  downloading the EROFS blob to Server CAS.
- `nession_agent_mount` accepts either a Server catalog `image_digest` or a
  direct public OCI `image_ref` (explicit registry like `ghcr.io/...` or
  `192.168.2.123:2233/aaa/jq:1.5.1`, or unqualified ref resolved via Agent
  `[erofs.registry] default_registry`).
- Images are global, digest-addressed, and **read-only**. Updating an
  environment means building or pulling a new digest and updating references.
- A Project references an `image_digest`; deleting a Project never deletes
  shared image bytes.
- Unreferenced blobs are eligible for scheduled garbage collection, so do not
  assume an unreferenced digest persists indefinitely.

## Durable vs ephemeral storage

- `NESSION_HOME` (default `~/.nession`): durable root for the Server database,
  image blobs (`images/blobs`), build workspaces (`images/build`), Agent
  identity, Session metadata, and ENV files. Mount persistent storage here in
  containers; fail closed rather than writing to ephemeral container layers.
- `NESSION_RUNTIME_DIR`: separate ephemeral directory for PID files and
  readiness markers.
- Agent EROFS cache is configured separately via `[erofs] storage_dir` or
  `NESSION_EROFS_STORAGE_DIR` (must be absolute with no `..`).
