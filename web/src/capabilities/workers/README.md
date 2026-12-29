# Workers Capability (`web/src/capabilities/workers`)

Implements the Worker V1 (#5770) Web/App capability surface and reusable `#2541`
Work dispatch entry point.

## Ownership

- **Transport plugin**: `WorkerPlugin.ts` (`workersApi`), speaking the generated
  `server.worker.{create,get,list,update,delete,run}` v1 contracts and
  subscribing to `server.workers.changed`.
- **Domain model**: `model.ts` (drafts, validation, `composeWorkerPromptPreview`
  mirroring `PromptComposer`). Intentionally excludes `model` and `account_ref`
  because `#170` ENV owns them.
- **State / refresh**: `hooks/useWorkers.ts` uses `platform/refresh`
  (`usePullRefresh`) with `30_000ms` interval, foreground/reconnect triggers,
  and push invalidation.
- **UI**: `WorkerListView`, `WorkerDetailView` (`ResourceDetail`),
  `WorkerForm` (`ConfigurationForm`), `WorkerRunDialog` / `WorkerRunBody`
  (`OperationSurface`), and `WorkerDispatchTrigger`.

## Cross-capability dependencies

- `capabilities/git` imports `WorkerDispatchTrigger` from the public barrel
  `@/capabilities/workers` to expose "Dispatch with Worker" inside the live
  GitHub Issue reader (`GithubIssuesView.tsx`).
- `#2541` `WorkDispatchPanel` can mount the same `WorkerDispatchTrigger` when
  merged.
