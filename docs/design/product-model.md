# Product Model

> Upstream: [`VISION.md`](../../VISION.md) → [`PRINCIPLE.md`](../../PRINCIPLE.md) → [1.x product target](../product/1.x.md)

Nession is an **intelligent workspace** that makes work continuous across devices, environments, and compute nodes.

The current implementation is built around remote tmux-backed Sessions, but tmux, a single Agent, or a single remote directory must not become the permanent product boundary. The product model should preserve a stable user-facing mental model while the underlying execution topology evolves.

## Core model

```text
Project                                 DECLARATION
├── Git Source (optional)
├── Existing Locations {agent_id, path}
├── Session defaults (optional)
└── EROFS image digest reference (optional)

Logical Workspace                       CONTEXTUAL DEPTH
      │
      ├── Workspace Location A ── Agent / provider ── directory / environment
      │          │
      │          └── Session(s)
      │                 │
      │                 ├── Terminal
      │                 └── contextual capabilities
      │
      └── Workspace Location B ── Agent / provider ── directory / environment
                 │
                 └── Session(s)
```

Project declares work resources and Session presets; Workspace remains the
contextual UI/capability surface around the current work. Neither is a
mandatory parent of the other.

### Project

A Project is a first-class, long-lived **declaration** of work resources and Session presets. It is not an Agent, a Sandbox, an EROFS image, a Workspace, or a persistent `ProjectEnvironment`.

