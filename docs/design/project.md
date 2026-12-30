# Project

> Upstream: [`VISION.md`](../../VISION.md) → [`PRINCIPLE.md`](../../PRINCIPLE.md) → [product-model.md](product-model.md)

A **Project** is a first-class, long-lived **declaration** of work resources and Session presets. It is not an Agent, a Sandbox, an EROFS image, a Workspace, or a persistent environment object.

This document is the canonical owner for Project / Workspace / Location / Session / Image ownership. It reconciles the earlier inferred Workspace-Location model ([#739](https://github.com/BestNathan/nession/issues/739)) without redefining Workspace.

## What a Project owns

```text
Project (server-owned declaration)
├── identity                 stable `project-<uuid>`, minted once by the Server
├── name / description       user-facing declaration text
├── Git Source (optional)    { repository_url, ref: branch | full commit SHA }
├── Existing Locations       zero or more { agent_id, path } references
├── Session defaults         optional shell / env profile ids / sandbox policy ref
└── Image digest (optional)  immutable reference to a shared EROFS artifact
```

A Project can exist with no Agent, no Git source, no location and no Session. It may be created and edited while every referenced Agent is offline. Nothing in this model makes a Project a mandatory navigation parent for Sessions.

### Unified Project Locations (`loc-<uuid>`, #5787)

Starting with `#5787`, `ProjectLocation` is a first-class, Server-persisted sub-resource (`server.project.location.*`) unifying both:

- **`Existing { agent_id, path }`**: user-owned host directory; deleting the Location or Project never deletes host bytes or worktrees.
- **`Managed { agent_id, workspace_id, lower_digests[], base_digest?, toolchains? }`**: Agent-owned persistent/EROFS Overlay Workspace (`ws_<uuid>`); **host cache path is never exposed** to Server or clients, and deletion requires live Agent confirmation (`status == available`, zero active leases/mounts/consumers, zero bound Sessions).

Each Location owns a `LocationCheckoutPolicy`:
- `default_mode`: `direct | worktree` (non-Git directories allow `direct` only);
- `root_protection`: `none` (default) | `warn` (advisory warning) | `forbid_direct` (fail-closed refusal of direct root checkouts);
- `worktree_base_dir`: optional override; default is **outside the repository** at `~/.nession/worktrees/<location_id>/<slug>`;
- `default_base_ref`: optional default base ref (e.g. `origin/main`);
- `fetch_before_worktree`: when `true`, `git fetch` must succeed before worktree creation (fails closed on error).

#### `SessionWorkspaceBinding` & Git Worktree Isolation

`session_project_bindings` stores `location_id`, `checkout_mode` (`direct | worktree`), `effective_working_dir` (always omitted for `Managed`), and optional `worktree` (`{ path, branch, base_ref, base_sha, ownership, cleanup_policy }`).

- Multiple Sessions may bind the same Git worktree (`Worktree 1:N Session`).
- Worktrees discovered via `git worktree list --porcelain` (matched by canonical `common_dir`) are classified as `nession_managed`, `attached_existing`, or `external_discovered`.
- **4-gate safe worktree cleanup** (never auto-deletes `direct`, `attached_existing`, or `external_discovered`): for `nession_managed` with `remove_if_clean_on_kill`, ALL 4 gates must pass before `git worktree remove`:
  1. zero other active bound Sessions (`retained_active_sibling`);
  2. clean `git status --porcelain` (`retained_dirty`);
  3. no unpushed/unmerged orphan commits (`retained_unpushed`);
  4. canonical path strictly inside authorized `worktree_base_dir` without symlink escape (`path_escape`).
- When a `nession_managed` worktree is cleanly removed, the Agent invokes `WorkspaceTrustRegistry::untrust_all` (retaining shared Claude main-repo keys).

### Existing Locations

An Existing Location is a **user-owned host directory**: a pair of an Agent identity and an absolute path.

- The Project **references** the directory; it does not own it.
- Editing or deleting a Project never clones, mutates or deletes its Existing Locations.
- An Agent does not need to be online or registered for a valid Project to persist. Online/offline is an observation, not a write precondition.
- An Existing Location is not a managed location. Provisioning, mounting and materialization belong to the separate managed-location work ([#3022](https://github.com/BestNathan/nession/issues/3022)–[#3024](https://github.com/BestNathan/nession/issues/3024)).

#### Directory discovery and validation

The create/settings form offers one shared Agent directory picker for the
row's selected Agent; it never depends on a selected or current Session, and
the Project remains a declaration of `{agent_id, path}`.

- Suggestions are the Agent's **immediate child directories** for the typed
  parent, debounced and bounded. Browse walks one level at a time, starting at
  the current path when it is readable; confirming the current directory writes
  the Agent-returned absolute path. Cancelling Browse leaves the declaration
  untouched. Manual absolute-path entry and paste always remain available.
- Verification is an observation about one `(agent_id, path)` at that moment,
  not a persisted property of the Project. A readable directory is
  **verified**. Missing paths, regular files, refused reads and malformed
  requests are **invalid** and block submitting a newly added or changed row
  until corrected. An offline Agent, unsupported Agent, timeout or transport
  failure leaves the row **unverified** and may still be saved with an explicit
  warning.
- An unchanged existing declaration is not re-blocked because its path
  disappeared; legacy locations remain editable and deletable. Saving never
  proves future readability: Session creation re-validates the actual working
  directory.
- Candidates and verification are scoped to the row's Agent, path and
  connection. Switching Agent, editing the row, removing it or reconnecting
  invalidates every in-flight answer instead of reusing another Agent's result.

The picker uses the Agent's existing read-only file service; it adds no
Project-specific filesystem API, no persisted directory inventory and no wider
host access. The effective access policy (root as anchor, OS account plus
authenticated Server session, Agent routing is not filesystem isolation) is
[architectural](../architecture/agent-file-access.md).

### Git Source

The optional Git Source declares where the work comes from and which branch or full commit SHA it intends to use. It is a declaration only: credentials, cloning and checkout are capabilities outside this slice. Validation is deterministic; an absent source is valid.

### Session defaults

Session defaults describe what a new Session created in the Project should start from. They are **desired defaults**, not a binding: the actual Session environment reconciliation remains owned by [#170](https://github.com/BestNathan/nession/issues/170). A legacy Session with no Project association remains valid.

`session_defaults.env_profile_ids` is an ordered list of **Server ENV references**. Project Settings can add, remove and reorder them; Project Detail shows that exact order and marks a reference the ENV Library no longer contains. The Project stores names only: it never copies an ENV file, its contents or its values, and an explicitly empty list is a valid declaration.

On **Project → Create Session** the user chooses one of three explicit intents ([#3649](https://github.com/BestNathan/nession/issues/3649)):

- **Use Project defaults** — inherit the Project's current ordered references;
- **Custom ENV selection** — replace them with only the ordered files the user picks;
- **No environment** — explicitly bind zero ENV files, even when the Project declares defaults.

The create request carries this as `env_selection_mode` (`inherit` or `replace`). `replace` uses `env_files` exactly, including an empty list. An absent field preserves the legacy behavior: an empty `env_files` with a Project inherits its defaults, while a non-empty selection replaces them. A missing inherited reference fails the create visibly rather than silently starting with no or different environment.

Project edits affect **future** Sessions only. A created Session owns its realized binding; editing or deleting the Project never rebinds it.

### Image reference

An optional `image_digest` is an immutable reference (`sha256:<64 hex>`) to an EROFS artifact owned by the global Image Manager. A Project never owns blob bytes, a build engine or a store. Deleting a Project removes only the declaration; globally shared content and every other Project referencing the same digest are untouched.

## Ownership map

| Concept | Nature | Owner |
|---|---|---|
| Project | Persistent declaration of resources and Session presets | Server (`server.project.*` protocol units); types in `nession-protocol`; Web/App presentation owned by [#3025](https://github.com/BestNathan/nession/issues/3025) |
| Workspace | Contextual UI/capability surface around the current work | [workspace.md](workspace.md) |
| Workspace Location | Physical realization of part of the work (Agent/provider + directory/environment) | [product-model.md](product-model.md) |
| Existing Location | A Project's reference to a user-owned Agent directory | This document |
| Session | Primary active work object; executes on one location today | [product-model.md](product-model.md) |
| Worker | Optional Project-backed or Direct reusable execution configuration template (#5770) | [../architecture/worker.md](../architecture/worker.md) |
| EROFS image / digest | Globally deduplicated artifact owned by the Image Manager | Follow-up [#3022](https://github.com/BestNathan/nession/issues/3022) |
| Agent | Infrastructure context: node-side execution endpoint | [product-model.md](product-model.md) |

There is no persistent `ProjectEnvironment` type. The Server stores the Project declaration and its Session defaults; materializing an environment is a Session-owned concern ([#170](https://github.com/BestNathan/nession/issues/170)) and a managed-location concern ([#3024](https://github.com/BestNathan/nession/issues/3024)).

## Visual presentation

This document owns the Project **semantics**. The page-level hierarchy is not a
Project-specific invention: the standalone Project destination, its settings
form and its create/settings/delete operations consume the shared
[ResourceDetail](design-system/patterns/resource-detail.md),
[ConfigurationForm](design-system/patterns/configuration-form.md) and
[OperationSurface](design-system/patterns/operation-surface.md) recipes. The
same detail/configuration grammar is used by a Session-context capability
(Sandbox Inside/Outside), which keeps its own host and navigation owner (#3137).

## Relationship to Workspace and the existing inferred locations

Workspace remains the **contextual** surface described in [workspace.md](workspace.md); it is not automatically duplicated into a persistent object per Project.

The implementation before this model inferred logical Workspace identity and Workspace Locations from Session + Agent + current-directory facts ([#739](https://github.com/BestNathan/nession/issues/739)). That inference is mapped explicitly, not silently redefined:

- a previously inferred location becomes an **Existing Location** only when a user explicitly declares `{agent_id, path}` on a Project;
- a Session without a Project keeps working and remains a valid Session;
- the Web/App may present Project information in Session context, but Project is not a required parent of Session navigation.

Workspace can therefore be understood as the current contextual projection over one or more explicitly declared Projects, Sessions and locations. It does not become a second persisted Project copy.

## API and persistence boundary

The Server is the owner of Project persistence, identity and authorization:

- `server.project.create`, `.list`, `.get`, `.update`, `.delete` are versioned Protocol Units;
- `update` is a whole replacement of the mutable declaration, so an edit cannot silently leave a stale location or source behind;
- identity shape, URL/ref, path, agent-id, digest and bounds validation is canonical in `nession-protocol` and reused by consumers;
- reads and writes require an authenticated client;
- list and detail reads work with zero Sessions and no selected Agent;
- deletion removes only the declaration — it never cascades to Sessions, user-owned directories or shared image content.

Project navigation, Sidebar/App entry points, row actions and the standalone detail view belong to [#3025](https://github.com/BestNathan/nession/issues/3025).

## Non-goals

- No EROFS store, build engine or blob ownership in Project.
- No Sandbox Policy implementation ([#2681](https://github.com/BestNathan/nession/issues/2681)).
- No automatic scheduler.
- No GitHub credentials integration.
- No mandatory Sessions-by-Project grouping.
- No new WorkContract hierarchy ([#2541](https://github.com/BestNathan/nession/issues/2541)).
