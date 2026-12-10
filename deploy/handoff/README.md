# Cooperative Server handoff manifests (#5169)

These manifests are the deployment-side half of the cooperative writer
handoff. They are **prepared, not applied**: the existing GitOps entrypoints
and production strategy stay unchanged until the isolated `staging-01`
shared-RWX lane proves the pair and SC-02/SC-03 are accepted.

The runtime contract is documented in
[`docs/architecture/server-rollout.md`](../../docs/architecture/server-rollout.md).

## Pair, not a single template

A handoff rollout replaces one revision with the next revision of the same
Deployment. The old pod keeps the environment it started with; only the new
pod receives the new template. Pin both sides of the pair:

| Template field | Old revision | New revision |
| --- | --- | --- |
| `NESSON_RUNTIME_HANDOFF_INSTANCE` | UUID `A` | UUID `B` |
| `NESSON_RUNTIME_HANDOFF_AGENT_INGRESS_PEER_INSTANCE` | UUID `B` | UUID `A` |
| `NESSON_RUNTIME_HANDOFF_BOOTSTRAP` | `true` only on the first managed root | `false` |
| image | previous snapshot | new snapshot |

`peer_backend` is the stable Server Service `host:port`, not a pod IP. The
ingress resolves it once at startup. During the overlap the candidate is not
ready, so the Service still routes to the incumbent; after release the
candidate's local backend serves new connections. That Service has a
no-ready-endpoint window between release and the successor's runtime being
ready; a reconnect that lands on the *retiring* pod's ingress in that window
can still fail and relies on the Agent's retry. The dedicated
`publishNotReadyAddresses` ingress Service is the continuous reconnect path.

## Required pieces

1. `server-handoff-bootstrap-patch.yaml` **then** `server-handoff-patch.yaml`
   — the first handoff-enabled revision must be applied with `Recreate` and
   `bootstrap = true` (phase 1); every later replacement uses the rolling
   patch (`RollingUpdate`, `maxSurge: 1`, `maxUnavailable: 0`,
   `bootstrap = false`). Applying the rolling patch first deadlocks: the old
   Server predates the journal, so it never releases the writer, and the
   candidate cannot become ready until it does. Both patches carry the Agent
   ingress port, pinned controller inputs, `postStart` controller hook, TLS
   mount, `NET_BIND_SERVICE` (nginx binds 443 after `drop: [ALL]`) and a
   backend-truthful readiness probe.
2. `service-agent-ingress.yaml` — a dedicated Agent ingress Service with
   `publishNotReadyAddresses: true`. Agents may reconnect through the
   candidate before its runtime is ready; the candidate ingress forwards to
   the incumbent writer. The normal frontend/MCP Service must stay
   readiness-gated. Add the file to the isolated overlay's `resources`; its
   base name takes the overlay's `nameSuffix` (`…-<lane>`), so do not add a
   suffix or a `namespace:` here, and do not apply it with `kubectl` while
   ArgoCD self-heals the lane. Its selector is pinned to the lane's `env` and
   `nession.dev/slot-workload` labels: `app`/`component` alone also match the
   production, preprod and base staging Server pods in the shared namespace.
3. The slot NetworkPolicy must admit the ingress port (18081) for the
   slot's pods in both directions. In the staging-01 shared-RWX overlay this
   is `environments/staging-01/shared-rwx/network.yaml`: add `18081` to both
   port lists of `nession-slot-network` (they currently admit 80, 10080,
   18080 and 19090 only). Both directions are required — the Agent pod opens
   the connection, and the Server pod accepts it under default-deny.
4. A TLS Secret for the Server backend (certificate/key/CA). The handoff
   requires Server TLS and a Server token; the controller verifies the
   candidate front door with the CA and the certificate's server name.
5. `agent-ingress-patch.yaml` — point the Agent's `AGENT_SERVER_URL` at the
   dedicated ingress Service over `wss://` and mount the same Secret for
   `AGENT_SERVER_CA`. The ingress is TLS-transparent, so the Agent verifies
   the Server's certificate end to end: its SAN must include the ingress
   Service host, and `NESSON_HANDOFF_INGRESS_SERVER_NAME` must name that same
   host. Without this, the Agent keeps using the readiness-gated Server
   Service and the ingress protects nothing.

## Readiness and the 503 window

The packaged nginx answers `/health` itself, so a `/health` readiness probe
reports a pod that cannot reach its Rust runtime as ready and would let the
Deployment retire the incumbent too early. The patch therefore probes
`/api/ready` over HTTPS on the nginx TLS listener: it forwards to the Rust
runtime and is truthful. Liveness and the startup probe stay on the local
nginx `/health`; a candidate that is still waiting for the handoff must not
be restarted.

