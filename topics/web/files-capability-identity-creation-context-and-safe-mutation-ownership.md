---
title: "Files capability identity, creation context and safe mutation ownership"
description: "Agent-host Files is source-scoped: a FileRef names its provider, creation freezes one destination when the form opens, Terminal references resolve against the Session CWD at activation time, and mutations refuse silent overwrites or stale writes instead of trusting a path alone; the file root is a browse anchor, not an isolation boundary, and explicit-Agent directory discovery inherits that policy"
topic: web
categories: ["app", "files", "media", "ownership", "presentation", "protocol", "safety", "web"]
status: verified
created_at: 2026-11-05T10:32:06Z
updated_at: 2026-12-28T01:49:13Z
sources: ["https://github.com/BestNathan/nession/issues/2751", "https://github.com/BestNathan/nession/pull/2771", "https://github.com/BestNathan/nession/blob/9230d49c3a3ae51e5cfe9f3c4551743135486950/docs/design/design-system/patterns/file-workspace.md", "https://github.com/BestNathan/nession/blob/9230d49c3a3ae51e5cfe9f3c4551743135486950/crates/nession-protocol/src/contracts/file/v1.rs", "https://github.com/BestNathan/nession/blob/9230d49c3a3ae51e5cfe9f3c4551743135486950/crates/nession-agent/src/fs/ops.rs", "https://github.com/BestNathan/nession/blob/9230d49c3a3ae51e5cfe9f3c4551743135486950/web/src/capabilities/files/model/fileRef.ts", "https://github.com/BestNathan/nession/blob/9230d49c3a3ae51e5cfe9f3c4551743135486950/web/src/capabilities/files/model/createTarget.ts", "https://github.com/BestNathan/nession/blob/9230d49c3a3ae51e5cfe9f3c4551743135486950/web/src/capabilities/files/hooks/useFileViewer.ts", "https://github.com/BestNathan/nession/issues/2876", "https://github.com/BestNathan/nession/pull/2909", "https://github.com/BestNathan/nession/blob/abeebc119fde48de10befb24a596fa8d8a97fed2/web/src/shared/file-viewer/FileContentViewer.tsx", "https://github.com/BestNathan/nession/blob/abeebc119fde48de10befb24a596fa8d8a97fed2/web/src/shared/file-viewer/presentation.ts", "https://github.com/BestNathan/nession/blob/abeebc119fde48de10befb24a596fa8d8a97fed2/web/src/capabilities/files/components/FileViewer.tsx","https://github.com/BestNathan/nession/issues/3187","https://github.com/BestNathan/nession/pull/3230","https://github.com/BestNathan/nession/blob/02eee2f7e655c81b8d05d5b4885e8966e44f92f6/web/src/app/workspace/terminalFileReference.ts","https://github.com/BestNathan/nession/blob/02eee2f7e655c81b8d05d5b4885e8966e44f92f6/web/src/product/terminal/workspaceFileLinks.ts","https://github.com/BestNathan/nession/blob/02eee2f7e655c81b8d05d5b4885e8966e44f92f6/web/src/app/experiences/web/FilesWebLayout.tsx","https://github.com/BestNathan/nession/blob/02eee2f7e655c81b8d05d5b4885e8966e44f92f6/web/src/capabilities/files/hooks/useFileViewer.ts","https://github.com/BestNathan/nession/blob/02eee2f7e655c81b8d05d5b4885e8966e44f92f6/web/src/capabilities/files/README.md","https://github.com/BestNathan/nession/blob/02eee2f7e655c81b8d05d5b4885e8966e44f92f6/docs/architecture/terminal-engine.md", "https://github.com/BestNathan/nession/issues/4869", "https://github.com/BestNathan/nession/pull/4901", "https://github.com/BestNathan/nession/blob/d1ca2b7be4b2435ff9f7ddea05cec9b643d4266f/docs/architecture/agent-file-access.md", "https://github.com/BestNathan/nession/blob/d1ca2b7be4b2435ff9f7ddea05cec9b643d4266f/crates/nession-agent/src/fs/sandbox.rs", "https://github.com/BestNathan/nession/issues/4877", "https://github.com/BestNathan/nession/pull/5734", "https://github.com/BestNathan/nession/blob/ce544a322a5244719144fb01db7633807cdb6bc6/web/src/capabilities/files/model/terminalFileReference.ts", "https://github.com/BestNathan/nession/blob/ce544a322a5244719144fb01db7633807cdb6bc6/web/src/capabilities/files/referenceContribution.tsx", "https://github.com/BestNathan/nession/blob/ce544a322a5244719144fb01db7633807cdb6bc6/web/src/capabilities/files/components/FilesReferenceView.tsx"]
---

