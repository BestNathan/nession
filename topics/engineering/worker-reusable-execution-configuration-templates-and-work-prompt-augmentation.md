---
title: "Worker reusable execution configuration templates and Work prompt augmentation"
description: "Server-owned Worker V1 configuration blueprints (worker-<uuid>) with durable CAS revision, optional Project|Direct targeting, ENV-owned model/account boundaries (#170), canonical PromptComposer with pure-reference #2541 Work context augmentation, unified WorkerLauncher over canonical Session creation, non-cascading delete, and Web/App Workers + Work dispatch integration"
topic: engineering
categories: ["architecture", "protocol", "server", "web", "agent", "storage", "security"]
status: verified
created_at: 2026-12-29T14:06:28Z
updated_at: 2026-12-30T03:09:19Z
sources: ["https://github.com/BestNathan/nession/blob/77e21a30f66a6cf610179ca4fa159ae6074bc07a/docs/architecture/worker.md", "https://github.com/BestNathan/nession/blob/77e21a30f66a6cf610179ca4fa159ae6074bc07a/crates/nession-protocol/src/contracts/worker/v1.rs", "https://github.com/BestNathan/nession/blob/77e21a30f66a6cf610179ca4fa159ae6074bc07a/crates/nession-server/src/db/migration/m023_workers.rs", "https://github.com/BestNathan/nession/issues/5770", "https://github.com/BestNathan/nession/pull/5779"]
---

# Worker reusable execution configuration templates and Work prompt augmentation

## Decision

A **Worker** (`worker-<uuid>`) is a reusable, Server-owned execution
configuration template with durable `revision` compare-and-swap (CAS). It is
not a persistent daemon process, an `Agent` (host node), or a `Session` (live
work incarnation).

- **Optional Project (`WorkerTarget`).** Targets are mutually exclusive:
  `project { project_id, agent_id?, path? }` vs `direct { agent_id, working_dir }`.
  `env_selection` is `inherit_project` (valid only on `project` targets,
  reusing `#3649` semantics) or `replace { env_files }`. `inherit_project` on
  a `direct` target fails closed.
- **ENV owns model, account, and credentials (`#170`).** `WorkerDefinition`,
  create, update, JSON Schema (`additionalProperties: false`), SQLite, and Web
  forms omit `model` and `account_ref` and reject them fail-closed
  (`error_kind: "forbidden_field"`).
- **Canonical `PromptComposer` and pure-reference `#2541` Work context.**
  `base_prompt` supports an optional `{{work}}` placeholder. When a `work_ref`
  (`native` or `github_issue`, accepting both `<owner>/<repo>#<n>` shorthand
  and `#2541` canonical `<host>/<owner>/<repo>#<n>`) is supplied, live Work
  context is resolved ephemerally without caching external Work bodies, titles,
  states, or URLs in SQLite; `{{work}}` is substituted in place (or
  `## Work Context` is appended), and optional `extra_prompt` is appended last
  under `## Additional Instructions`. Missing, invalid, or offline `work_ref`
  fails closed (`work_unresolvable`) before creating any Session.
- **Unified `WorkerLauncher`.** Delegates Session creation to
  `ConnectionHandler::create_with_project_context` so real resolved working
  directories, `#170`/`#3649` ENV snapshots, Sandbox launch barriers
  (`SandboxPolicyCatalog::resolve_for_worker`), durable `worker_provenance` on
  `WebSessionInfo` / `server.session.list`, configured `provider_id`
  (`claude-code | codex | agy`) + `launch_mode` (`managed_acp | interactive_tui`),
  and automatic `#2541` `work_session_bindings` apply uniformly.
  `Box::pin` isolates both `WorkerLauncher::launch` / `create_with_project_context`
  and `server_routes!` arms for debug stack headroom.
- **SQLite ownership and non-cascading delete.** `m023_workers` creates only
  `workers` and `worker_session_provenance` (reusing `#2541`'s `m022_work_v1`
  as the single owner of `native_works` and `work_session_bindings`). Deleting
  a Worker removes only its `workers` row with zero cascade to Projects, Works,
  Sessions, provenance, or bindings.

## Context and evidence

- Delivered in PR #5779 (`77e21a30f66a6cf610179ca4fa159ae6074bc07a`) for
  Requirement #5770 after integrating `#2541` Work V1 (`e1ddaa60f9`).
- Protocol & handlers: `server.worker.{create,get,list,update,delete,run}` v1
  plus `server.workers.changed` notification and `ResourceKey::Worker`.
- Web/App UI: `web/src/capabilities/workers/` (`ResourceDetail`,
  `ConfigurationForm`, `OperationSurface` recipes), reusable
  `WorkerDispatchTrigger` mounted in both `#2541`'s `WorkBindingsSection.tsx` /
  `WorkDetailView.tsx` and the live `GithubIssuesView.tsx` reader, and
  reviewed Linux compact visual baseline (`web-compact-workspace-linux.png`,
  blob `052e7139ed05f9ae13468493341e0a52f3d23195`).
- Verified by `nession-protocol` (`8/8`), `nession-server` worker + managed
  session + integration tests, `nession-mcp` (`268/268`), `rust-clippy`,
  `rust-test-unit`, `rust-test-integration`, `rust-coverage`, `web-coverage`,
  `E2E / Tests` (`261/261`, `project-session-binding` `5/5`,
  `project-session-create` `12/12`), and PR Acceptance (`SC-01..SC-08` `8/8` Pass).

## Related knowledge

- [Project declaration and Workspace location ownership](project-declaration-and-workspace-location-ownership.md)
  owns the optional Project declaration, Existing Locations, and Session
  defaults referenced by `WorkerTarget::Project` and `inherit_project`.
- [Session environment binding and effective observation](session-environment-binding-and-effective-observation.md)
  owns `#170` model selection, account selection, credentials, and ENV
  snapshots consumed by Workers.
- [Work V1 pure-reference multi-source Work capability and Session bindings](work-v1-pure-reference-multi-source-work-capability-and-session-bindings.md)
  owns `m022_work_v1` (`native_works`, `work_session_bindings`) and the Work UI
  that mounts `WorkerDispatchTrigger`.
- [Timer multi-execution architecture and end-to-end lifecycle](timer-multi-execution-architecture-and-end-to-end-lifecycle.md)
  consumes `WorkerDefinition`, `PromptComposer`, and `WorkerLauncher` through
  `worker_execution` v1 with Server-side materialization and `follow_latest` /
  `pinned` revision semantics (`#5771`, PR `#5783`).

## Limits / when to revisit

- Timer multi-execution integration (`worker_execution` vs
  `session_submit_execution`) is now delivered in `#5771` / PR `#5783`; see
  [Timer multi-execution architecture and end-to-end lifecycle](timer-multi-execution-architecture-and-end-to-end-lifecycle.md).
  Agent-local Run Timeline and on-demand Execution Logs remain tracked
  separately in `#5773`.
- Worker V1 does not cache external GitHub Issue text locally; offline or
  missing GitHub session sources fail closed rather than falling back to stale
  data.
- Revisit `WorkerDispatchTrigger` / `WorkBindingsSection` if `#5771` adds
  scheduled Worker executions or batch Work dispatch.