A Project can exist with no Agent and no Git source. Its unified **Project Locations** (`loc-<uuid>`, #5787) cover both user-owned `Existing` host directories and Agent-owned `Managed` persistent/EROFS Overlay workspaces (never exposing Managed host cache paths). Sessions bind to a specific `location_id` and checkout mode (`direct | worktree`, with `Worktree 1:N Session` and 4-gate safe cleanup) via incarnation-fenced `SessionWorkspaceBinding`, providing the durable workspace anchor consumed by Work (#2541), Worker (#5770), and Timer (#5771). Editing or deleting a Project never deletes `Existing` host bytes or worktrees. Optional Session defaults describe what a new Session should start from, while the actual environment binding remains Session-owned. An optional image digest references globally shared EROFS content without owning its bytes.

Project is a first-class selectable resource in the navigation layer, with a standalone detail independent of any selected Session. It is not a mandatory navigation parent. See [project.md](project.md) for the canonical ownership map and the explicit mapping of previously inferred Workspace Locations.

### Workspace

A Workspace is the logical context of a piece of work.

It is broader than a file browser and broader than one Agent directory. A Workspace may initially map to one physical directory, but the model must allow the same logical work to span multiple locations and execution environments over time.

Workspace answers questions such as:

- what resources belong to this work;
- which environments or locations participate in it;
- which capabilities are available or relevant here;
- what state exists beyond the currently active Session.

See [workspace.md](workspace.md).

A **managed Agent Workspace** is a distinct Agent-local resource: a durable,
named directory the Agent owns and can reuse across Sessions. It is not the
logical Workspace above, a Project, an EROFS image or a Sandbox execution. The
logical Workspace may use one; its inventory and lifecycle are owned by the
Agent Workspace Manager (#3407, [agent-workspaces.md](../architecture/agent-workspaces.md)).

### Workspace Location

A Workspace Location is a physical realization of part of a Workspace: for example a directory on a local machine, a remote development host, a sandbox, or another execution environment.

A location may be reached through a Nession Agent or another future provider. "Local" and "remote" are properties of locations, not separate product models.

### Session

A Session is the primary active work object users create, return to, and switch between.

Today a Session is normally backed by tmux and executes on one Workspace Location. Conceptually it carries enough context to answer where the work is running and which Workspace it belongs to, without requiring the user to navigate through infrastructure first.

A Session may run any terminal workload: shells, TUIs, Claude Code, Codex, OpenCode, editors, operational tools, and others.

A Session may **declare one parent Session** when it is created. The
association is optional, immutable for that incarnation, and caller-declared:
it is context about how the work started, never an authority, permission or
ownership transfer. It does not make the parent a navigation taxonomy or an
Agent-level hierarchy; the ordinary Session list stays flat and work-first.
A declared reference is an exact `(session_id, instance_id)` pair, so a
same-name replacement is never mistaken for the original parent. See
[../architecture/session-parent.md](../architecture/session-parent.md).

A Session may also be launched from a reusable **Worker** execution template
(`worker-<uuid>`), recording durable launch provenance (`worker_id`,
`worker_revision`, and optional pure-reference `work_ref`) without coupling
live Session lifetime to the template. See
[../architecture/worker.md](../architecture/worker.md).

### Terminal

Terminal is the primary live interaction surface for the current Session implementation.

It should dominate the working surface while it is the user's current work, but "Terminal-first" is a downstream product/interaction decision rather than the top-level Vision. Nession can add richer contextual interaction around the terminal without turning the terminal into a container for permanent chrome.

References appearing in Terminal output (paths, URLs, OSC 8 hyperlinks, and
capability-recognized identifiers) are **aggregate Session-scoped discoveries**,
not objects presumed to exist. Common syntax recognition and autonomous
capability recognition converge into the same `SessionReferenceStore` (bounded,
frontend-derived, isolated per Session instance/agent/source/sandbox/repo) and
disclose through Nession's Hover Picker (Web) and Capsule References Peek
(Web/App) without hijacking terminal clicks or PTY mouse reporting (#4877).

### Agent

An Agent is infrastructure context: a node-side connection, capability, and execution endpoint.

It may manage tmux-backed Sessions, expose filesystem or environment capabilities, and participate in Workspace Locations. Agent identity and health remain observable when useful, but Agent should not become the default navigation parent for the user's work.

### Capability

A Capability is functionality that Nession itself or an extension can contribute to a Session, Workspace, or environment.

Examples include Files, Git, Claude Code integration, commands, preview, processes, environment management, Kubernetes, or database tools.

A useful generic lifecycle is:

```text
unavailable -> available -> relevant -> active
```

This lifecycle is a product-state vocabulary, not a requirement for one specific detection implementation.

- **unavailable** — the environment cannot provide the capability; it should not occupy UI.
- **available** — the capability exists and may be discoverable where useful.
- **relevant** — the current Workspace or Session gives the capability a reason to gain presence.
- **active** — the capability is participating in the current work and may surface directly in the Session interaction layer.

Lifecycle state is independent from **disclosure depth**. The same capability may be active while nothing of it is shown, or relevant while the user explicitly opens a Peek.

```text
Dormant -> Peek -> Workspace
```

Terminal owns the lightweight current-work projections; Workspace owns the rich capability surface. Deepening must preserve Session / Workspace / location / resource context rather than reopening a generic feature homepage.

See [capability-emergence.md](capability-emergence.md).

Extensions contribute capability and state; Nession owns how that presence is integrated into the product experience. See [`PRINCIPLE.md`](../../PRINCIPLE.md).

## Product relationship

The current downstream product model can be summarized as:

> **Session is the primary active work object. Terminal is the primary live surface today. Workspace provides contextual depth around the work. Project is a persistent declaration of resources and Session presets, not a mandatory navigation parent. Agent and execution topology are infrastructure context. Capabilities emerge according to relevance and activity.**

This summary is intentionally downstream from the root Vision and Principles. If the implementation changes, the Vision should not need to change with it.

## Domain state dimensions

Infrastructure connectivity, Session lifecycle, client attachment, and Session activity are independent dimensions. Do not collapse them into a single `session.running` / `session.failed` state.

```text
Agent / location connectivity
├── online
├── connecting
├── reconnecting
├── offline
└── error

Session state
├── active
├── exited
└── unknown

Attachment state
├── attached
├── attaching
├── detached
└── failed

Session activity (capability-reported work, #3800)
├── working
├── idle
└── unknown
   attention (orthogonal): input_required
```

For example, an Agent may be offline while a tmux Session still exists remotely. The product should present an infrastructure reachability problem without falsely claiming that the work itself has disappeared.

The same independence applies in the other direction: a Session can be exited while an Agent remains online, and a client can be detached from an active Session without implying infrastructure failure.

Activity is likewise not derived from those dimensions: a detached browser, a quiet terminal, or a foreground process name does not make work `working`, and absent evidence is `unknown`, never `idle`. The capability that owns the workload interprets it; `attention: input_required` is an orthogonal signal, not a fourth activity value. [`../architecture/session-activity.md`](../architecture/session-activity.md) owns the runtime rules.

## AI and tool semantics

Nession does not require every workload to adopt an AI-chat domain model.

Conversation, tool-call, plan, or task semantics are therefore **not universal core objects** merely because a coding agent can run in a Session. However, an extension may expose structured state for a specific capability when that state improves the current work experience.

For example, a Claude Code integration may expose its current conversation, status, history, or actions as contextual capability data. That does not make Claude Code the product model, and it does not require ordinary shell Sessions to pretend they are conversations.

This boundary allows Nession to stay workload-agnostic at the core while still becoming substantially more intelligent around workloads it can understand.

## Current implementation versus target model

Project is now a first-class persisted declaration owned by the Server (backend contract #3021); Web/App presentation and Session-creation integration belong to #3025. Logical Workspace identity and Workspace Locations may still be inferred from Session, Agent, and current-directory information rather than represented as complete first-class persisted entities.

That is an implementation stage, not a reason to redefine Workspace permanently as "the tools beside one Session". A Session without a Project association remains valid. Lower-level code and migration documents should move toward this model incrementally, mapping inferred locations explicitly rather than silently redefining them.

## Shared semantics, specialized interaction

Web and App share these concepts while specializing presentation and navigation:

- Web: [interaction/web.md](interaction/web.md)
- App: [interaction/app.md](interaction/app.md)