# Files capability identity, creation context and safe mutation ownership

## Decision

Files is a **source-scoped capability**, not a path browser over one implicit
host. A file reference is `{sourceId, path}`; the path means nothing outside the
`FileSource` that produced it. The client resolves a source from the active
Session's agent transport (`FilesPlugin`/`FileOps`), names it explicitly, and
renders an unavailable state when no provider exists. It does not fall back to
the host, to another Session, or to a stale provider when the source changes.
The committed design owner is
[file-workspace.md](https://github.com/BestNathan/nession/blob/9230d49c3a3ae51e5cfe9f3c4551743135486950/docs/design/design-system/patterns/file-workspace.md).

Presentation is not Files-owned. `shared/file-viewer/FileContentViewer` owns the
raw source surface, the Markdown/JSON/JSONL previews and the image/video/audio/PDF
leaves, and `resolveFilePresentation` is the one policy shared with Git Changes.
Files supplies the read content, its explicit edit callback and the platform
editor component; it retains `FileOps`, chunked loading, revisions, dirty state,
conflict handling and the guarded write. The viewer is read-only by default; the
only mutable path is the callback Files passes while its own Edit action is
active. The shared presentation layer performs no file or provider I/O.

Creation and upload have **one captured destination per operation**. When the
form opens, resolution order is: the right-clicked entry (a directory is
itself, a file is its parent), then the selected entry (same rule), then the
active entry, then the browser's current directory. The destination is frozen
for that operation and shown before submit; a later selection or browse change
does not redirect a form already being filled. The App applies the same rule to
its pushed directory: folder actions explicitly name the pushed folder, and a
successful create reveals the untouched target in that parent.

Editing is **read first**. A file opens in a viewer with an explicit Edit
action; content, dirty state and the revision it was loaded at are owned by the
viewer instance. Saving sends that revision, and the agent refuses the write if
the file changed after the read. The client turns that refusal into a choice
between reloading the newer content and explicitly overwriting it, preserving
the local edit while the choice is open.

## Terminal file-reference resolution (#3187)

A Terminal reference is not a workspace-root path. The Terminal Product parser
emits `{path, line?, column?}` with UTF-16 offsets; Files owns resolving and
reading it through the active Session's bound `FileOps`/`FileSource`.

- A relative path joins `file.cwd` **at activation time** — the Session's
  current CWD, not the historical CWD of the scrollback line — after `.`/`..`
  normalization. The joined path uses the source's own convention.
- An absolute path stays absolute on the same bound source and is never
  stripped into a workspace-relative path.
- Resolution lists the referenced parent and requires exactly one entry match
  by the normalized path or the source's `full_path` spelling (the same
  directory can be spelled `/tmp/...` vs `/private/tmp/...`). Missing,
  directory, ambiguous and unavailable sources are surfaced as failures; there
  is no basename scan, fuzzy search or silent first match.
- The handoff opens source/raw for a located preview, clamps an out-of-range
  line/column to the document end, and repositions the mounted viewer when the
  same file is activated at another location. With no FileOps provider the
  focus is retired and the capability shows its explicit unavailable state.
- Acting on a link is not Terminal input: it sends no PTY bytes, so a
  read-only observer can open a permitted file.

The Terminal side of the contract — recognition and tap/cell targeting — is
recorded in
[Web terminal emulator engine and component ownership](../terminal/web-terminal-emulator-engine-and-component-ownership.md#file-reference-link-activation-3187).

**#4877 canonical ownership update (PR [#5734](https://github.com/BestNathan/nession/pull/5734), `ce544a322a5244719144fb01db7633807cdb6bc6`):**
`resolveTerminalFileReference`, `joinTerminalFileReference`, and
`sourceParentDirectory` moved into the canonical capability owner
`web/src/capabilities/files/model/terminalFileReference.ts` (re-exported by
`web/src/app/workspace/terminalFileReference.ts`). `filesReferenceContribution`
and `FilesReferenceView` resolve lazily only when selected, verify home-relative
`~/...` targets via exact parent `listDir` (never basename search), keep a
bounded 2 KiB preview, and disable `Open in Files` on failed or unavailable
targets (including `#3414` root-CWD negatives). When handing off an already
source-canonical path into Workspace, `FilesReferenceView` sets `resolved: true`
on `ReferenceWorkspaceTarget` / `CapabilityFocus` so `useFilesWebFocusHandoff`
and `useAppFilesFocusHandoff` skip `getCwd` re-join while still running exact
parent `listDir` verification.

## Mutation contract

The file contract grows three additive optional guards (serde defaults keep old
peers working):

- `create_only` on write and directory creation;
- `no_replace` on rename;
- `expected_revision` on write, with the current revision returned by reads
  and writes.

The Agent is the writer for its host view, so one per-Files mutation lock makes
"check the expected state, then replace" a single decision instead of two that
a concurrent request can interleave. Create-only uses a hard link (falling back
to `create_new`) so the destination is reserved atomically; rename checks the
destination with `symlink_metadata` and refuses; a write whose expected revision
no longer matches, or whose file was removed, is an `already_exists`/`conflict`
error rather than a silent overwrite. The wire error prefixes are stable and
the client classifies them into actionable messages.

The Agent's path sandbox root (its configured file root, which follows
`default_working_dir`) is a **browse root**, not a Sandbox policy. Absolute
paths outside it are deliberately reachable for terminal parity, so this
capability must never present the root as an isolation boundary. Sandbox
policy, mounts, capabilities and unsupported-backend failures remain #2681's.

