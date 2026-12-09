# Server rollout and ownership

[#5169](https://github.com/BestNathan/nession/issues/5169) tracks the change from
one Server pod replaced with Recreate to one Server pod with a single surge
replica and no planned unavailability. Production v1.4.2 recorded a Server pod
image pull of 2m28.094s and 7m33.613s including wait. MCP reported repeated
connection refusals to the internal Server service. The Pod event measures
image acquisition, and no end-to-end availability timeline was captured.

## Current ownership

| State | Current owner | Consequence for overlap |
| --- | --- | --- |
| Durable Image Builder | `BuildStore` holds `.owner.lock` for the lifetime of the manager. Build workers use directory state and verified snapshot recovery. The explicit unlock from #5161 releases the open file description on drop. | Preserve the same lock and build directory. Only the owner runs recovery, publication and build cleanup. Confirm child processes and blocking work have stopped before transfer. |
| SQLite and EROFS catalog | `Database::new` enables WAL and runs SeaORM and catalog migrations. Server startup imports legacy Env files and may reconcile legacy image identities. Staging and production mount existing shared data from NFS. | A second process opening the database can change it before it serves. Cross-node concurrent WAL access is unsupported. RWX permits mounting the claim. It does not establish safe locking, cache coherence or available disk capacity. |
| Agent and Session routing | `AgentRegistry`, `SessionRegistry` and `CommandBroker` are process-local. The DB records Agent and Session projections. The broker owns live Agent sockets, registration generations and pending requests. A restored Agent is offline until it registers again. | Two ready Service backends would split Agents and callers. A database lookup cannot reach the other Server's Agent socket or recover an in-flight reply. |
| Relay and control | The Server holds relay sockets, client subscriptions and pending protocol requests. The Agent owns tmux, Session incarnation, control generation, input sequence and replayable output state. | Reconnect must re-establish the relay to the same Agent and Session incarnation, with the Agent deciding control and input admission. A lost reply is not authority to replay an input or mutation. |
| Maintenance | Image transfer pins, GC and build cleanup, Agent liveness and offline grace, orphan Session sweeps, resource mutation lanes, and extension manifests use process-local coordination. | Run them only in the active runtime. A stale sweep must never reclaim resources after the next runtime has taken over. |
| MCP and OAuth | Embedded MCP shares the Server services and mutation scheduler. Standalone MCP connects through the Server Service and owns its own ephemeral OAuth state (#5095). | Keep the standalone process outside the Server handoff. Existing token invalidation semantics apply to a restart of standalone MCP itself. MCP qualification must exercise a tool that actually reaches the Server. |

The packaged Server exposes `GET /api/ready` on the Rust API listener after
startup completes, including database migrations, registry restoration,
Image Builder recovery and listener TLS setup. The existing nginx `/api`
route forwards this probe. It reports startup readiness for the current
single-Server topology. It cannot establish that a split Agent registry is
routable. During the compatibility release, the runtime acquires the builder
lock before opening the configured SQLite file, and an unsuccessful ownership
claim does not run migrations.

On SIGINT or SIGTERM the Server stops admitting HTTP requests and WebSocket
upgrades, withdraws readiness, closes idle HTTP keep-alive connections and MCP notification
streams, and lets admitted frontend work settle before closing registered
Agent control connections. An active relay asks
the Agent to retire the subscription on its original socket. The Server
waits for legacy MCP workers, maintenance, image builds and OCI pulls within
the same 20-second drain budget. The runtime closes its SQLite pool while it
still holds the build-root fence. An interrupted build retains its durable attempt and
verified checkpoint for the next owner. A completed build can still publish
while the old owner holds the fence. A timeout or missing relay retirement confirmation
reports failure. A successful wait alone does not transfer the build lock.
The container termination grace still bounds shutdown when a subprocess
cannot be joined, and the next runtime uses the existing durable build
recovery.

## Cooperative writer release

The opt-in `[runtime_handoff]` section takes a deployment instance UUID and
an explicit one-time `bootstrap` flag for a fresh journal. Startup claims the
existing build-root lock before creating or reading the writer journal, and
must hold a release naming its own instance before opening SQLite. The active
record has a fresh generation for each start. To request a transfer, the
trusted deployment controller atomically installs
`.runtime-handoff-request.json` in the private build root with `from`,
`generation`, and `to` matching the active record and intended successor.

The owner publishes the successor only after a successful drain, while still
holding the lock. A successful ordinary shutdown authorizes the same instance
to restart. A failed drain or an owner crash leaves the active journal in
place and blocks automatic takeover. A writer started without cooperative
configuration also refuses a managed root. Deploy the protocol on both sides
before allocating a managed root to a rollout.

### Handoff controller

The trusted controller is `nession-server --handoff-controller`, run as the
Server container's `postStart` hook so it shares the candidate pod's network
namespace. It loads the same rendered `config.toml` as the Server, and records
its deployment-pinned identity: pod UID, revision, instance UUID and peer
instance UUID. `NESSON_HANDOFF_POD_UID` and `NESSON_HANDOFF_REVISION` are
required; an invalid or circular instance pair fails closed.

The controller reads the durable journal generation and performs a verified
TLS handshake through the candidate's Agent ingress before it publishes
anything. Until release, that ingress forwards the handshake to the serving
Writer, so success proves the candidate ingress can reach the live owner. It
also handshakes the packaged front door (nginx) when the deployment pins one;
a candidate whose front end cannot serve must not trigger a release even
though its Rust ingress already forwards.
Only then does the controller atomically publish one request whose `from`,
`generation` and `to` match the observed journal; a changed generation is
retreated as a new request, and re-running the controller is idempotent.

The wait is bounded by `NESSON_HANDOFF_TIMEOUT_SECS` (default 120). If the
deadline expires while the journal still names the incumbent Active, the
controller retracts exactly its own request and leaves the journal untouched;
the incumbent keeps the writer and the candidate stays unready. This is the
supported failed-readiness rollback point. Once the journal leaves the
incumbent (`Released` or another `Active`), the controller never mutates it:
only the nominated successor may claim, so a rollback that reverts the pod
template after a committed release is not a supported recovery path. Roll
forward the successor, or obtain an owner-approved journal repair.

The controller exits successfully for every outcome that leaves the journal
authoritative, including a pre-release abort. It exits non-zero only for an
invalid or blocked deployment, which lets the kubelet replace the candidate
container without touching the incumbent.

### Agent traffic during transfer

An opt-in `[runtime_handoff.agent_ingress]` binds a dedicated TCP listener.
Its configured peer instance UUID and backend address are supplied as an
exact pair by the deployment controller. `peer_backend` accepts a
`host:port`; a stable Kubernetes Service name is resolved once before the
listener binds, and an unresolvable peer fails startup. Both ingress
instances look up the active owner before opening a connection to its
runtime, and leave existing streams on their original backend until it
drains them. While the journal names a `Released` successor, the successor's
own ingress targets its local runtime and a retiring ingress keeps forwarding
to the nominated peer backend until Kubernetes retires the pod; that is what
lets a reconnect caught in the transition still reach the winner once the
successor's runtime is ready. Between the release and that moment the peer
Service has no ready endpoint, so a reconnect that lands on the retiring
ingress can still fail and is left to the Agent's own retry; the dedicated
`publishNotReadyAddresses` ingress Service is the continuous reconnect path.
End-to-end
Server TLS and normal Agent authentication still apply. The two runtimes
must present certificates trusted for the Agent ingress hostname.
The Agent listener is separate from the runtime readiness listener.
Reconnect traffic must be able to reach it while the candidate's runtime
is unready, for example through a dedicated Kubernetes Service publishing
the pair's ingress endpoints. Keep normal frontend and MCP endpoints on
the runtime Service and point readiness at the local runtime port.

The candidate's readiness probe must observe the Rust runtime, not the nginx
stub: the packaged front door answers `/health` even when `/api/ready` cannot
reach a closed backend. With the handoff rollout, a candidate whose backend
is still closed must stay unready so the Server Service keeps routing to the
incumbent until the candidate actually serves. A readiness probe on `/health`
would let the Deployment retire the incumbent before the handoff and deadlock
the rollout.

### Deployment preconditions

A handoff rollout is a coordinated pair, not a single image flip:

- the Server Deployment uses `RollingUpdate` with `replicas: 1`,
  `maxSurge: 1`, `maxUnavailable: 0` and the existing shared data claim;
- the Server mounts its TLS certificate/key and the controller's CA bundle,
  and sets `peer_backend` to the stable Server Service address;
- a dedicated Agent ingress Service selects the Server pods with
  `publishNotReadyAddresses: true`, so reconnects can reach the candidate
  before its runtime is ready; the normal frontend/MCP Service stays
  readiness-gated;
- the Agent dials that ingress Service over `wss://` and verifies the Server
  certificate with a deployment-supplied CA bundle (`server_ca_path`,
  `AGENT_SERVER_CA`); the certificate SAN must cover the ingress Service host,
  which is also `NESSON_HANDOFF_INGRESS_SERVER_NAME`. An Agent left on the
  runtime Service bypasses the ingress and has only its own retry window;
- the NetworkPolicy admits the ingress port between the slot's pods;
- the Server container runs `--handoff-controller --config
  /etc/nession/config.toml` as `postStart`, with `NESSON_HANDOFF_POD_UID`
  from the Downward API, the revision, the ingress CA path, the TLS server
  name and the handoff timeout;
- `bootstrap = true` is set only for the first revision that owns a fresh
  managed root; every later revision pairs with the journal it inherits.
  The first revision also enters under `Recreate`: the pre-journal Server
  never releases the writer, so a surge candidate could not become ready
  while it waits for a release. After that first claim, a Recreate shutdown
  releases the journal to the same instance, which a different revision
  cannot claim, so every later replacement must keep the surge strategy.

Keep this configuration disabled at the existing GitOps entrypoints until the
isolated staging lane proves the pair, including the 503 window during drain
and route recovery. The ingress keeps the Agent reconnect path alive while
the runtime is unready; it does not make normal frontend HTTP/WS/MCP
seamless, so the measured interruption remains part of SC-02/SC-03.

The old runtime captures the live Agent channels and Session incarnations
while draining. The successor opens only after taking the writer fence.
Until the captured routes recover, the successor answers 503 on HTTP
and permits only Agent registration as the first protocol message on
the root or `/ws` upgrade. A new Agent registration alone is insufficient
when the previous owner had known Session incarnations. There is no
implicit fallback to a second writer when the journal or peer is unavailable.

Fixed peer pairing, the trusted controller's request publication, Agent
Service wiring, TLS and two-node NFS behavior still require a qualified
staging deployment. Keep this runtime configuration disabled at the
existing GitOps entrypoints until that proof exists.

## Proposed handoff

Use one active stateful runtime and route all public HTTP, WebSocket and MCP
traffic through it during pod overlap. The candidate's forwarding path must
speak to the actual current owner over an authenticated, revision-bound route.
Kubernetes Service balancing, sticky sessions and a build-only lease cannot
provide this behavior. Two active runtime replicas would require cross-server
routing, storage and maintenance fencing, and migration of process-local
authority. Keeping the stateful runtime exclusive avoids that expansion.

1. Ship the overlap-aware ingress and owner lifecycle on both sides under
   Recreate first. The current released runtime opens SQLite before taking the
   builder lock and cannot participate in the new protocol.
2. Warm the candidate outside the public Service, with live SQLite and
   background writers still closed. Verify the peer connection as a warm-up
   check. Readiness requires the candidate's activated Rust runtime and
   usable Agent routes.
3. Keep the old pod and reconnect ingress available while draining its
   stateful runtime. Join durable writers before transferring ownership.
   If the owner dies during handoff, verify termination of the owner and
   its writers before opening existing state. A lease timeout or a missing
   Kubernetes API object cannot establish fencing after a partition.
4. Activate the candidate behind the reconnect ingress. Restore Agent
   routes before admitting Agent-dependent traffic. Bound the retry while
   routes recover, and never replay an already-dispatched mutation. Allow
   the old ingress to reach the new active runtime until Kubernetes retires
   the old pod. A candidate failure during activation requires proving its
   writers stopped before the old runtime can regain ownership.
5. Rehearse forward and rollback with an exact pair of protected revisions and
   a single unchanged PVC. Qualify the SeaORM migration ledger, catalog,
   startup imports and mixed-version protocol in both directions on copied
   test data before the real rollout. Any schema change in the window must be
   readable and writable by the rollback version. Keep destructive migration
   work outside that window.

The lock is required even with lifecycle coordination. Before enabling the
surge, prove exclusion and recovery using the actual staging NFS mount from
two eligible nodes, including a held build, process death, sufficient storage
and surge capacity. The inactive pod must never open the live SQLite file.
A quarantined or unreachable owner must remain fenced before another writer
opens it.

## Acceptance

- **SC-01** uses exact-PR-head CI and read-only Agent evaluation. Cover the
  occupied root, stale owners, drain timeout, failed recovery, HTTP/WS/MCP
  admission, Agent route continuity and both directions of schema and request
  compatibility before treating the implementation as rollout-ready.
- **SC-02** records a real cold staging pull alongside a healthy old pod, then
  follows service endpoint membership, authenticated HTTP/WS/MCP operations,
  live Agent and Session reads and writes, and a held build through handoff.
  Correlate timestamped observations with the protected source SHA, GitOps
  revision, pod UIDs, image digests and trusted Deploy Identity receipt.
- **SC-03** repeats the probes through failed candidate readiness, successful
  replacement, and rollback. Track Session incarnation, terminal input and
  output markers, build attempt and publication counts, reconnect latency and
  the longest sampled interruption. Run only in a coordinated staging lane
  with trusted deployment evidence and preserve the normal production release
  approval boundary.

The staging-only GitOps probe change requires an image containing the Rust
endpoint. Retain Recreate until forwarding, writer handoff and reconnect have
passed their source and staging proofs. Production strategy adoption follows
successful staging qualification through the normal authorized release.
