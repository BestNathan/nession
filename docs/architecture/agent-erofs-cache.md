# Agent EROFS image cache

> Durable, digest-addressed cache for Server-owned EROFS images (#3023).
> Upstream: [Global EROFS Image Manager](erofs-image-manager.md),
> [Project declaration](project.md), [Sandbox policy](sandbox-policy-and-execution.md) and the
> Agent runtime instructions in `crates/nession-agent/AGENTS.md`.
>
> The target Manifest-pinned identity, per-object cache rules and physical
> Blob reuse are owned by
> [OCI/EROFS image infrastructure](oci-erofs-image-infrastructure.md) (#3494);
> this document describes the current digest-only cache until phase E lands.

## Ownership

The Server Image Manager owns image identity, bytes, aliases and grants. The
Agent owns only a **local cache of bytes the Server has already authorized**.
The Agent never builds, tags or resolves a logical image itself:

```text
Server: logical image -> immutable sha256 digest -> scoped bearer grant
Agent:  digest -> persistent cache -> (miss) bounded Range download -> verify -> publish
```

A Project references a digest; a Session/consumer asks the Server for a grant;
the Agent caches the exact bytes under that digest. Sandbox never treats the
cache as a rootfs or mounts it; EROFS kernel mounting is separate (#3024).

The download/resume/verify/publish/pin mechanics are the reusable
`nession_erofs::cache` feature (#3303). `crates/nession-agent/src/erofs_cache.rs`
is a thin adapter that supplies the Agent's configured-root precedence and
stable identity; the identity-namespace layout, partial retention, eviction
pins and diagnostics live in the crate, so another runtime can reuse the same
verified cache without copying the downloader.

## Configuration and precedence

```toml
[erofs]
storage_dir = "/data/erofs"   # optional, absolute
```

Resolution, highest precedence first:

1. explicit `[erofs] storage_dir` in the Agent TOML;
2. `NESSION_EROFS_STORAGE_DIR` when the TOML has no value;
3. `$NESSION_HOME/erofs` when `NESSION_HOME` is set and absolute;
4. the native default: `/var/lib/nession/erofs` on Linux, `$HOME/.nession/erofs`
   elsewhere.

There is no `/tmp`, current-directory or container-writable-layer fallback.
The effective path must be absolute and may not contain `..`.

An explicit path is a **durable-location declaration**. On Linux the Agent
reads `/proc/mounts` and refuses `tmpfs`, `ramfs`, `overlay`, `aufs`,
`devtmpfs`, `proc`, `sysfs` and cgroup filesystems; it also refuses a path it
cannot create, stat, write (a real probe file with `fsync`) or whose ownership
does not match the effective user (when not root). An implicit default is a
development convenience and does not claim a PVC.

## Cache layout and lifecycle

Several Agent identities may share one durable (RWX) volume. The configured
`storage_dir` is therefore the **volume root**, and each Agent owns a namespace
below it (#3180):

```text
<storage_dir>/agents/<agent identity>/sha256/<64-hex>      verified immutable blob
<storage_dir>/agents/<agent identity>/tmp/<64-hex>.part    in-progress download (resumable)
```

The identity is the Agent's stable resolved `agent_id` (configured override or
the persisted `~/.nession/agent/identity`). It must be one safe path segment:
an empty id, `.`, `..`, a slash, or a leading non-alphanumeric character is
refused before any directory is created. Two processes with **different**
identities never share a ready blob, a partial file, an eviction scope or the
sandbox composition root; two processes with the **same** identity are the same
logical Agent and deliberately share one namespace.

- **Cold fetch.** The Agent sends `GET` with the bearer grant and
  `Accept-Encoding: identity`, streams the body in 64 KiB chunks to the `.part`
  file, computes SHA-256 over the complete file, and only after a match
  `fsync`s and atomically renames it to `sha256/<hex>`. A mismatch removes the
  partial file and never publishes a ready blob.
- **Warm hit.** The existing blob is re-hashed before reuse. A verified hit
  performs **zero image-body transfers**; a corrupted file is removed and
  fetched again.
- **Concurrency.** One in-process lock per digest means N concurrent callers
  share one fetch; callers that waited re-check the published blob. Isolation
  across processes comes from the identity namespace, not from a lock (there is
  no inter-process lock and none is required).
- **Resume.** An existing `.part` is sent as `Range: bytes=<len>-`; `206`
  appends, `200` restarts from zero, `416` discards the partial and asks the
  caller to retry. A failed/interrupted download leaves a `.part` that a later
  call can resume.
- **Restart.** The cache is a directory, not memory: a new Agent process with
  the same storage directory and identity re-reads `sha256/<hex>`, verifies it,
  and reuses it. Partial files older than 24 hours are reconciled (deleted);
  newer ones are resumable.
- **Pinning/eviction.** A consumer pins a digest for the duration of its use;
  eviction refuses a pinned digest. Eviction is scoped to the identity
  namespace, so it cannot remove another Agent's ready bytes. No mounted
  resource is deleted by the cache (mounting is #3024).
- **Diagnostics.** `ErofsCache::diagnostics(now)` reports this identity's
  `ready_blobs`/`ready_bytes`, `temp_artifacts`/`temp_bytes`, `stale_partials`,
  and the `evicted_blobs`/`reconciled_partials` retention counters. Server blob
  bytes are reported separately by the Server (see
  [image manager diagnostics](erofs-image-manager.md#gc-and-diagnostics)).
- **Bounds.** One chunk is buffered at a time; there is no whole-image memory
  buffer. The HTTP client has a 15 s connect and 30 min total timeout.

## Container and Kubernetes contract

- `Dockerfile.agent` and `Dockerfile.agent.prebuilt` create `/data` and
  `/data/erofs`. An OCI `VOLUME` is **not** a PVC: without a mounted durable
  volume, `/data` is part of the container writable layer and disappears with
  the container.
- The GitOps Agent Deployment (`gitops:base/nession/deployment-agent.yaml`)
  mounts the **existing** `nession-server-data` PVC at `/data`, keeps
  `NESSION_HOME=/data`, and sets `AGENT_EROFS_STORAGE_DIR=/data/erofs`. It does
  not create a second PVC, replace the PVC, or move Server/Claude-home/Session
  data paths.
- `deploy/entrypoint-agent.sh` writes the optional `[erofs] storage_dir` into
  the generated Agent config; an explicit TOML value wins over the environment.
- Docker Compose (`deploy/docker-compose.yml`) gives `agent` and
  `agent-remote` **distinct** named volumes (`agent-data`,
  `agent-remote-data`) mounted at `/data`, with `NESSION_HOME=/data` and
  `AGENT_EROFS_STORAGE_DIR=/data/erofs`. `docker compose down` without `-v`
  preserves them; `down -v` is explicit storage deletion. An operator
  override of `AGENT_EROFS_STORAGE_DIR` must name a durable mount: the
  Agent rejects an explicit ephemeral cache root instead of silently using
  the container layer (#3179).
- A Kubernetes NFS PVC is suitable for immutable EROFS **bytes**. It is not
  automatically suitable for OverlayFS upper/work or an EROFS kernel mount;
  that decision belongs to Sandbox/managed-location work (#3024).
- `scripts/gitops-storage-contract.mjs` renders every managed GitOps
  environment and proves `AGENT_EROFS_STORAGE_DIR=/data/erofs` is under the
  environment's persisted NFS volume, with a per-environment effective root
  (`<nfs path>[/subPath]/erofs`). The `gitops-storage-contract` Gate runs it in
  the unconditional PR tooling suite (#3180).

## Managed Session preparation (#3062)

The Agent runtime opens the cache once at startup (`ErofsCache::open_resolved`
with the resolved identity). Managed Session creation is the first production
consumer: the Server hands over one scoped grant per pinned image (Base
Runtime, Project Source, toolchains), the Agent fetches each through the same
verified download path, and the prepared composition mounts the resulting
`<storage_dir>/agents/<identity>/sha256/<hex>` files. The cache namespace is
therefore the only source root the composition may use; a missing cache,
grant or image refuses the Managed create rather than falling back to Native.
The write workspace lives under the Sandbox state directory, never in the
cache.

## Per-digest progress observation (#3412)

`ErofsCache::observe_progress` is the cache's read-only per-digest snapshot. It
does not download, repair, evict or mint a grant. The Agent adapter maps it to
the versioned `ImageCacheObservation` protocol type and exposes it through the
existing authenticated `server.session.sandbox.context` query for the selected
Session's Agent, alongside the legacy `cache_statuses` projection.

- **Phases.** `absent`, `resumable`, `downloading`, `verifying`, `verified`,
  `failed` and `unavailable`. A surviving `.part` is `resumable`, never
  `downloading`; only the in-memory worker sets `active`. `verifying` is
  active but not mount-ready; only a full SHA-256 match and atomic publication
  is `verified`.
- **Measured bytes.** `downloaded_bytes` is the durable partial size plus bytes
  written by the current transfer, refreshed at a bounded interval while
  streaming (256 KiB). `total_bytes` comes from a validated `Content-Range` or
  `Content-Length`; it is absent when the server does not provide one, and a
  percentage must not be synthesized then. Contradictory ranges, lengths or
  byte totals fail the transfer instead of being reconciled.
- **Range/restart rules.** A `206` must start at the durable partial offset; a
  `200` restarts from byte zero and resets the reported count; `416` discards
  the partial and fails the attempt. A digest mismatch removes the partial and
  is `failed`. An interrupted transfer with durable bytes becomes `resumable`.
- **Restart and concurrency.** The in-memory transfer entry is authoritative
  while a worker runs. With no entry, the durable files decide: a verified
  blob is `verified`, a `.part` is `resumable`, and neither is `absent`. An
  Agent restart therefore rebuilds the same truthful state without a new
  transfer. Concurrent consumers of one digest share the single fetch and see
  the same non-multiplied progress.
- **Consumer/security boundary.** The observation never carries a bearer
  grant, a local cache path or an arbitrary-Digest access right. Detail text is
  bounded and absolute local paths are redacted. The Server validates the
  contract version, digest, byte consistency and activity/phase consistency
  before relaying it; an invalid request digest is refused before any Agent
  routing. Offline or unknown Agents are represented by the absence of an
  observation, never as a fabricated zero or failed transfer.
- **Updates.** This is an authoritative pull snapshot; the UI may poll it at a
  bounded cadence and re-query after reconnect. No new job store, queue,
  scheduler or storage format is introduced, and a snapshot always wins over
  any later event.

## Explicit prepare/resume/retry (#3796)

A cache observation is read-only: asking for it never downloads, repairs or
mints a grant. Preparation is a separate, explicit, user-authorized action
against one current Session Agent and one Image identity:

- `server.session.sandbox.image-prepare` authenticates the browser, resolves
  the Session's registered Agent, authorizes the exact digest through the same
  Session-scoped catalog rules as Sandbox Enter, and forwards one scoped
  `ManagedImageGrant` to `agent.session.sandbox.image-prepare`. The Server
  never starts a transfer on its own and never treats a read as a request.
- The Agent proves the named Session is still one it owns, checks the grant
  names the requested identity, and validates the explicit intent against its
  own observation: `prepare` fetches an absent/resumable/failed identity (a
  verified identity is a no-op, an active transfer is observed rather than
  duplicated), `resume` requires a durable partial, and `retry` requires a
  failed state. An ineligible intent is refused with a bounded explanation.
- The fetch reuses the accepted single-flight transfer engine. Concurrent
  prepares of one digest share one transfer, every object is verified against
  its authorized descriptor, and a corrupt published blob is refetched rather
  than trusted. Preparation writes no Session draft and creates no mount or
  lease.
- **Closure aggregation.** For a locally verified OCI Manifest, the identity's
  observation aggregates the blobs the image actually mounts: its EROFS layer,
  or a Composite descriptor plus its metadata and ordered devices. A Manifest
  whose small metadata document arrived before its layer is never reported as
  mount-ready; the aggregate reports the least-ready required blob and sums
  measured bytes only when every total is known.
- The reply carries the aggregate observation and every observed closure
  digest. It contains no local path, token or arbitrary-digest access right.
  An Agent without an EROFS cache, an unauthorized identity or a failed
  transfer is reported as a typed refusal with its observation intact, so the
  UI keeps a recoverable explanation and a Retry action.

## Failure semantics

- Missing, non-writable, wrongly owned or (for an explicit path) ephemeral
  storage is a startup/open error. The Agent never silently redirects the cache
  to the container layer or tmpfs.
- A grant is single-digest and expiring; a `403`/`404` is surfaced, never
  retried as an anonymous download.
- A corrupted or partial blob is never returned as a cache hit and never handed
  to a mount/build consumer.
- Losing the cache is recoverable by re-downloading the immutable digest; it
  never changes the image identity.

## Verification

- `cargo test -p nession-agent --lib config::erofs_tests` — precedence,
  absolute/parent rejection, NESSION_HOME default.
- `cargo test -p nession-agent --lib erofs_cache` — cold/warm, concurrent
  single fetch, resume, corruption/mismatch, pin/eviction, stale partial,
  fail-closed explicit tmpfs/unwritable storage, per-identity isolation, and
  diagnostics/retention counters.
- `e2e/acceptance/cases/3023/SC-01`, `SC-03` and `SC-04` run those exact tests
  at the PR head; SC-02's trusted agent reads this document, the Dockerfiles and
  the GitOps snapshot.
- SC-05 (a controlled Kubernetes Pod-delete/recreate fixture on the same PVC)
  is **Pending**: its staging Case binds the exact SHA and records that no
  trusted K8s Case lane exists and that ephemeral cluster/PVC provisioning does
  not fit the standard verifier budget. It is not claimed as live proof.

## Agent-wide Physical Image Mount Pool & Session Virtual Mounts (#4930)

Building on `#3023`, `#3449`, and `#4887`, the Agent owns a single shared
physical EROFS mount pool decoupled from `sandbox.state_dir`, while each
Session incarnation owns its own virtual mount directory:

```text
$NESSION_HOME/
  erofs/agents/<agent_id>/sha256/<hex>         # Existing CAS cache (unchanged)
  agent/
    mounts/
      physical/<hex>/                          # Single Agent-wide physical mount pool
      virtual/<alias>                          # Agent-owned virtual aliases
    state/mounts/
      physical/<digest>.json                   # MountManager sidecars (agent_id + namespace_id fenced)
      bindings/<binding_id>.json               # Durable/temporary owner bindings
      operations/<operation_id>.json           # Bounded idempotency & status records (max 512)
      journal/<operation_id>.json              # Crash-recovery intent journal
      .writer.lock                             # OS flock exclusive writer fence
    sessions/<instance_id>/mounts/<alias>      # Per-Session-incarnation virtual aliases
```

### Ownership & fencing

- **Business owners**: strictly `Agent` (`owner_type = agent`, no Session
  required) or an exact `Session` incarnation (`owner_type = session`, fenced
  by `@nession_instance_id`). CLI, MCP, and Web are operational entry points
  only and never own leases; client exit or MCP disconnect never releases a
  binding.
- **Physical sharing**: one read-only physical EROFS mount per verified content
  digest (`MountManager`), shared across Agent bindings, Session bindings,
  Capability leases, and Sandbox executions. Reference counts are derived from
  `MountManager` consumer identities; no second mutable refcount is stored.
- **Durability & exclusivity**: mutations require the OS advisory exclusive
  writer lock (`flock`) and atomic `0o600` temp-write + `fsync` + `rename` +
  parent-dir `fsync`. Foreign `agent_id` / `namespace_id` and corrupted JSON
  records are fenced and retained untouched (reported as `Partial` on read).
- **Legacy migration**: active `#4887` physical mounts under
  `<sandbox.state_dir>/erofs-mounts` are adopted in-place at their original
  absolute paths into the same `MountManager` index without creating a second
  physical mount; legacy temporary receipts stay `temporary` and are never
  silently promoted to `durable`.
- **Explicit version replacement**: prepare and acquire the new physical mount
  first, verify readability, atomically swap the virtual alias symlink, bump
  `revision` (guarded by `expected_revision`), commit the binding, and release
  the old consumer. Failures roll back only the new attempt.

### Session Tool ENV activation & Native vs Sandbox limits

- Optional `activate_env` discovers verified relative `bin` / `usr/bin` paths
  strictly inside the mounted root (rejecting symlink escapes) and composes a
  deterministic, deduplicated `PATH` through the canonical Session ENV owner
  (`EnvManager::sync_session_mount_path`), reporting `future_pane_applied`
  separately from `current_shell_state` (`in_sync` / `pending_shell` /
  `unsupported_shell`). Unmounting restores only the released binding's
  contribution and never mutates `/usr/local/bin`, shell rc files, or other
  Sessions.
- Native mounts provide environment isolation, not cross-Session security
  isolation. Sandbox executions continue to consume immutable mounts through
  launch-time `MountPlan` mappings without unsafe live hot-injection.

### CLI & MCP entry points

- CLI: `nession image {list,inspect,pull,pull-status}`,
  `nession agent {mount,mounts,unmount,mount-status}`, and
  `nession session[s] {mount,mounts,unmount}` (routed through `server.image.*`,
  `server.agent.image.*`, and `server.session.image.*`).
- MCP: `nession_server_image_list`, `nession_server_image_pull`,
  `nession_agent_mount`, `nession_agent_mounts`, and `nession_agent_unmount`
  (explicit `owner_type`, `agent_id`, `request_id`, `expected_instance_id`,
  `expected_revision`, and `binding_id`; works over both Server-routed and
  direct-Agent transports).

## Native Linux host EROFS FUSE readiness & `agent doctor` (#5789)

Ubuntu 22.04 and Debian 12 distribution `erofs-utils` packages do not ship
`erofsfuse`. Per owner decision (`1=B`), native Nession GitHub Release archives
do **not** bundle third-party `erofsfuse` binaries; unprivileged FUSE mount
operations stay fail-closed with no kernel loop-mount or extraction fallback.

- **Single probe owner**: On Linux, the Agent reuses
  `nession_erofs::mount::probe_detailed()` (which also backs
  `nession_erofs::mount::probe()`) to inspect `erofsfuse`, `fusermount3` /
  `fusermount`, and `/dev/fuse` read/write access. Non-Linux hosts report
  honest platform-unsupported status rather than fabricated readiness.
- **Startup log**: Agent startup emits one log line (`INFO` when ready or on
  non-Linux platforms; `WARN` naming the exact missing prerequisites and
  `deploy/build-erofs-utils.sh` when unavailable on Linux). Missing FUSE
  helpers never block Agent startup or normal non-mount tmux Sessions.
- **Readiness truth on mount observation**: `AgentImageMountsResponse`
  (`agent.image.mounts`, `server.agent.image.mounts`, MCP
  `nession_agent_mounts`, and CLI `nession agent mounts`) includes optional
  `mount_runtime_ready`, `mount_runtime_reason`, and `mount_runtime_missing`
  fields so callers see upfront whether physical EROFS mounts can succeed
  before attempting a mount.
- **Preflight fail-fast & failed-mount hygiene (`#5817`)**: Every Agent/Session
  image mount entry point (`mount_agent_binding`, `mount_session_binding`, and
  `mount_manual`) preflights the same readiness owner before writing an intent
  journal, downloading `/v2/` layers, or invoking `MountManager::acquire`.
  Missing prerequisites (e.g., `/dev/fuse`) return `unsupported` immediately
  with the exact `missing: [...]` list and zero stale `physical_mounts` records.
  `MountManager::reap_failed_unused()` removes only unmounted, unpinned,
  sidecar-free `MountState::Failed` entries with `consumer_count == 0` (and no
  concurrent handle) across failed acquires, Session cleanup, orphan/startup
  reconciliation, and `observe_agent_mounts()`, preserving fail-closed refusal
  for active consumers and live failed unmounts.
- **Read-only host diagnostics**: `nession agent doctor` (text and `--json`)
  reports basic host facts (`os`, `arch`, `NESSION_HOME`, `PATH` `tmux`
  availability), EROFS FUSE readiness (`erofsfuse`, `fusermount`, `/dev/fuse`),
  and resolved EROFS cache directory existence/writability/ephemeral-fs checks
  alongside existing MCP Tool manifest diagnostics. It never creates
  directories, writes probe files, or spawns `tmux`. When `erofsfuse` is
  missing on Linux, it prints remediation pointing to
  `deploy/build-erofs-utils.sh`.

## Configurable OCI Registry Pull (`[erofs.registry]`, #5845)

Agents share the single canonical `RegistryClient` (compiled via
`nession-erofs`'s lightweight `registry-client` feature without `sea-orm`)
alongside `SourceFetcher` and `ErofsCache` across all runtime consumers
(`session_image_mounts`, `managed_session`, `sandbox_images`, and
`prepare_grant_image`):

- `default_registry` (default `"server"`): resolves unqualified references
  against either the connected `nession-server` LAN `/v2/` or an explicit OCI
  registry host[:port] with optional repository prefix (e.g.
  `"ghcr.io/bestnathan"`).
- `insecure_registries` (default `[]`): explicit opt-in list for non-loopback
  plaintext HTTP registries (HTTPS is enforced by default).
- `redirect_hosts` (default `["pkg-containers.githubusercontent.com"]`):
  authoritative cross-authority Blob CDN redirect allowlist; grant-advisory
  hosts are intersected against this list and can never widen it.
- `allowed_registries` (default `[]`): optional lockdown allowlist of
  `"server"` and/or `host[:port][/prefix]` rules.
- **Immutability & provenance**: tags resolve via multi-platform OCI Index
  selection to exact `sha256` + size verification; `ErofsCache` and physical
  mounts are always keyed by immutable `sha256` digest. Winning
  `SourceProvenance` (`kind`, `origin`, `repository` — never tokens) is logged
  and attached to `ResolvedGrantImage`.
- **Token isolation**: `server_auth_token` is sent strictly to
  `server_registry` derived from `server_url` and never to external registries,
  auth-token realms, or CDN redirect targets.
