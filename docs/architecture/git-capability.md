# Git capability: local repository and read-only GitHub hosting context

Status: this document records the **current implementation** at `main` and the
**approved Git Capability V2 target** (#4455–#4459). Sections state which is
which. A target statement is not a claim about merged behavior: it becomes
current only when its owning package lands and its own exact-SHA evidence
passes. The V2 review baseline is
[`6fb8fe59`](https://github.com/BestNathan/nession/tree/6fb8fe59cfa32d795fcc930bee4297184810cc84);
the baseline for Package E's measurements is `5758f9340`. Package D's local
mutation hardening (#4458) is described below; it becomes current only when its
PR lands with its own exact-SHA evidence.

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
| B | [#4456](https://github.com/BestNathan/nession/issues/4456) | Query budgets, coalescence, operation deadline | **Current** — `GitCmd` operation budget, bounded read coalescing, availability cache, status-free identity and diff v3 (#4839) |
| C | [#4457](https://github.com/BestNathan/nession/issues/4457) | Execution context and repository identity (Native/Sandbox) | **Native delivered** — execution context + `RepositoryContext`; isolated Sandbox execution remains Pending the approved in-Sandbox executor |
| D | [#4458](https://github.com/BestNathan/nession/issues/4458) | Mutation preconditions, resource ordering, path fidelity | **Current** — typed precondition/content identity, resource ordering, replay fence, literal path fidelity and the closed command contract landed (#4834) |
| E | [#4459](https://github.com/BestNathan/nession/issues/4459) | Telemetry and source-aligned knowledge | **Accepted and merged** at `07838c232` (`ee85056e8`); this reconciliation keeps the inventory/docs aligned with landed A–D. Knowledge publication is handed to the trusted ledger owner |

No package is a parent gate for another; the table records what the source can
support today, not a release order.

## Ownership

- **`nession-git`** stays GitHub-agnostic. `GitCmd` is the only place a `git`
  process is spawned; it binds every Session-addressed command to the
  Agent-resolved execution and exposes the repository context the hosting
  resolver consumes (work-tree root, Git directories, index identity, HEAD,
  branch, upstream, configured remotes). There is no second Git subprocess
  path. Every Session-addressed child receives the Session's explicit
  Environment Binding values on top of the inherited Agent environment (#4080);
  the fixed repository-variable scrubs and prompt/locale policy still win over
  any binding. Child and business observations attach to the same spawn owner
  (#4459) without changing its argv, deadline or output.
- `GitCmd` also owns the **execution budget** (#4456): one absolute operation
  deadline (10 s local read / 30 s mutation, queue included), at most 8 child
  processes per Agent, 2 concurrent reads per resolved execution/worktree and
  32 admitted operations, all configurable under `[git]`. A request that
  exceeds a bound answers `unavailable` with `reason: busy` or
  `reason: timeout`; it does not queue without a bound. The existing runtime
  query/mutation lanes stay the transport's admission mechanism; this is the
  Agent's process budget, not a second dispatcher. Identical concurrent reads
  are coalesced in a bounded in-flight registry keyed by the authorized
  execution generation, unit/version and normalized parameters. The registry
  holds no result after the flight, never crosses execution or credential
  scopes and is not a cache. `git --version` availability is cached per
  execution context/toolchain generation and invalidated on change or failure.
- Read separation: repository identity is answered by bounded Git-native ref
  queries (`symbolic-ref -q HEAD`, `for-each-ref`, `rev-parse`, `remote -v`),
  never by `git status`. Immutable history/object reads (`git.log`,
  `git.commit`, and a commit-source `git.diff` v3) do not scan the worktree.
  The v3 diff successor makes `snapshot` optional: mutable sources still carry
  it before the patch; an immutable commit source carries none, rather than a
  fabricated token.
- **`nession-github`** owns GitHub host identity, remote URL parsing, the typed
  read client, authentication availability, API normalization, budgets and
  failure codes. It does not spawn git, touch tmux, or import Web/Workspace
  concepts. Its credential is selected per Session-addressed request, not
  frozen when the Agent composes the provider (#4080). Its cache key is scoped
  to the resolved execution generation and physical repository identity.
- **`nession-agent`** owns the Session's authorized execution context: the full
  routed Session id, durable tmux instance, active Pane and root process, the
  verified Sandbox execution that owns the Pane (reusing #3124's runtime), the
  working directory and the materialized Environment Binding values. It injects
  one `ExecutionContextResolver` into both providers; the client never names a
  path, an execution or a credential. The legacy invalidation watcher and its
  `WorkdirResolver` boundary are retired with Package A; providers resolve only
  the execution context. It also composes the telemetry adapter below.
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
Authorized Agent+Session execution context
  → live Pane cwd + GitCmd repository context
  → rev-parse --show-toplevel / symbolic-ref -q HEAD / for-each-ref / remote -v
  → selected GitHub remote
  → { host, owner, repo, remote_name, branch? }
  → selected GitHub remote
  → { host, owner, repo, remote_name, branch? }
```

The identity path is deliberately status-free (#4456): resolving which GitHub
repository a Session addresses must not pay for a full working-tree scan. A
detached HEAD has no branch/upstream; an unborn branch has a branch and no
upstream; a branch without a configured upstream answers `None` rather than a
guessed value. The upstream query compares the **full** refname, so a tag that
shares the branch name cannot hide a configured upstream. `symbolic-ref -q HEAD`
is the branch probe because `rev-parse --symbolic-full-name HEAD` cannot answer
for an unborn branch; the closed read contract admits exactly that quiet print.

A GitHub read is available only for a Native resolved execution in this slice;
a Sandbox execution is an explicit `client_unavailable`, never a host-network
fallback.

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

## Local mutations (#845, #4458)

The local capability exposes exactly three typed writes: stage one reviewed
path, restore a path's index entry without touching worktree bytes (both halves
of a staged rename), and create one normal local commit. There is no arbitrary
argv path, no new UI surface, and no durable write database. A commit is
refused while a merge/cherry-pick/revert/rebase state exists, and the created
HEAD must be one commit whose first parent is the reviewed HEAD.

### Display revision versus operation precondition

`git.status` v2 returns the **display revision** — the listing a person reads —
and an opaque `GitSnapshotV1.token` that is the **operation precondition**.
The client never parses the token; equality against the Agent's recomputation
is its whole contract. The token binds:

- the authorized execution identity and the physical repository resources
  (work-tree root, this worktree's git dir, the shared common dir, the index
  path);
- HEAD;
- the observed `--porcelain=v2 -z` status stream;
- the staged index (`diff --cached --raw`), i.e. the full staged content
  identity relative to HEAD;
- index-file metadata as belt-and-braces;
- the **content identity** of every path the review could stage (modified with
  an unstaged side, and untracked paths): a native `hash-object --no-filters`
  blob id, a symbolic-link target hash, or an explicit missing/deletion state.

A truncated listing, a truncated index answer, an unhashable path, a
symlink-escaping parent, or the content budget produces an explicit
`cannot_verify` refusal instead of a weaker token. A status read cut at the
byte ceiling stays a **partial listing** with `truncated: true` (the trailing
artifact record is dropped) rather than turning the whole read into an error;
a write still refuses it. Large repositories fail closed; they do not trade
safety for coverage. `runtime/snapshot.rs` and `runtime/precondition.rs` are
the owners.

### Path and parser fidelity

`status::parse` splits the fixed field count of each porcelain-v2 record
(ordinary 9, rename 10, unmerged 11) and keeps the remainder as the pathname
verbatim, so spaces, leading spaces, tabs, newlines, leading and trailing
whitespace, leading dashes, Unicode and pathspec metacharacters round-trip.
Validation does not trim the client's path, so the exact reviewed name is the
path operated on. A pathname that is not valid UTF-8 fails the whole
observation explicitly: the wire cannot represent it reversibly, and U+FFFD
would name a different file.

Repository-relative operations are bound to the canonical work-tree root, not
the Session's current directory: Git reports status paths root-relative but
resolves path arguments relative to the process cwd. Every path argument is
spelled as a literal Git pathspec (`:(literal)`) rather than through the
inherited `--literal-pathspecs`/`GIT_LITERAL_PATHSPECS` environment, so commit
hooks and filters keep their own pathspec semantics. A parent component that is
a symbolic link is not traversed (`runtime/security.rs`,
`runtime/precondition.rs`).

### Ordering and revalidation

Nession mutations serialize on the **actual resource**, not a root-path
spelling: stage/unstage take this worktree's index lock; commit additionally
takes the shared common-dir lock, always common-dir → index. Lock keys name the
physical resource — canonical worktree/git-dir/common-dir path plus device and
inode where the platform exposes them — never a bare visible path, so two
independent worktrees do not serialize. The execution authority is revalidated
after acquisition rather than folded into the key, so two Sessions addressing
the same physical store still order together while a successor execution cannot
inherit the write.

After acquiring the locks, the Agent re-resolves the Session's directory and
repository resources and refuses if they changed while the request waited.
The reviewed precondition is verified inside the lock, immediately before the
command runs.

External Terminal/AI `git` is not subject to the Nession mutex and Git's own
locks are the only native serialization. Nession therefore does **not** claim
transaction isolation: it compares the observed worktree content / index
entries / HEAD immediately before and after the command, and reports a barrier
divergence as a failure with the actual post-attempt state and an explicit
"outcome unknown" message, never as success. `runtime/mutate.rs` owns those
comparisons.

The failure classes are typed rather than recovered from message text, and
match the telemetry conflict vocabulary that #4459 emits:
`repository_changed`, `stale_precondition`, `external_change`,
`missing_identity`, `unsupported`. An ordinary validation refusal and a
command's own failure are not precondition conflicts and carry no reason.

### Commit replay

Commit answers are replayed from a bounded in-memory map keyed by
`(authority/session, repository/worktree instance, request_id)`, with a
normalized fingerprint of the request (message + reviewed token) stored beside
each answer. A repeated id with the same fingerprint replays the original
answer; a repeated id with a different fingerprint is refused. There is no
durable replay database in this phase: after an Agent restart or cache
eviction the entry is gone, and a retry falls back to the stale-snapshot check
— it cannot create a second commit blindly.

### Read-side execution boundary

`GitCmd`'s read path is a closed allowlist of read subcommands, with the two
names that also have a write form (`worktree`, `remote`) narrowed to their read
form. Options that write a file, run a configured program, or read outside the
repository are refused, as are `hash-object` write flags. Children run with
`core.fsmonitor=false`, per-argument literal pathspecs and a scrubbed environment
(`GIT_EXTERNAL_DIFF`, config-count/parameter injection, repository redirection
variables), and diff reads pass `--no-ext-diff --no-textconv`; repository
configuration therefore cannot execute a program as a side effect of a read.
Commit hooks, filters, signing and identity remain legitimate authorized
execution for the typed write. The direct git child stays bounded and reaped by
the existing #3462 timeout/lifecycle owner; Nession does not kill a guessed
process group.

## Execution context and identity

### Current (Package C, Native)

A working directory is not an authorization. A Session Pane can run inside a
verified Sandbox with a different rootfs, mount namespace, PID view, network
and toolchain; the same visible path (`/workspace`) can name different
physical repositories in two executions. Providers therefore bind every
command to an Agent-resolved `SessionExecution`:

```text
authorized Session id
  → tmux instance + active Pane + Pane root process
  → tracked verified Sandbox execution (or Native)
  → working directory in that execution
  → materialized Session environment overrides (#4080) + toolchain identity
  → immutable generation
```

- **Native** is the unchanged host path: the resolved directory is a host path
  and host Git is the execution's toolchain.
- **Sandbox** resolves truthfully to its execution identity and is then refused
  by `GitCmd::bind` with `sandbox_execution_unsupported`. There is no approved
  in-Sandbox command executor yet, and running host Git on the visible path is
  the fallback the contract forbids. `nession-github` reports the same explicit
  unavailability and never uses the host network.
- A tracked execution whose instance does not match the Session's current
  instance is `session_instance_stale` and refuses; it is never downgraded to
  Native.
- Reads revalidate the generation before publishing; mutations revalidate after
  the resource lock and before executing. A changed execution answers
  `execution_context_changed` instead of a stale success.

Git-native discovery in the bound execution yields the worktree root, absolute
`git_dir` and `common_git_dir`, index file identity, HEAD, branch, upstream and
remotes. Execution identity (Session/instance/Pane/generation/backend/
toolchain) and physical repository identity (canonical directories plus
device/inode, index identity) are distinct facts:

- `RepositoryContext::cache_identity()` scopes provider caches to both, so two
  Sessions on one repository — or a rebuilt checkout — never share an answer.
- `RepositoryContext::lock_key()` is the physical resource key mutation
  ordering uses. Two executions that merely share a visible path never share
  it; two Native Sessions on the same physical repository do (intended).
- Nested cwd and linked worktrees are supported (`git_dir` differs from
  `common_git_dir`); bare repositories and non-repositories are explicit
  "not a work tree" answers rather than fabricated contexts. Remote URLs are
  credential-stripped before any key or credential is derived.

### Remaining target (Linux isolated execution)

Actual Linux isolated Git execution needs an approved in-Sandbox command
executor on the existing Sandbox runner/bridge. Until then a Sandbox context is
refused (`sandbox_execution_unsupported` for Git, `client_unavailable` for
GitHub) and SC-02 is Pending; it is not claimed from static review and host Git
is never substituted.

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

## Query and mutation budget (Package B, #4456)

- `GitCmd` enforces one **absolute operation deadline** (10 s local read / 30 s
  mutation, queueing and every subprocess included), at most 8 concurrent Git
  children per Agent, 2 concurrent reads per resolved worktree and 32 admitted
  operations, all configurable under `[git]`. Admission is non-blocking: an
  exhausted bound answers `unavailable` with `reason: busy`; a deadline answers
  `reason: timeout`; nothing queues without a bound. Permits settle on success,
  error, timeout and cancellation, and no child resets the operation deadline.
  A mutation whose command is terminated at the deadline is reported as an
  **unconfirmed attempt**, never as "nothing changed".
- Identical concurrent reads share one execution in a bounded in-flight
  registry keyed by the authorized execution generation, unit, version and
  normalized parameters. The registry is not a cache: it holds no answer after
  the flight, never shares across executions or credential scopes, and a
  canceled flight drops its work and permits. `git --version` availability is
  cached per execution context and invalidated when the binary changes or a
  probe fails.
- Repository identity is one status-free probe (`symbolic-ref`, `for-each-ref`,
  `rev-parse`, `remote -v`), separate from status/list/history object reads and
  mutation observation. `git.status` v2 still reads a full snapshot and
  `git.diff` v2 reads a snapshot before the patch; a commit-source `git.diff`
  v3 carries no snapshot.
- The three typed mutations remain session mutations on the keyed lane; the
  provider adds one async mutex per physical repository resource key. Reads use
  the runtime's query lane.
- GitHub reads have a 10 s request ceiling, a 512 KiB response ceiling, bounded
  page sizes (1–50 rows; 20 by default) and an explicit `next_cursor`.
  Workflows fetch the visible workflow page plus one bounded runs page; latest
  runs are grouped by workflow id. There is no per-workflow N+1 query. A
  short-lived (15 s), bounded (128-entry), auth-scoped in-memory cache dedups
  identical reads and in-flight requests. Its key includes the resolved
  execution generation, repository cache identity, resolved
  remote/repository/branch, auth fingerprint, operation and parameters. It is
  never persisted and never shared across identities. Explicit Refresh bypasses
  the cache read. Every authoritative request re-resolves the live Session
  execution; a move to another execution/repository/remote/branch changes the
  cache key.

## Mutation preconditions and path fidelity

### Current (Package D, #4458, merged)

- Stage/unstage/create-commit are the only writes. Each is conditional on the
  opaque snapshot the client reviewed; a mismatch returns
  `repository_changed` with the current authoritative state, and no mutation is
  applied.
- The porcelain-v2 parser uses fixed field counts (ordinary 9, rename 10,
  unmerged 11) and keeps the pathname remainder verbatim. Paths with spaces,
  tabs, newlines, leading dashes, Unicode and pathspec metacharacters
  round-trip; the rename NUL original path is required; invalid UTF-8 fails the
  observation explicitly instead of producing a lossy alias. Repository-relative
  reads and mutations bind the resolved work-tree root, spell every path as a
  literal pathspec, never traverse a symlinked parent component, and refuse
  escapes before spawn.
- The snapshot token binds the authorized execution identity and physical
  repository resources (canonical root, git dir, common dir, index path plus
  device/inode where available), HEAD, the staged index, index-file metadata and
  the content identity of every path the review could stage (native
  `hash-object --no-filters` blob id, symlink target hash, or an explicit
  deletion). A truncated listing/index, unhashable path, symlink-escaping parent
  or content-budget overrun returns an explicit `cannot_verify`; large
  repositories fail closed rather than producing a weaker token.
- Stage/unstage/commit compare the state immediately before and after the
  command. A worktree edit at the stage barrier, a hook that changes the index
  during commit, or a concurrent HEAD change during unstage returns `failed`
  with the actual post-attempt state and an explicit unknown outcome — never
  `ok`.
- Mutations serialize on the actual resources: this worktree's resource key for
  stage/unstage, plus the shared common-dir key for commit, in a fixed
  common-dir → resource order. Keys name canonical physical identity, never a
  bare visible path; the Agent re-resolves the live execution after lock
  acquisition, and a changed directory or replaced checkout is a typed stale
  precondition. Read units also revalidate the execution before publishing.
- Commit replay is keyed by authority/session + repository/worktree instance +
  `request_id` with a normalized fingerprint. The same id with a different
  request is refused; a restart/eviction falls back to the stale-snapshot check
  and cannot create a second commit blindly. Replay ids are bounded and
  control-character-free.
- `GitCmd`'s read path is a closed subcommand allowlist; `worktree` and `remote`
  are narrowed to their read forms; unsafe options (`--output`, `--ext-diff`,
  `--textconv`, `--no-index`, `--path`) and `hash-object` write flags are
  refused before spawn. Children run with `core.fsmonitor=false`, a scrubbed
  external-diff/config-injection environment, and diff reads pass
  `--no-ext-diff --no-textconv`; authorized commit hooks still run. The #3462
  direct-child timeout/cancel/reap contract is unchanged.

### Residual constraints (implemented scope)

- External Terminal/AI `git` is not subject to Nession's mutation mutex; a
  divergence is detected before/after the command and reported as an unknown
  outcome. Nession does not claim transaction isolation.
- Sandbox execution is deliberately refused by `GitCmd::bind` until #4457's
  approved in-Sandbox executor exists; there is no host-Git fallback.
- Commit replay is in-memory and bounded; after restart/eviction a retry is
  refused by the stale-snapshot check rather than replayed.
- Observations beyond the listing (512 KiB), content (32 MiB) or full-index
  (8 MiB) ceilings refuse writes with `cannot_verify` rather than degrading
  proof.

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
| `nession_git_admission_rejected_total` | counter, count | `reason` | `GitExecutionManager` admission (`overload`/`deadline`) through the Agent adapter | available |
| `nession_git_query_coalesced_total` | counter, count | `layer` | local `ReadCoalescer` joins + GitHub cache in-flight dedup (`layer=agent`); Web/Server reserved | agent layer available; Web/Server pending their owners |
| `nession_git_mutation_conflicts_total` | counter, count | `reason` | typed mutation failure boundary (`record_mutation_failure`) | all five typed reasons available: `repository_changed`, `stale_precondition`, `external_change`, `missing_identity`, `unsupported`; `Refused`/`Failed` are not conflicts |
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
  zero. Every panel is backed by a real emitter at this source, including the
  execution-budget admission and read-coalescer layers.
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
| Execution context | Agent-owned Session execution context + `RepositoryContext`; Native delivered, Sandbox refused until an approved in-Sandbox executor exists (Package C, #4457) | captured execution identity/handle, native or Sandbox; fail closed (#4457) |
| Query cost | one absolute operation deadline, bounded children/outstanding operations, per-worktree read bound, bounded read coalescing, status-free identity (Package B, #4456) | identity/status separation, one operation deadline, bounded coordinator, coalescing (#4456) |
| Mutation proof | exact execution/index/path content precondition, resource ordering, replay fence, literal path fidelity and closed command contract (Package D, #4458) | exact index/path precondition, resource ordering, replay fence, literal paths (#4458) |
| Telemetry | E accepted at `07838c232`/merged `ee85056e8`; reconciliation merged; legacy producer retired (discard count unavailable); mutation-conflict reasons, admission and Agent coalescing all backed by real emitters; knowledge handoff sent | consumed by B/C/D owners; legacy counts become retired-wire zero; trusted knowledge publication (#4459) |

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
- `crates/nession-agent/` — `git_execution.rs`, `git_telemetry.rs`;
  `git_workdir.rs` and `sync/git_invalidation.rs` were removed by #4455.
- `crates/nession-runtime/src/metrics.rs` and
  `crates/nession-runtime/assets/git-capability-dashboards.json` — telemetry
  contract and inventory.
- `web/src/capabilities/git/` — current presentation and request/refresh
  lifecycle.
- Related packages: #4455, #4456, #4457, #4458, #4459; WS runtime #4431–#4437;
  telemetry #975; historical #1008/#845/#1290 remain evidence for behavior that
  is still current.
