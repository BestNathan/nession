---
title: "Work V1 pure-reference multi-source Work capability and Session bindings"
description: "Pure-reference WorkRef model separating external source truth from Server-owned native_works and M:N incarnation-pinned work_session_bindings, live Git remote scoping via nession-github, source-isolated Workspace UI, and confirmation-gated Coding Agent dispatch"
topic: engineering
categories: ["architecture", "protocol", "server", "storage", "web", "workspace"]
status: verified
created_at: 2026-12-29T11:53:57Z
updated_at: 2026-12-29T11:53:57Z
sources: ["https://github.com/BestNathan/nession/blob/e1ddaa60f9c188a85e74b20d5e233425c54dfe85/docs/architecture/work.md", "https://github.com/BestNathan/nession/issues/2541", "https://github.com/BestNathan/nession/pull/5774"]
---

# Work V1 pure-reference multi-source Work capability and Session bindings

## Decision

Work V1 models work items under the domain name `Work` (not `WorkContract`) using a **pure-reference** boundary: external source content stays owned by its source system and is never persisted in the Nession Server database.

1. **Canonical `WorkRef` keys** (`crates/nession-protocol/src/contracts/work/v1.rs`):
   - `native`: `work_ref_kind = "native"`, `work_ref_key = "work-<uuid>"` (`native:work-<uuid>`).
   - `github_issue`: `work_ref_kind = "github_issue"`, `work_ref_key = "github.com/<owner>/<repo>#<number>"` normalized to lowercase host/owner/repo with validated positive issue number. Raw URLs and control characters (checked before trimming) are rejected.
2. **Minimal Server DB schema** (`m022_work_v1`):
   - `native_works`: Nession-owned internal Works only (`work_id`, `title`, `description`, `status`, nullable `project_id`, `created_at`, `updated_at`).
   - `work_session_bindings`: M:N bindings across all sources keyed by unique `(work_ref_kind, work_ref_key, agent_id, session_id, instance_id)` with `relation_state` (`queued | active | done`), optional `sort_order`, and optional JSON `dispatch_meta` (`{ provider_id, operation_request_id, dispatched_at }`).
   - No `ON DELETE CASCADE` on `sessions`: exited or offline Sessions preserve their bindings and render honestly alongside independent runtime state.
   - Deleting a Native Work removes only its `native` binding rows transactionally while preserving `sessions` and external bindings.
3. **Protocol & live Git remote security boundary**:
   - All 9 `server.work.*` v1 operations are registered in `crates/nession-protocol-codegen/src/catalog.rs` with generated TypeScript bindings under `web/src/generated/protocol/core/server-work-*/v1.ts` and one leaf handler per route (`server_work_*_v1.rs`).
   - `server_routes!` in `crates/nession-server/src/protocol/mod.rs` boxes each dispatched future (`Box::pin(async { $body }).await`) so adding the 9 Work arms does not overflow debug thread stacks.
   - `GithubIssueWorkAdapter` reuses `crates/nession-github` (`#1290`) read-only endpoints. Repository `{ host, owner, repo }` is derived strictly from the active Session's live Git remote; Web never passes arbitrary repository coordinates.
4. **Source-isolated Workspace capability (`work`)**:
   - Hosted inside `WorkspaceShell` / `CapabilityCapsule` with separate provider and view bindings (`document` scroll mode; no top-level route and no merged cross-source list).
   - Tabs are isolated to **Nession**, **GitHub**, and **Current Session** (reverse lookup).
   - Unreachable, cross-repo, or 404/403 external references render `DegradedWorkRefCard` with canonical ref, reason, Retry, external link, and Unbind without stale cached content or binding loss.
   - Cross-capability runtime access is injected via `web/src/app/workspace/workRuntime.ts` (`WorkspaceContext.workRuntime`) to prevent reverse imports.
5. **Flow A and Flow B dispatch**:
   - Flow A-1 supports manual bind/unbind and `relation_state` updates with duplicate incarnation refusal.
   - Flow A-2 creates a new Session and auto-binds as `active` only when creation returns a verified `instance_id`.
   - Flow B dispatches through unified Coding Agent (`#5093`) using an editable prefilled prompt requiring explicit human confirmation. Binding updates to `active` with `dispatch_meta` occur only on successful receipt (`Accepted` / `InputDispatched`); busy/refused/indeterminate outcomes fail closed without modifying bindings.

## Context and evidence

- Requirement [#2541](https://github.com/BestNathan/nession/issues/2541) and implementation PR [#5774](https://github.com/BestNathan/nession/pull/5774), squash-merged to `main` at `e1ddaa60f9c188a85e74b20d5e233425c54dfe85` (2026-12-29T11:53:31Z).
- Canonical architecture: [`docs/architecture/work.md`](https://github.com/BestNathan/nession/blob/e1ddaa60f9c188a85e74b20d5e233425c54dfe85/docs/architecture/work.md).
- Verified at PR head `5ba53d768d3c94a1a064329a97a36478bfbdf7ae` with 54/54 green checks across `CI / Quality Gate` (including `rust-clippy`, `rust-test-unit`, `rust-test-integration`, `rust-coverage`, `web-typecheck`, `web-eslint`, `web-test-unit`, `web-test-integration`, `web-coverage` >= 80%, `design-system-full`, `chrome-native-linux`, and `e2e-cli-selftest`), `E2E / Tests`, `Acceptance / Case Smoke`, and `Release / Staging Convergence`.
- `e2e/tests/browser/__snapshots__/fixture-visual-web-compact.spec.ts/web-compact-workspace-linux.png` and its pin in `e2e/tests/browser/migration-parity.json` (`d720a65f478f1a65e70e071102f9a3812d620407`) plus `e2e/helpers/uiContractMatrix.ts` reflect the added `Work` button in the Workspace `CapabilityCapsule` rail.

## Related knowledge

- [Git capability local repository and read-only GitHub hosting context ownership](../web/git-capability-local-repository-and-read-only-github-hosting-context-ownership.md) owns the live Git remote resolution and read-only `nession-github` provider reused by `GithubIssueWorkAdapter`.
- [Coding Agent Runtime integration standard](./coding-agent-runtime-integration-standard.md) owns the unified `agent.coding-agent.*` runtime contract and receipt semantics used by Flow B.
- [Project declaration and workspace location ownership](./project-declaration-and-workspace-location-ownership.md) owns the optional `project_id` declaration referenced by `native_works`.

## Limits / when to revisit

- Explicitly deferred from Work V1: immutable `WorkContract` revisions, `definition_digest`, proposal approvals, structured `WorkCriterion` verification, Feishu/DingTalk/Linear adapters, cross-source merged sorting/pagination, automatic `queued` scheduling, and CI contract parser changes.
- Revisit when adding a second external `WorkSourceAdapter`, introducing automated dispatch queues, or layering contract/criteria verification atop `WorkRef`.
