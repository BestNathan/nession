# Worker V1 Architecture

**Worker** (`worker-<uuid>`) is a Server-owned, reusable execution configuration
template with durable revision compare-and-swap (CAS) and optional Work prompt
augmentation (#5770).

A Worker is a **configuration blueprint**, not a persistent daemon process, an
Agent (host node), or a Session (live work incarnation).

## Ownership boundaries

| Concept | Owns | Does NOT own |
|---|---|---|
| **Worker** (#5770) | Reusable execution template (`target`, `env_selection`, `sandbox_profile`, `permission_scope`, `provider_id`, `launch_mode`, `base_prompt`, `cleanup_policy`, `default_timeout_seconds`, `revision`) | Model/account/credentials, schedule triggers, external Work bodies, live Sessions |
| **ENV** (#170 / #3649) | Model selection, account selection, and API credentials | Worker prompts or schedule rules |
| **Project** (#3021) | Optional resource declaration, Existing Locations, Session defaults, and optional `sandbox_policy_ref` | Direct Worker execution directories |
| **Work** (#2541) | Pure-reference task identity (`native` or `github_issue`) and M:N `Work <-> Session` bindings | Cached external GitHub Issue bodies |
| **Timer** (#3807 / #5771) | Trigger schedule, placement, and run history (follow-up #5771 adds `worker_execution`) | Duplicate inline Worker execution settings |

### Strict exclusion of `model` and `account_ref`

`WorkerDefinition`, `WorkerCreatePayload`, and `WorkerUpdatePayload` declare
`#[serde(deny_unknown_fields)]` (emitting JSON Schema
`"additionalProperties": false`) and explicitly omit `model` and
`account_ref`. Server handlers also scan raw JSON payloads via
`reject_forbidden_worker_fields` and return `error_kind: "forbidden_field"`
directing callers to `#170` ENV bindings.

## Optional Project (`WorkerTarget`) and ENV selection

- `WorkerTarget::Project { project_id, agent_id?, path? }` resolves to a
  declared Existing Location of that Project (failing closed if missing or
  ambiguous). Both `InheritProject` and `Replace { env_files }` are permitted.
- `WorkerTarget::Direct { agent_id, working_dir }` targets an Agent and
  absolute directory directly without requiring a Project.
  `WorkerEnvSelection::InheritProject` fails closed on `Direct` targets.

## Canonical `PromptComposer`

`crates/nession-server/src/worker/prompt_composer.rs` is the single canonical
prompt composer shared across manual runs, `#2541` Work dispatch, and `#5771`
Timer `worker_execution`:

1. When `work_ref` is supplied, `WorkContextResolver` fetches live context
   (`native_works` when present, or live Agent `github.issue-detail` for
   `github_issue`) purely in memory — external bodies are never persisted in
   SQLite.
2. Unresolvable, malformed, or offline Work references fail closed with
   `work_unresolvable` **before** any Session is created.
3. `PromptComposer::render_work_context` renders `## Work Context` Markdown.
4. If `base_prompt` contains `{{work}}`, it is substituted in place; otherwise
   `## Work Context` is appended to `base_prompt`.
5. When `work_ref` is omitted, `{{work}}` is stripped cleanly.
6. Non-empty `extra_prompt` is appended last under
   `## Additional Instructions`.

## Unified `WorkerLauncher`

`crates/nession-server/src/worker/launcher.rs` delegates Session creation to
the canonical `ConnectionHandler::create_with_project_context` pipeline:

1. Validates target, `#170`/`#3649` ENV selection mode, and Sandbox launch
   barrier (`SandboxPolicyCatalog::resolve_for_worker` for Direct or
   non-conflicting Worker `sandbox_profile`; refuses overriding a Project's
   declared `sandbox_policy_ref`).
2. Resolves live Work context (if requested) and composes the final prompt.
3. Creates the Session via `create_with_project_context` with real resolved
   `working_dir`, ENV snapshots, Sandbox policy, and initial metadata.
4. Persists durable `SessionWorkerProvenance { origin: "worker", worker_id, worker_revision, work_ref? }`
   in `worker_session_provenance` (no FK cascade on `workers`).
5. When `work_ref` is present, records the pure-reference M:N binding in
   `work_session_bindings` (identical schema to `#2541`).
6. Enters the configured `provider_id` (`claude-code | codex | agy`) and
   `launch_mode` (`managed_acp` -> `NativeStreamJson | NativeAppServer | NativeAcp`,
   `interactive_tui` -> `ManagedPty`) via `agent.coding-agent.enter` (v2) and
   submits the composed prompt via `agent.coding-agent.submit` (v2) when the
   target Agent advertises those units.
7. Broadcasts `server.sessions.changed` with batch-loaded `worker_provenance`.

## Protocol Units (`server.worker.*` v1)

Defined in `crates/nession-protocol/src/contracts/worker/v1.rs`:

- `server.worker.create`
- `server.worker.get`
- `server.worker.list`
- `server.worker.update` (CAS `expected_revision`)
- `server.worker.delete` (CAS `expected_revision`; removes only `workers` row)
- `server.worker.run`

Notification wire: `server.workers.changed` (identity, revision, and deleted
flag only).

## SQLite Persistence (`m023_workers`)

- `workers` — reusable template definitions.
- `worker_session_provenance` — composite PK `(session_id, instance_id)`, zero
  foreign-key cascades to `workers`.
- `work_session_bindings` — `CREATE TABLE IF NOT EXISTS` matching `#2541`
  schema, storing pure references only (zero title/body/state/URL/labels
  columns).

## Web / App Surface and Work Dispatch

- Capability slice: `web/src/capabilities/workers/` (`ResourceDetail`,
  `ConfigurationForm`, `OperationSurface`, `usePullRefresh`).
- `#2541` Work dispatch integration: exports `WorkerDispatchTrigger` /
  `WorkDispatchWithWorkerProps`, currently wired into the live GitHub Issue
  reader (`web/src/capabilities/git/components/GithubIssuesView.tsx`) because
  `#2541` is still open/unmerged on `main`.
- Follow-up: `#5771` connects Timer `worker_execution` to `WorkerLauncher`.