Enabling handoff also enables Server TLS, so HTTP port 10080 redirects to
443. Frontend clients in the isolated lane must use the TLS listener. The
slot's container securityContext drops all capabilities, so the Server
container must also add `NET_BIND_SERVICE` (the UI overlay already does the
same for port 443).

This does not make normal frontend HTTP/WS/MCP seamless: during the drain and
route recovery the successor answers 503 until its captured Agent/Session
routes recover. The ingress protects Agent reconnects, not the frontend
window. That protection exists only while the Agent dials the ingress Service
(piece 5); an Agent pointed at the readiness-gated Service instead falls back
to its own retry window. SC-02/SC-03 must measure the actual interruption; do
not report zero downtime.

## Rollout and rollback boundary

1. Apply `server-handoff-bootstrap-patch.yaml` to revision `A`
   (`bootstrap = true`, Recreate) with no incumbent. The old Server is
   terminated first, then `A` claims the writer and serves. Once `A` owns a
   managed root, every later replacement must be RollingUpdate: a graceful
   Recreate shutdown releases the journal to `A` itself, which a different
   revision may not claim.
2. Change the template to revision `B` (`bootstrap = false`, peer `A`,
   `RollingUpdate`) with `server-handoff-patch.yaml`. Kubernetes surges one
   candidate. Its ingress binds, the controller proves the candidate front
   door reaches `A`, then publishes the generation-bound request. `A`
   drains, releases to `B`, and keeps its ingress forwarding to `B` until
   Kubernetes retires it. Use a distinct image digest for `B` when measuring
   cold-pull: reusing `A`'s digest proves the journal handoff but excludes
   the pull from the overlap window.
3. Failed prewarm or readiness: the controller retracts its request and `A`
   keeps the writer. Revert the template; no journal repair is needed.
4. A release is committed once the journal names `B`. After that point the
   journal is authoritative: reverting to revision `A` cannot claim it. Roll
   forward `B` (its pinned instance claims on restart), or obtain an
   owner-approved journal repair. Never delete or hand-edit the journal to
   force a rollback.

The isolated lane writer still sets all three role images and scales
`server`, `agent` and `ui` together; a server-only apply mode does not exist
in the trusted deploy scripts. Two Server-only shapes are possible and they
differ in what the identity contract accepts:

- Changing only the handoff instance pair in the Server template, with all
  three image entries unchanged, keeps the single
  `snapshot-<sha>-<build digest>` identity the lane requires. The Agent pod
  is untouched, so a Session created before the roll can prove continuity.
  This is an owner-reviewed overlay change, not a run the lane writer
  produces; it does not exercise a cold pull.
- Changing the Server image alone is a mixed overlay (new Server, retained
  Agent). The lane writer and the deployment-identity contract reject it,
  so it needs a future per-role snapshot-identity contract or an explicit,
  owner-authorized bounded experiment (auto-sync disabled, Server Deployment
  patched directly, Agent left running). It must be recorded as an
  experiment, not as a deployed-Case receipt or a production-ready apply
  mode.

A full-snapshot rollout through the lane writer exercises the real cold pull
and readiness timing, but it replaces the Agent pod, which destroys its tmux
Sessions; do not use it to claim live Session continuity.

## Rehearsal measurements

Capture all of the following from the isolated lane, with timestamps and
exact pod/revision identities; never print tokens or Secret contents:

- the incumbent and candidate Server pod UIDs, revision labels, instance
  UUIDs and image digests, and the overlap duration;
- the journal transitions `active(A, generation)` → `released(B)` →
  `active(B, generation')`, and both controllers' `controller` records;
- the image pull interval for the candidate relative to the overlap, so the
  cold-pull wait is measured rather than inferred;
- continuous frontend HTTP and WebSocket samples, MCP request outcomes, and
  Agent reconnect outcomes across the transition, with the observed
  non-2xx/non-success window. Report the measured interruption; do not claim
  zero downtime;
- a Session created before the rollout, proved after it to keep the same
  Session id and instance id and to round-trip terminal input. This last
  proof requires the Agent pod to stay in place.

Inject and record these failures, each with the resulting journal:

1. Candidate front door or ingress unreachable before publish: the
   controller retracts, the incumbent keeps the writer, no request remains.
2. Candidate ready but the rollout is reverted before release: the incumbent
   stays active; a later template may retry the pair.
3. Candidate killed while the incumbent is still active: same as (2).
4. After a committed release, attempt to revert to the old revision: the old
   instance must refuse to claim. Roll forward with the successor's pinned
   instance, or obtain an owner-approved journal repair; never delete or
   hand-edit the journal.
