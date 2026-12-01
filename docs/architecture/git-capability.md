# Git capability: local repository and read-only GitHub hosting context

Status: this document records the **current implementation** at `main` and the
**approved Git Capability V2 target** (#4455–#4459). Sections state which is
which. A target statement is not a claim about merged behavior: it becomes
current only when its owning package lands and its own exact-SHA evidence
passes. The V2 review baseline is
[`6fb8fe59`](https://github.com/BestNathan/nession/tree/6fb8fe59cfa32d795fcc930bee4297184810cc84);
the baseline for Package E's measurements is `5758f9340`.

The Git capability is **one product capability** with two providers. It owns the
local repository and the hosting-provider context for that same repository; it
does not compete with Work, and GitHub is not a second top-level capability.

```text
Git capability
  ├─ Local Repository
  │    GitPlugin → git.* units → nession-git → GitCmd → git
  └─ GitHub hosting context
       githubApi → github.* units → nession-github → typed read-only client
                                  → effective Session credential
                                    (Session binding → Agent baseline)
```

## V2 package status

| Package | Issue | Owns | Status at this source |
|---|---|---|---|
| A | [#4455](https://github.com/BestNathan/nession/issues/4455) | Retire always-on invalidation; demand-driven freshness | **Current** — watcher/outbox/fanout/Web epoch removed; the legacy input is authenticated-discard-only |
| B | [#4456](https://github.com/BestNathan/nession/issues/4456) | Query budgets, coalescence, operation deadline | **Pending** — `GitCmd` still has a per-process 20 s timeout and no operation deadline |
| C | [#4457](https://github.com/BestNathan/nession/issues/4457) | Execution context and repository identity (Native/Sandbox) | **Pending** — `TmuxWorkdirResolver` still returns an active-pane cwd |
| D | [#4458](https://github.com/BestNathan/nession/issues/4458) | Mutation preconditions, resource ordering, path fidelity | **Pending** — the current snapshot/mutex/parser rules below are what run |
| E | [#4459](https://github.com/BestNathan/nession/issues/4459) | Telemetry and source-aligned knowledge | **This document + metric foundation**; SC-01/02 real-path evidence per the Issue, SC-03 knowledge publication Pending the trusted ledger |

No package is a parent gate for another; the table records what the source can
support today, not a release order.

## Ownership

- **`nession-git`** stays GitHub-agnostic. `GitCmd` is the only place a `git`
  process is spawned; it also exposes the repository context the hosting
  resolver consumes (work-tree root, current branch, upstream, configured
  remotes). There is no second Git subprocess path. Every Session-addressed
  child receives the Session's explicit Environment Binding values on top of
  the inherited Agent environment (#4080); the fixed repository-variable
  scrubs and prompt/locale policy still win over any binding.
- `GitCmd` also owns the **execution budget** (#4456): one absolute operation
  deadline (10 s local read / 30 s mutation, queue included), at most 8 child
  processes per Agent, 2 concurrent reads per resolved execution/worktree and
  32 admitted operations, all configurable under `[git]`. A request that
  exceeds a bound answers `unavailable` with `reason: busy` or
  `reason: timeout`; it does not queue without a bound. The existing runtime
  query/mutation lanes stay the transport's admission mechanism; this is the
  Agent's process budget, not a second dispatcher. Identical concurrent reads
  are coalesced in a bounded in-flight registry keyed by resolved workdir,
  environment fingerprint, unit/version and normalized parameters. The
  registry holds no result after the flight, never crosses credential scopes
  and is not a cache. `git --version` availability is cached per execution
  context/toolchain generation and invalidated on change or failure.
- Read separation: repository identity is answered by bounded Git-native ref
  queries (`branch --show-current`, `for-each-ref`, `remote -v`), never by
  `git status`. Immutable history/object reads (`git.log`, `git.commit`, and a
  commit-source `git.diff` v3) do not scan the worktree. The v3 diff successor
  makes `snapshot` optional: mutable sources still carry it before the patch;
  an immutable commit source carries none, rather than a fabricated token.
- **`nession-github`** owns GitHub host identity, remote URL parsing, the typed
  read client, authentication availability, API normalization, budgets and
  failure codes. It does not spawn git, touch tmux, or import Web/Workspace
  concepts. Its credential is selected per Session-addressed request, not
  frozen when the Agent composes the provider (#4080).
- **`nession-agent`** owns the Session's live working directory and its
  Environment Binding. It injects a `WorkdirResolver` into both providers and
  supplies the shared session environment boundary they consume; the client
  never names a path or a credential. It also composes the telemetry adapter
  below.
- **`nession-server`** only relays typed calls and enforces caller/Session
  routing. It holds no GitHub credential and does not interpret GitHub APIs.
  It owns no Git business metric; its generic WS transport metrics belong to
  the WebSocket runtime.
- **Web** presents both providers under `web/src/capabilities/git/`. The
  transport plugin `github` is not a Product Capability: there is no GitHub
  Capsule item and no global GitHub surface.
- **Telemetry** is the existing `nession_runtime::metrics` contract (#975,
  #4437): catalog, bounded labels, optional non-blocking sink. Git business
  metrics supplement it; they do not create a second exporter, collector or
  Git-specific control channel.

## Pull triggers and freshness

### Current (Package A, #4455, landed with this source)

Git is a query-oriented contextual capability, not a Stream. There is no
interval poll, filesystem watcher, background focus refresh, global
notification, or Git invalidation event. The Agent creates no always-on
repository watcher, publishes no invalidation frames and runs no Git query while
nobody is reading.

The only initial triggers are:

- opening the Git Workspace (mount / visible capability entry);
- a target change — Session, or the repository the live Session resolves to;
- a visible depth change, which reads that depth and no hidden depth;
- an explicit Refresh, which reads the visible data (including the GitHub
  surface where applicable);
- reconnect of a visible target, derived from the existing transport
  connection state — never from a synthetic Git event;
- a completed Nession-owned mutation, whose response is the authoritative
  post-attempt state (a targeted re-read only when that outcome is unavailable;
  it does not re-read every depth).

Unmounted or background Git makes no request. A change made from the Terminal is
visible at the next explicit read or re-entry; it is not pushed, and the product
must not claim live freshness. Known-good data stays on screen with an honest
refresh/error state rather than being replaced by a silent stale answer.

Protocol migration and the retained authenticated legacy input are documented
under [Legacy invalidation compatibility](#legacy-invalidation-compatibility).
The pre-removal idle volume remains recorded by the Package E baseline fixture.

## Repository identity

```text
Authorized Agent+Session → live cwd → GitCmd repository context
  → rev-parse --show-toplevel
  → branch --show-current / for-each-ref / remote -v
  → selected GitHub remote
  → { host, owner, repo, remote_name, branch? }
```

The identity path is deliberately status-free (#4456): resolving which GitHub
repository a Session addresses must not pay for a full working-tree scan. A
detached HEAD has no branch/upstream; an unborn branch has a branch and no
upstream; a branch without a configured upstream answers `None` rather than a
guessed value. The upstream query compares the **full** refname, so a tag that
shares the branch name cannot hide a configured upstream.

`branch --show-current` requires Git ≥ 2.22 (2019); the Agent packages a
current Git. On an older host the identity read answers `client_unavailable`
while the local capability continues to work from `status --porcelain=v2`; such
a host needs a Git upgrade.

Remote selection: the current branch's upstream remote if it is a valid GitHub
remote → `origin` if valid → the sole valid GitHub remote → otherwise a typed
`ambiguous_remote`/`no_github_remote` answer. A Web-selected remote is a
`remote_name` discovered by the Agent; the Agent re-resolves it on every
request. A missing/changed selection is ambiguous again rather than silently
falling back.

Supported remote forms are HTTPS and SSH, including scp-style
`git@host:owner/repo.git`. Credentials embedded in a URL are recognized and
stripped; no credential-bearing URL enters a DTO, cache key, display, log or
diagnostic. Only `github.com` is API-authorized in v1; any other host is a typed
`host_not_allowed` answer even though its host remains part of the identity.

## Execution context and identity

### Current

- `TmuxWorkdirResolver` resolves the Session's active-pane cwd on this Agent.
  `GitCmd` then spawns an Agent-host process with `-C <cwd>` and the Session's
  explicit environment overrides. This is the Native execution model.
- Sandbox execution has distinct rootfs/mount/PID/network/toolchain contexts, so
  a path alone does not identify an execution. The current Git path does not
  bind a resolved Sandbox execution handle; #4457 owns that adapter.

### Target (Package C, #4457)

- An Agent-owned resolver captures authorized `session_id`, immutable session
  instance, active pane and execution/context generation; the native or sandbox
  execution handle, cwd in that execution, effective approved environment,
  toolchain and access authority. A Web path or host environment cannot
  fabricate the context.
- A provider-owned `RepositoryContext` uses Git-native discovery inside that
  execution: worktree root, absolute `git_dir`, `common_git_dir`, index
  identity, HEAD branch/OID/upstream, remotes. Execution identity and physical
  repository identity are distinct from the user-visible path. Two sandboxes
  both using `/workspace` are never keyed by path alone.
- Native support is unchanged. An isolated execution backend that cannot safely
  run Git fails closed with an actionable typed unavailable answer; there is no
  host fallback. Actual Linux Sandbox proof uses the existing approved Sandbox
  lane and its prerequisites; it is not claimed from static review.

## Read-only API

The client implements fixed GET operations only; Web cannot supply a host,
owner, repository, path, endpoint or query parameter.

| Unit | Answer |
|---|---|
| `github.repository` | selected identity, discovered remote choices, branch, authentication availability |
| `github.issues` | bounded Issue summaries with open/closed/all filter and opaque continuation |
| `github.issue-detail` | one selected Issue's full Markdown body, metadata and canonical source URL |
| `github.pull-requests` | bounded PR summaries and the exact current-branch relation |
| `github.pull-request-detail` | one selected PR's body, head/base identity and source URL |
| `github.workflows` | bounded workflows and their latest run, scoped repository-wide or to the current branch |

PR association is identity-checked: selected repository owner/repo, PR head
repository owner/repo, and `head.ref` must all match the current branch.
Branch-name similarity is not a match. Actions run scope is explicit; a
repository-wide success is never presented as a branch success.

Details are lazy: a list response never fetches full bodies for its rows.
Issue/PR lists filter GitHub's PR-shaped Issue records inside the provider.
Comments, changed files, reviews and workflow jobs/logs are native GitHub
depth candidates, not part of this v1.

`git.diff` answers v1, v2 and v3 over the one wire. v1 is the combined
`HEAD → WORKTREE` patch (optionally a historical commit); v2 adds typed
sources and a mandatory snapshot; v3 keeps the typed sources and makes the
snapshot conditional — present for `worktree`/`staged`/`unstaged` (the three
states a mutation can act on), absent for an immutable `commit` source. A
client resolves the highest common version, so a v3-capable client still reads
a v2-only Agent, and the mutation precondition is never weakened: a mutation
still presents the token it reviewed.

## Mutation preconditions and path fidelity

### Current

- Stage/unstage/create-commit are the only writes. Each is conditional on the
  opaque snapshot the client reviewed; a mismatch returns
  `repository_changed` with the current authoritative state, and no mutation is
  applied.
- `snapshot::read` combines separate status/index/stat reads. A truncated status
  listing is reported and refused for mutation, but the snapshot is not an
  atomic repository read; per-path metadata is hashed rather than file content.
- The mutation mutex is keyed by worktree root and coordinates Nession writers
  only. External Terminal/AI `git` is not subject to it; Git's own index lock is
  the remaining backstop.
- The porcelain-v2 parser distinguishes ordinary and rename records. Ordinary
  path fidelity (spaces, newline, Unicode, leading dash) and nested-cwd path
  binding are **not hardened at this source**; they are the Package D (#4458)
  target and remain Pending until that package's negative fixtures are accepted.

### Target (Package D, #4458)

- Separate the display revision from the opaque operation precondition. Use the
  actual repository/execution/worktree identity, HEAD, exact relevant index
  entries and affected path identity/content for reviewed stage/unstage; full
  staged index/tree plus expected HEAD for commit. Never accept a truncated or
  ambiguous observation as write proof; return an explicit `cannot_verify`
  rather than degrading safety.
- Serialize Nession mutations on the actual index/worktree resource and shared
  ref/common-dir where applicable, with consistent lock ordering. Revalidate
  context and precondition after lock acquisition and as close as possible to
  the mutation. External Git remains outside Nession's mutex; detect observed
  before/after divergence and return the actual state or an explicit unknown
  outcome.
- Bounded commit replay key includes authority/context + repository/worktree
  instance + request id + normalized request fingerprint. A mismatched reuse
  fails; a known-success retry cannot create a second commit; ambiguous outcomes
  require reconciliation, never blind replay.
- Paths round-trip literally (spaces, leading dash, newline, Unicode, pathspec
  metacharacters); invalid UTF-8 is byte-safe or explicitly unsupported before
  mutation. Read forms stay closed and typed at the `GitCmd` owner.

## Authentication and packaging

The credential is resolved **per Session-addressed request** (#4080), with
scope precedence before alias precedence:

```text
Session.GITHUB_TOKEN → Session.GH_TOKEN → Agent.GITHUB_TOKEN → Agent.GH_TOKEN
→ not authenticated
```

The Session half is the explicit values its Environment Binding manages; the
Agent process environment is only the inherited fallback. Reading the Session's
effective tmux environment directly would invert this order — a Session that
overrides only `GH_TOKEN` also inherits an Agent `GITHUB_TOKEN`. The client an
operation uses is derived per request; the cache key includes the resulting
credential fingerprint (never the token). An explicitly bound empty credential
means "no credential" and does not fall through to the Agent. An unverifiable
binding is a typed `client_unavailable` answer, not a silent fallback.

See [session-env-binding.md](session-env-binding.md) for the canonical
Session-override/Agent-fallback model and failure semantics. An absent/empty
effective token is **not** a startup failure: `github.repository` reports
`authenticated: false` and API reads answer `not_authenticated`. No anonymous
fallback is attempted for a private repository, and SSH authority is never
treated as REST authority.

v1 uses a typed Rust HTTP client (`reqwest`, rustls) rather than the `gh`
executable. Therefore the **`gh` binary is not a runtime requirement** and the
Agent Dockerfiles need no change for it. A supported Agent runtime needs:

- `git` for the existing local capability (already packaged);
- outbound HTTPS to `api.github.com`;
- a host-appropriate `GITHUB_TOKEN`/`GH_TOKEN` when GitHub reads are wanted.

CI having `gh` is not evidence about the Agent runtime. An Agent without a
token reports the honest unavailable state above. Enterprise API hosts, proxy
support and per-host credentials are explicit future work.

## Budgets, caching and freshness

### Local Git execution (#4456)

- One absolute deadline covers admission, every subprocess and bounded
  cleanup; a subprocess gets the remaining budget, never a fresh one. A read
  that cannot finish answers `unavailable/timeout`; a mutation terminated at
  the deadline reports an **unconfirmed attempt**, never "unchanged".
- Process bounds: Agent total 8 children, 2 concurrent reads per **resolved
  work-tree root** (the bound follows the repository, so two Session cwds
  inside one worktree share it), 32 outstanding operations (`[git]` in the
  Agent config).
  Reads take a worktree slot then a global slot; mutations take only the global
  slot because their repository lock already orders them. Every permit is
  RAII-settled on success, error, timeout, cancellation and disconnect.
- Identical authorized reads in flight share one execution (bounded registry,
  no persistence, no cross-context/credential sharing). `git --version` is
  cached per bin + resolved workdir + environment fingerprint and invalidated
  on change or failed probe.
- GitHub repository identity and immutable object reads do not run
  `git status`; a status listing is only paid for where the contract requires
  it (the v2 listing and the mutable-source diff snapshot).

### GitHub HTTP

- Each request has a 10 s ceiling, a 512 KiB response ceiling, bounded page
  sizes (1–50 rows; 20 by default) and an explicit `next_cursor`.
- Workflows fetch the visible workflow page plus one bounded runs page; latest
  runs are grouped by workflow id. There is no per-workflow N+1 query.
- No interval polling. A depth reads on entry, explicit Refresh, or filter/page
  change; hidden depths are unmounted.
- A short-lived (15 s), bounded (128-entry), auth-scoped in-memory cache dedups
  identical reads and in-flight requests. Its key includes Session, resolved
  remote/repository/branch, auth fingerprint, operation and parameters. It is
  never persisted and never shared across identities. Explicit Refresh bypasses
  the cache read.
- HTTPS GitHub reads use a short-lived (15 s), bounded (128-entry), auth-scoped
  in-memory cache that dedups identical reads and in-flight requests. Its key
  includes Session, resolved remote/repository/branch, auth fingerprint,
  operation and parameters. It is never persisted and never shared across
  identities. Explicit Refresh bypasses the cache read.
- Every authoritative request re-resolves the live Session repository. A move
  to another cwd/repository/remote/branch changes the key; the Web additionally
  guards generation and request order so an older reply cannot overwrite the
  current identity.

### Legacy invalidation compatibility

Current Agents do not emit `server.agent.git-invalidated`: the Agent watcher,
its outbox lane, the Server Web fanout and the Web subscription/epoch state were
removed by package A (#4455). The Server still **routes** the wire for one
compatibility window so an Agent binary from before that change can deliver its
authenticated frame; the handler validates the current connection generation
and discards the frame without any Web fanout. The route (and its catalog
entry) stays in the Server's dispatch inventory for that window, but no current
Agent produces it and no client calls it. A newer Web also ignores a stray
legacy push from an older Server: it holds no `agent.git.invalidated`
subscription, so old-Server/new-Web mixing is inert rather than a second
refresh path. Remove the route, handler, catalog entry and payload shape once
the supported Agent matrix — the deployed Agent binaries, not a negotiated
protocol version — can no longer contain a producer. There is no
software-version comparison and no dormant watcher feature flag: a future
realtime requirement needs its own evidence-backed design.
## Failures

Typed codes: `not_a_repository`, `no_github_remote`, `ambiguous_remote`,
`host_not_allowed`, `client_unavailable`, `not_authenticated`, `access_denied`,
`not_found`, `rate_limited`, `network_unavailable`, `timeout`, `api_error`,
`malformed_response`.

The UI explains the scoped cause, keeps Local Repository available, and offers
a user-triggered retry. Rate-limit answers carry `retry_after_seconds` when
GitHub provides it. A 3xx redirect is refused rather than followed with
credentials.
Empty, missing, unauthenticated, denied and rate-limited are distinct states.

## Presentation

`GitWorkspace` groups **Repository** (Changes/History/Branches/Worktrees) and
**GitHub** (Issues/Pull Requests/Actions) without flattening them into seven
peer tabs. Selecting Git through the Workspace capsule opens Git Workspace
directly; the legacy Terminal Git Peek is not registered. The shared Peek
machinery remains for other capabilities.

On wide surfaces the summary list and the full-body reader scroll independently,
with an optional Focus-reading control that collapses the list. On narrow/App
surfaces the list is level one and the selected detail is a full-width pushed
view whose Back restores filtering, search, scroll and selection. Markdown is
rendered through the shared sanitizer; the only outbound control is a validated
GitHub source link. No create/edit/comment/review/merge/dispatch control exists.

## Telemetry (Package E, #4459)

The contract owner is `nession_runtime::metrics` (#975, #4437): the versioned
`METRIC_CATALOG`, bounded label enums, one metric record, and an optional
non-blocking sink. Git metrics are declared in that same catalog; there is no
Git-specific exporter, collector, control channel or dashboard service.

### Metric inventory

| Metric | Kind / unit | Bounded labels | Emitter | Availability at this source |
|---|---|---|---|---|
| `nession_git_requests_total` | counter, count | `operation`, `result` | `GitAgentExtension` / `GithubAgentExtension` dispatch | available |
| `nession_git_request_duration_seconds` | histogram, second | `operation`, `result` | same dispatch guard | available |
| `nession_git_subprocess_total` | counter, count | `command_class`, `result` | `GitCmd`, the single spawn owner | available |
| `nession_git_subprocess_active` | gauge, count | — | `GitCmd` start/finish through the Agent adapter | available |
| `nession_git_subprocess_duration_seconds` | histogram, second | `command_class`, `result` | `GitCmd` | available |
| `nession_git_admission_rejected_total` | counter, count | `reason` | Agent adapter; policy owner #4456 | **unavailable** until B's policy exists (not a measured zero) |
| `nession_git_query_coalesced_total` | counter, count | `layer` | GitHub cache in-flight dedup (`layer=agent`); Web/Server reserved | agent layer available; Web/Server pending their owners |
| `nession_git_mutation_conflicts_total` | counter, count | `reason` | typed mutation failure boundary | `repository_changed` available; wider reasons with D |
| `nession_git_github_cache_requests_total` | counter, count | `result` (`hit`/`miss`) | `GithubCache` | available |
| `nession_git_github_api_requests_total` | counter, count | `operation`, `result` | `GithubAgentExtension` around each high-level client operation (one or more HTTP GETs) | available |
| `nession_git_github_api_duration_seconds` | histogram, second | `operation`, `result` | same | available |

Label values are closed enums only: `operation` is one of the Git Protocol
Units or `github.*` units; `command_class` is the subcommand family
(`version`, `rev_parse`, `status`, `diff`, `hash_object`, `for_each_ref`, `log`,
`show`, `worktree`, `remote`, `identity`, `add`, `rm`, `reset`, `commit`,
`other`); `layer` is `web`/`agent`/`server`; `result` is `success`/`error` for
Git business requests (and `cancelled` when the future is dropped), with
`timeout` additionally reported by the subprocess and GitHub API metrics (a
Git request deadline has no typed wire code, so it remains a request `error`
and is visible as a child `timeout`); cache metrics use `hit`/`miss`; `reason`
includes `overload`, `capacity`, `deadline`, `repository_changed`,
`stale_precondition`, `external_change`, `missing_identity`, `unsupported`.
There is no API accepting a Session, Agent or request id, repository/path,
argv, remote URL, branch, token or arbitrary error string as a label. The
provider crates emit through their own closed-enum observer traits; the Agent
adapter is the only translation into runtime labels.

### Mapping to existing metrics (do not duplicate)

- `ws_request_duration` measures an admitted WebSocket query at the runtime.
  `nession_git_request_duration_seconds` measures the Git business operation and
  **includes** its child processes. They are not interchangeable.
- `ws_admission_refused` / `ws_admission_waited` are transport frame admission.
  They are **not** Git admission and must not be used to infer
  `nession_git_admission_rejected_total`.
- WS frame totals are not copied into Git metrics. Git business metrics answer
  "requests vs actual child invocations", "queue/timeout pressure", "mutation
  conflict rate", "GitHub cache hit ratio", "idle Git event volume" and
  "end-to-end vs subprocess duration" on top of the existing transport view.
- Package A retired the legacy invalidation producer and its outbox class, so
  there is no live counter to keep for it. The reproducible baseline fixture
  below records the pre-removal idle/change volume; the retained
  `server.agent.git-invalidated` route is authenticated-discard-only and its
  discard count is explicitly **unavailable** rather than invented.

### Collection, inventory and evidence

- Collection is optional. The default sink is a no-op; a collector installs a
  `MetricSink` through the existing runtime path. This package installs no
  production collector and promises no production SLO.
- The diagnostic inventory lives at
  [`crates/nession-runtime/assets/git-capability-dashboards.json`](../../crates/nession-runtime/assets/git-capability-dashboards.json).
  Its panels and derived query-to-child ratio are validated against the
  catalog by a test, including each metric's exact bounded `group_by` label set
  and an explicit `availability` marker. The inventory declares
  `absent_series: unavailable`: a panel with no series is **unavailable**, not
  zero, and the admission panel is marked unavailable until #4456 emits it.
- The exact-head fixture and the reproducible baseline/candidate report live in
  [`crates/nession-agent/tests/integration/git_telemetry.rs`](../../crates/nession-agent/tests/integration/git_telemetry.rs).
  It proves success, error, timeout, cancellation, cache hit/miss, real
  in-flight coalescing, the active gauge returning to baseline, and a bounded
  label vocabulary with no paths or credentials. It prints
  `GIT_CAPABILITY_BASELINE {json}`, writes
  `$CARGO_TARGET_DIR/git-capability-baseline.json`, and appends the same JSON
  to the exact job's GitHub step summary when CI provides one. The report
  carries the exact PR-head SHA (the authenticated event's
  `pull_request.head.sha`, not GitHub's synthetic merge commit), Run
  ID/attempt/job, runner class/CPU/OS/arch, workload/sample counts, units,
  p50/p95 and the legacy idle/change notification counts.
- The baseline harness records the **pre-#4455** producer at its pinned
  baseline SHA. With Package A landed, the same workload reports the retired
  wire as zero in the candidate section and keeps the authenticated
  discard count unavailable; the pre-removal positive count remains labeled as
  baseline evidence, never as current behavior.

## Current versus approved target

| Concern | Current at this source | Approved target |
|---|---|---|
| Freshness | demand-only triggers; no watcher/polling (Package A, #4455) | demand-only triggers; no watcher/polling (#4455) |
| Protocol | current Agent emits no `agent.git.invalidated`; retained input is authenticated-discard-only (Package A, #4455) | new Agent emits none; bounded legacy-input compatibility only (#4455) |
| Execution context | active-pane cwd on the Agent host | captured execution identity/handle, native or Sandbox; fail closed (#4457) |
| Query cost | 20 s per-child timeout; full status for identity; overlapping reads allowed | identity/status separation, one operation deadline, bounded coordinator, coalescing (#4456) |
| Mutation proof | non-atomic snapshot, metadata hashing, worktree-root Nession mutex | exact index/path precondition, resource ordering, replay fence, literal paths (#4458) |
| Telemetry | contract + emitters + fixtures in this document; legacy producer retired, discard count unavailable; admission/Web coalescing unavailable | consumed by B/C/D owners; legacy counts become retired-wire zero; trusted knowledge publication (#4459) |

## Knowledge Impact and trusted publication handoff

- **Decision:** Update. This document changes durable Git capability
  ownership/freshness/execution/budget/telemetry semantics; prior knowledge must
  not imply the obsolete always-on watcher as current behavior.
- **Related knowledge topics:** Git capability current architecture; Git
  freshness and #1008/#1290; Session environment/Sandbox execution context
  (#4080, #2681, #3124, #4255); WebSocket runtime telemetry (#4437, #975).
- **Sequence:** this source-only documentation lands with the metric foundation.
  Package A–D deltas are reconciled only after their accepted implementations
  exist; this document must not describe an unmerged package as current.
- **Trusted publication:** Knowledge is published by its trusted ledger owner
  after exact-SHA verification and readback. This PR does **not** write the
  knowledge branch or claim a published article. The handoff is: accepted
  implementation SHA + selected test/Case receipts + this document's source
  commit → Knowledge owner reconciles articles and records the publication
  commit SHA. Until then the Knowledge Impact evidence is Pending.
- **No unverified claims:** target rows, Sandbox behavior, admission/coalescing
  policy and production SLOs stay clearly marked Pending/approved-target until
  their owners' exact-SHA evidence exists.

## Sources and related owners

- `crates/nession-git/` — `runtime/cmd.rs` (single spawn owner),
  `runtime/context.rs`, `runtime/snapshot.rs`, `runtime/mutate.rs`,
  `telemetry.rs`. The retired `invalidation.rs` was removed by #4455.
- `crates/nession-github/` — `runtime/client.rs`, `runtime/cache.rs`,
  `runtime/remote.rs`, `agent.rs`, `telemetry.rs`.
- `crates/nession-agent/` — `git_workdir.rs`, `git_telemetry.rs`;
  `sync/git_invalidation.rs` was removed by #4455.
- `crates/nession-runtime/src/metrics.rs` and
  `crates/nession-runtime/assets/git-capability-dashboards.json` — telemetry
  contract and inventory.
- `web/src/capabilities/git/` — current presentation and request/refresh
  lifecycle.
- Related packages: #4455, #4456, #4457, #4458, #4459; WS runtime #4431–#4437;
  telemetry #975; historical #1008/#845/#1290 remain evidence for behavior that
  is still current.