The same resolver owns the effective access policy for every Agent file read,
including the read-only `agent.directory.list/v1` directory operation added
for Project Existing Locations (#4869):

- absolute paths, `..` and outside-root symlinks are resolved as given; the
  effective authorization is the Agent process's host account plus the
  authenticated Server session that reached it;
- `agent_id` selects **which Agent answers**, not a per-Agent filesystem
  sandbox. Two Agents running as the same host account can read each other's
  absolute paths, so routing exclusivity is proven with distinguishable
  answerers, not by path isolation; and
- directory discovery is immediate-children only, directories only, bounded
  (default 200, max 500, 10,000-entry scan cap with explicit `truncated`), and
  performs no recursion, content read, `mkdir` or mutation. The Server refuses
  a malformed answer rather than filtering it, and an Agent without the
  manifest unit is `unsupported` rather than silently timed out.

The canonical current policy is
[Agent file access policy](https://github.com/BestNathan/nession/blob/d1ca2b7be4b2435ff9f7ddea05cec9b643d4266f/docs/architecture/agent-file-access.md).
A future root-only file policy would be a visible contract change, not an
implicit UI expectation.

## Byte/text boundary

Chunked reads advance the request offset by the raw byte count the Agent
returned, never by the decoded JavaScript string length. A streaming
`TextDecoder` carries a UTF-8 sequence split across chunks into the next chunk,
and an empty non-final chunk fails closed instead of spinning or truncating.
Large files stay explicitly read-only rather than pretending a guarded save is
available.

## Evidence

- Requirement: [#2751](https://github.com/BestNathan/nession/issues/2751);
  implementation PR [#2771](https://github.com/BestNathan/nession/pull/2771).
- Shared presentation: [#2876](https://github.com/BestNathan/nession/issues/2876),
  implementation PR [#2909](https://github.com/BestNathan/nession/pull/2909);
  Files' edit/save lifecycle and the shared viewer's cross-consumer ownership
  are covered by the same Cases and the shared ownership test.
- Exact merged staging commit: `9230d49c3a3ae51e5cfe9f3c4551743135486950`.
- Source-aligned Acceptance Cases: SC-01 identity/resolver, SC-02 Web creation
  context, SC-03 App pushed-directory/read-first/unsaved guard, SC-05 split
  UTF-8 chunks, SC-06 flows/docs/labels, and the staging SC-04 real-Agent RPC
  create-only/no-replace/stale-revision proof.
- New browser E2E `files-context-create` exercises the Web/App flows against
  the canonical fixture; the fixture FileOps is a mutable in-memory file system
  with real revisions so the conflict path is executable without a network.

## Limits / when to revisit

This is not Sandbox isolation, and the mock/prototype is not production
evidence. Cross-source move/copy, global search, resumable uploads and server-
side authorization remain out of scope. Revisit if Files gains a second
concurrent writer path outside the Agent, if a source can be retargeted without
a provider change, or when #2681 ships a real SandboxPolicy view that Files must
consume rather than the current browse-root convention.

### Related knowledge

- [Nession Sandbox policy and execution isolation architecture](../engineering/nession-sandbox-policy-and-execution-isolation-architecture.md) — the Sandbox owner; Agent-host Files is not that policy.
- [Git Changes read-only worktree preview and repository-scoped file read authority](git-changes-read-only-worktree-preview-and-repository-scoped-file-read-authority.md) — a separate Session/repository-bound read for Git rows; it does not inherit this browse-root authority.
- [Project declaration and Workspace location ownership](../engineering/project-declaration-and-workspace-location-ownership.md) — Existing Locations consume this Agent browse-root and read-only directory authority for Agent-scoped discovery and observational validation.
