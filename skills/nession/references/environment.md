---
name: nession
description: What a Nession Environment is and what it actually does today: ENV files and profiles, Session Environment Bindings and their revisions, the Server-side EROFS image model and its read-only limits, and which parts are shipped versus still the 1.x target.
---

# Environments

An Environment is the set of conditions a Session runs inside. Nession splits that
into pieces with **different owners**, and most confusion comes from treating them
as one thing.

## Shipped now (1.1 line)

Three things are implemented and exposed through MCP Tools:

1. **ENV files** — named files holding `KEY=VALUE` lines, stored on a Server or an
   Agent. Their content may contain secrets.
2. **Environment Bindings** — the ordered list of profiles one live Session is
   materialized from, with a revision.
3. **EROFS images** — immutable, content-addressed filesystem images built by the
   Server and mounted read-only.

## ENV files

The Server is the management route; an Agent is where a file physically lives when
it is Agent-scoped.

| Tool | What it does | Limits you must respect |
|---|---|---|
| `nession_server_env_list` | "List Nession ENV file metadata on the Server and its online Agents. Does not return file contents or secret values." | metadata only |
| `nession_server_env_get` | "Read the raw contents of one named Nession ENV file from the Server or an Agent. Contents may contain secrets; handle the result as sensitive data." | treat the result as secret |
| `nession_server_env_write` | "Create or explicitly overwrite a Nession ENV file on the Server or an Agent. Content can contain secrets. Existing files are protected unless `overwrite=true`; files in use remain protected unless `force=true`." | two separate protections |
| `nession_server_env_delete` | "Delete one Nession ENV file via the Server's canonical management route. Refuses to delete files bound to running Sessions unless `force=true`." | in-use protection |

Read the listing before you read a file: metadata usually answers the question
without exposing a value. Never echo a value into a reply, a log, a commit or
another Tool's arguments.

`overwrite` and `force` are two different protections. `overwrite` covers "a file
with this name already exists"; `force` covers "a running Session is using it".
Reaching for `force` because a call failed is how an operator breaks live work.

## Session Environment Bindings

A Binding is a Session-scoped, **ordered** list of profiles plus a revision.

| Tool | Contract |
|---|---|
| `nession_server_session_env_binding_get` | "Read one live Session's Environment Binding: ordered desired profiles and revision, whether each profile's file changed since materialization, and the Agent-observed applied revision and status. Never returns ENV variable values or credentials." |
| `nession_server_session_env_binding_set` | "Replace one live Session's complete ordered Environment Binding. `expected_revision` is the revision last read; a stale value is refused with `revision_conflict` and changes nothing, so re-read with get and retry. An empty `profiles` list clears the binding. Never returns ENV values." |
| `nession_server_session_env_binding_reapply` | "Re-resolve one live Session's currently bound profiles and materialize a new revision without adding, removing or reordering profiles. `expected_revision` is the revision last read; a stale value is refused with `revision_conflict` and changes nothing. Never returns ENV values." |

How to use them correctly:

- **`set` replaces the whole list.** It is not an append. To add one profile you
  read the current list, build the new order, and send all of it.
- **Always carry the revision you actually read.** A stale `expected_revision` is
  refused with `revision_conflict` and changes nothing — that is optimistic
  concurrency protecting you, not a failure to retry blindly. Re-read, then decide.
- **`set` and `reapply` are different operations.** Use `reapply` when a profile's
  file changed and you want the same profiles materialized again. Use `set` when the
  profile list itself changes.
- A **binding is desired state**; the Agent's *applied* revision and status are the
  observed state. They can legitimately differ. Read both and report which one you
  acted on.

## EROFS images

An EROFS image is an immutable, digest-addressed filesystem. The model matters
because it explains what can and cannot change:

| Thing | Owner |
|---|---|
| Portable EROFS mechanics: byte digest/verify, content-addressed atomic store, deterministic builder, optional cache and FUSE mount primitives | `nession-erofs` |
| Image metadata, digest, published bytes, aliases, authorized blob access | the Server Image Manager |
| Durable build execution state (one directory per build); `state.json` is the execution-state authority | the Server Image Manager |
| Sandbox policy | `nession-sandbox` — it never clones Git and never manages a registry |
| Runtime provisioning / mounting | sandbox runtime composition; physical read-only EROFS leases stay with the EROFS mount manager |

Consequences:

- **An image is a global immutable resource, not a `ProjectEnvironment`.** A
  Project only *references* a digest. Deleting a Project never deletes shared
  bytes, and two Projects can reference one physical image.
- **Images are read-only.** There is no in-place edit. "Changing an environment"
  means building a new image, getting a new digest, and repointing the reference.
- Builds run on the **Server**, in a private build workspace, with a bounded
  subprocess lifecycle and bounded concurrency (default 2 concurrent builds).
- Blobs are garbage-collected on an interval (default every 6 hours), which is why
  an unreferenced digest should not be assumed to survive.

## Storage and durability

`NESSION_HOME` is the durable root (`~/.nession` by default): metadata database,
image blobs (`images/blobs`), build workspace (`images/build`), identity files,
Session metadata and ENV directories. In a container you must mount a durable volume
at that root — an explicit durable declaration is what makes the component **fail
closed instead of silently writing to the container layer**. The Agent cache path is
configured separately (`AGENT_EROFS_STORAGE_DIR`, `/data/erofs` in the Compose
sample), for the same reason.

`NESSION_RUNTIME_DIR` is deliberately separate: ephemeral process state (PID files,
readiness markers) must not follow durable data or an installed binary version.

## What is target, not shipped

The 1.x product generation describes a fuller Workspace/Environment model than this
build implements. Concretely, do not assume:

- a `ProjectEnvironment` object that owns an image (the opposite is documented:
  EROFS is global and a Project references a digest);
- writable images, or any image edit in place;
- arbitrary mount sources, an image registry, or a marketplace — the sandbox "never
  clones Git or manages a registry";
- that the architecture document's staged migration has completed: `erofs-image-manager.md`
  explicitly describes *current* behavior that child phases migrate, while
  `oci-erofs-image-infrastructure.md` owns the target format contract.

Where you need a capability that is not in the Tool list, treat it as unavailable
and say so. Tool schemas are authoritative; a documented-but-absent Tool is a
target, not an interface.

## Provenance and version scope

Verified against `17243f7f1` on `main` (workspace version `1.1.0`) at:
`crates/nession-mcp/src/tools/nession_server_env_{list,get,write,delete}.rs` and
`nession_server_session_env_binding_{get,set,reapply}.rs` (quoted descriptions,
verbatim), `docs/architecture/erofs-image-manager.md` (ownership table, "global
immutable resource, not a `ProjectEnvironment`", staged-migration caveat),
`docs/architecture/oci-erofs-image-infrastructure.md` (target format owner),
`crates/nession-common/src/config.rs` and `crates/nession-common/src/paths.rs`
(`NESSION_HOME`, `NESSION_RUNTIME_DIR`, blob/build directories,
`image_max_concurrent_builds` = 2, `image_gc_interval` = 21600), and
`deploy/docker-compose.yml` (durable `/data` mount, `AGENT_EROFS_STORAGE_DIR`).
Sandbox specifics are owned by `crates/nession-sandbox` and
`docs/architecture/sandbox-policy-and-execution.md`; read those before changing a
policy rather than relying on this summary.
