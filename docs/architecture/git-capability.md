# Git capability: local repository and read-only GitHub hosting context

Status: current for #1290 v1 presentation and #4458 local-mutation hardening.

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
  process is spawned; it also exposes the repository context the hosting
  resolver consumes (work-tree root, current branch, upstream, configured
  remotes). There is no second Git subprocess path. Every Session-addressed
  child receives the Session's explicit Environment Binding values on top of
  the inherited Agent environment (#4080); the fixed repository-variable
  scrubs and prompt/locale policy still win over any binding.
- **`nession-github`** owns GitHub host identity, remote URL parsing, the typed
  read client, authentication availability, API normalization, budgets and
  failure codes. It does not spawn git, touch tmux, or import Web/Workspace
  concepts. Its credential is selected per Session-addressed request, not
  frozen when the Agent composes the provider (#4080).
- **`nession-agent`** owns the Session's live working directory and its
  Environment Binding. It injects a `WorkdirResolver` into both providers and
  supplies the shared session environment boundary they consume; the client
  never names a path or a credential.
- **`nession-server`** only relays typed calls and enforces caller/Session
  routing. It holds no GitHub credential and does not interpret GitHub APIs.
- **Web** presents both providers under `web/src/capabilities/git/`. The
  transport plugin `github` is not a Product Capability: there is no GitHub
  Capsule item and no global GitHub surface.

## Repository identity

```text
Authorized Agent+Session → live cwd → GitCmd repository context
  → branch / upstream / remotes → selected GitHub remote
  → { host, owner, repo, remote_name, branch? }
```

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

- the resolved repository resources (work-tree root, this worktree's git dir,
  the shared common dir, the index path);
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
takes the shared common-dir lock, always common-dir → index. Lock keys carry an
execution-context tag (`native` today; #4457 owns the future adapter), so two
contexts cannot collide and two independent worktrees do not serialize.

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
`core.fsmonitor=false`, literal pathspecs and a scrubbed environment
(`GIT_EXTERNAL_DIFF`, config-count/parameter injection, repository redirection
variables), and diff reads pass `--no-ext-diff --no-textconv`; repository
configuration therefore cannot execute a program as a side effect of a read.
Commit hooks, filters, signing and identity remain legitimate authorized
execution for the typed write. The direct git child stays bounded and reaped by
the existing #3462 timeout/lifecycle owner; Nession does not kill a guessed
process group.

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
  identical reads and in-flight requests. Its key includes Session, resolved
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
