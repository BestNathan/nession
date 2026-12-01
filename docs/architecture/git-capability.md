# Git capability: local repository and read-only GitHub hosting context

Status: current for #1290 v1.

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

## Ownership

- **`nession-git`** stays GitHub-agnostic. `GitCmd` is the only place a `git`
  process is spawned; it binds every Session-addressed command to the
  Agent-resolved execution and exposes the repository context the hosting
  resolver consumes (work-tree root, Git directories, index identity, HEAD,
  branch, upstream, configured remotes). There is no second Git subprocess
  path. Every Session-addressed child receives the Session's explicit
  Environment Binding values on top of the inherited Agent environment (#4080);
  the fixed repository-variable scrubs and prompt/locale policy still win over
  any binding.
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
  path, an execution or a credential. The older `WorkdirResolver` remains only
  for the retiring invalidation watcher (#1008/#4455) and is not an
  authorization boundary.
- **`nession-server`** only relays typed calls and enforces caller/Session
  routing. It holds no GitHub credential and does not interpret GitHub APIs.
- **Web** presents both providers under `web/src/capabilities/git/`. The
  transport plugin `github` is not a Product Capability: there is no GitHub
  Capsule item and no global GitHub surface.

## Execution context and repository identity (#4457)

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

- **Native** is the unchanged host path: the resolved directory is a host
  path and host Git is the execution's toolchain.
- **Sandbox** resolves truthfully to its execution identity and is then refused
  by `GitCmd::bind` with `sandbox_execution_unsupported`. There is no approved
  in-Sandbox command executor yet, and running host Git on the visible path is
  the fallback the contract forbids. `nession-github` reports the same
  explicit unavailability and never uses the host network; actual Linux
  isolated execution is Pending until the existing Sandbox runner/bridge grows
  an approved executor.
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

## Repository identity

```text
Authorized Agent+Session execution context
  → live Pane cwd + GitCmd repository context
  → branch / upstream / remotes
  → selected GitHub remote
  → { host, owner, repo, remote_name, branch? }
```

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
effective token is **not a startup failure**: `github.repository` reports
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

- Each request has a 10 s ceiling, a 512 KiB response ceiling, bounded page
  sizes (1–50 rows; 20 by default) and an explicit `next_cursor`.
- Workflows fetch the visible workflow page plus one bounded runs page; latest
  runs are grouped by workflow id. There is no per-workflow N+1 query.
- No interval polling. A depth reads on entry, explicit Refresh, or filter/page
  change; hidden depths are unmounted.
- A short-lived (15 s), bounded (128-entry), auth-scoped in-memory cache dedups
  identical reads and in-flight requests. Its key includes the resolved
  execution generation, repository context cache identity, resolved
  remote/repository/branch, auth fingerprint, operation and parameters. It is
  never persisted and never shared across identities. Explicit Refresh bypasses
  the cache read.
- Every authoritative request re-resolves the live Session repository. A move
  to another cwd/repository/remote/branch changes the key; the Web additionally
  guards generation and request order so an older reply cannot overwrite the
  current identity.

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
