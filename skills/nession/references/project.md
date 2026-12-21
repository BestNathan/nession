---
name: nession
description: What a Nession Project really is over MCP — a Server-owned declaration rather than filesystem ownership, project_id as an optional durable tag on a Session, why there is no second Session type or registry, and the four project Tools with their exact arguments, guards and recovery rules.
---

# Project

A Project is "a first-class, long-lived **declaration** of work resources and
Session presets. It is not an Agent, a Sandbox, an EROFS image, a Workspace, or a
persistent environment object" (`docs/design/project.md:5`). It lives on the
Server. Nothing about a Project gives anyone ownership of a directory.

## What a Project carries

`nession_server_project_get` returns the canonical declaration
(`crates/nession-protocol/src/contracts/project/v1.rs:93-122`):

| Field | Meaning |
|---|---|
| `project_id` | stable Server-minted identity, spelled `project-<uuid>` |
| `name` | required human name |
| `description` | optional free text |
| `source` | optional Git declaration `{ repository_url, ref }`, where `ref` is a branch or a full commit SHA (`contracts/project/v1.rs:51-58`) |
| `locations` | zero or more Existing Locations `{ agent_id, path }` (`contracts/project/v1.rs:66-76`) |
| `session_defaults` | optional `{ shell, env_profile_ids, sandbox_policy_ref }` (`contracts/project/v1.rs:78-84`) |
| `image_digest` | optional immutable `sha256:<64 hex>` reference to an EROFS artifact |
| `created_at`, `updated_at` | Unix seconds |

A Project may exist with no Agent, no Git source, no location and no Session, and
may be created or edited while every referenced Agent is offline
(`docs/design/project.md:21`).

## What a Project does **not** own

- **Not the directories.** An Existing Location is a *user-owned* host directory
  that the Project only references; "Editing or deleting a Project never clones,
  mutates or deletes its Existing Locations" (`docs/design/project.md:25-29`).
- **Not an environment.** `session_defaults.env_profile_ids` is an ordered list
  of Server ENV **references**. "The Project stores names only: it never copies
  an ENV file, its contents or its values" (`docs/design/project.md:40`), and a
  Project read expands no values
  (`crates/nession-mcp/src/tools/nession_server_project_get.rs:34-38`).
- **Not a binding.** Defaults are *desired* presets; the realized Session
  environment binding is Session-owned, and "Project edits affect **future**
  Sessions only. A created Session owns its realized binding"
  (`docs/design/project.md:36-50`).
- **Not image bytes.** The `image_digest` references globally shared content the
  Project never owns; deleting the Project removes only the declaration
  (`docs/design/project.md:52-54`).
- **Not a navigation parent.** "There is no persistent `ProjectEnvironment` type"
  and no mandatory Sessions-by-Project grouping
  (`docs/design/project.md:68,106-113`).
- **Not provisioning.** An Existing Location is not a managed location; mounting
  and materialization are separate work
  (`docs/design/project.md:30`).

## `project_id` is a tag on a Session, not a second Session

A Project adds only an optional, durable `project_id` to the Server's Session
projection. There is no second Session type, no second registry and no
creation-source flag: "A Project adds only an optional durable `project_id` to
Session projection; there is no second Session type, registry or creation-source
flag" (`crates/nession-mcp/src/lib.rs:14-16`;
`docs/architecture/mcp.md:172-176`). The association is keyed to the Session
**incarnation**, so a reused `agent_id:session_name` never inherits a previous
Project (`docs/architecture/mcp.md:174-176`).

Consequences you can rely on:

- Every Session is still one Agent-owned tmux Session, whichever Tool created it
  (`references/session.md`).
- A Session's `project_id` has three distinct states — string (confirmed),
  `null` (confirmed unassociated), omitted (unresolved) — described in
  `references/session.md`.
- Membership in a Project's Session view can change without any Agent-side
  mutation (`crates/nession-mcp/src/tools/nession_server_project_session_list.rs:3-8`).

## The four project Tools

For a Coding Agent task in a Project, resolve the Project ID, create through
its Project tool, and verify the exact Session and instance in Project
Session List before starting work. If creation is refused or its outcome is
uncertain, read back the Project and Agent Session inventories before
retrying. A standalone create cannot reconcile an uncertain Project result.

| Tool | Arguments | Returns |
|---|---|---|
| `nession_server_project_list` | none (`{}`) | `projects`: `project_id`, `name`, `description?`, `updated_at` |
| `nession_server_project_get` | `project_id` | the full `Project` declaration |
| `nession_server_project_session_list` | `project_id`, optional `agent_id`, optional `force` | `project_id`, `sessions`, `stale_agents` |
| `nession_server_project_session_create` | `project_id`, `agent_id`, `name`, `target`, optional `environment`, optional `metadata` | `session_id`, `name`, `project_id`, `warnings`, `instance_id?`, `metadata?` |

(`crates/nession-mcp/src/tools/nession_server_project_list.rs:19-53`,
`nession_server_project_get.rs:21-46`,
`nession_server_project_session_list.rs:22-33,76-85`,
`nession_server_project_session_create.rs:38-56,129-147`.)

Discovery and detail are Server-owned and work **independently of Agent online
status**, and a failed read is reported as an error rather than an empty list
(`crates/nession-mcp/src/tools/nession_server_project_list.rs:3-7,81-84`).

`project_id` is validated before any backend call: it must be `project-` plus a
36-character lowercase-hex UUID with hyphens at offsets 8, 13, 18 and 23,
otherwise `invalid_argument` with "project_id is not a valid Project identity"
(`crates/nession-protocol/src/contracts/project/v1.rs:41,399,498-513`;
`crates/nession-mcp/src/tools/nession_server_project_get.rs:55-59`). An unknown
Project is `not_found`; an unreachable one is `unavailable` — never an empty
declaration (`…/nession_server_project_get.rs:74-79`).

### Listing a Project's Sessions

This is a filtered query over the **one** Server Session list, so it reflects the
current authoritative association: a Session rebound into the Project appears,
one rebound away does not
(`crates/nession-mcp/src/tools/nession_server_project_session_list.rs:3-8,93-98`).
`agent_id` narrows it; `force=true` asks the Server to refresh live Agent state
and any Agent that did not answer is named in `stale_agents`, so an incomplete
view is never presented as a complete one
(`…/nession_server_project_session_list.rs:28-33,81-85,120-137`).

### Creating through a Project

This is a second **creation path**, not a second Session type
(`…/nession_server_project_session_create.rs:1-18`). The Server validates the
Project and target, resolves Project ENV defaults, delegates the actual create to
the named Agent, and confirms the persisted association. `target` is
discriminated by `kind`:

- `{"kind":"existing","working_dir":"…"}` — the directory must be an Existing
  Location `{agent_id, path}` this Project declares. You cannot attach an
  arbitrary directory by asserting a Project id
  (`…/nession_server_project_session_create.rs:72-86`;
  `docs/architecture/mcp.md:180-183`).
- `{"kind":"managed","base_digest":"sha256:…","toolchains":[…]}` — the canonical
  managed contract; the Server resolves and authorizes the Project image and each
  artifact, the Agent owns preparation, and an unsupported Agent refuses the
  create. There is no Native fallback
  (`…/nession_server_project_session_create.rs:89-108,217-235`;
  `docs/architecture/mcp.md:184-188`).

Optional `environment` carries create-time ENV intent: absent or
`{"mode":"inherit"}` resolves the Project's ordered references at create time and
must **not** include `env_files`; `{"mode":"replace","env_files":[…]}` uses that
selection exactly, where `[]` binds no environment
(`…/nession_server_project_session_create.rs:109-127,236-257`).

Optional top-level `metadata` is the same input-only
`{title?, description?, tags?}` contract, normalization and bounds as
`nession_agent_create_session` (`session.md`). Unknown or owner-written fields
are refused before the Server/Agent is asked to create anything. The normalized
value rides `initial_metadata` on the canonical Server create, the Agent commits
it as the new incarnation's revision 1, and the reply returns that committed
record plus the authoritative `instance_id` — never a request echo. Omit the
field to preserve the previous Project create
(`…/nession_server_project_session_create.rs:187-210,258-320`;
`docs/architecture/mcp.md:282-310`).

The reply is not an echo: it returns the **confirmed** `project_id`. If the Agent
created the Session but the association could not be confirmed, the Tool returns
an error naming the created Session and telling you to read the Project's Sessions
before retrying — it never reports an unconfirmed association as success and never
rolls back or duplicates the create
(`…/nession_server_project_session_create.rs:281-320`). The same readback rule
applies to a timeout, a disconnect, or a requested metadata record the Agent
cannot confirm.

## What you cannot do with a Project over MCP

There is no MCP Tool that creates, updates or deletes a Project, and none that
sets, unsets, moves or converts a Session's Project association: the Web's
`server.session.project.set` remains its only owner and the MCP views merely
observe its current result (`crates/nession-mcp/src/tools/mod.rs:75-95`;
`docs/architecture/mcp.md:241-243`). A Project declaration you need but cannot
find in `nession_server_project_list` is a gap to report to the operator, not
something to forge by creating an unbound Session and assuming it counts.

## Provenance and version scope

Read in this tree: `crates/nession-mcp/src/tools/nession_server_project_list.rs`,
`nession_server_project_get.rs`, `nession_server_project_session_list.rs`,
`nession_server_project_session_create.rs`, `tools/mod.rs`,
`crates/nession-mcp/src/lib.rs`,
`crates/nession-protocol/src/contracts/project/v1.rs`,
`docs/architecture/mcp.md`, `docs/design/project.md`,
`docs/design/product-model.md`.

Verified against workspace version `1.1.0` (`Cargo.toml:23`), newest observed
release tag `v1.1.0`. Shipped: the Project declaration store and these four MCP
views (`docs/design/product-model.md:178`, backend contract #3021). Target or
owned elsewhere: Web/App Project presentation (#3025), managed-location
provisioning (#3022-#3024), and any Project create/update/delete surface, which
is not part of this endpoint in this build.
