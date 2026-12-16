# Staging deployment identity and promotion qualification

Owner: read-only `Deploy / Identity` observation, trusted
`Deploy / Identity Ingest`, and the protected-main
`Release / Staging Convergence` controller (#1616, #2323, #2926, #4798).

## Two distinct facts

A successful image build, GHCR publication and GitOps desired-state push prove
that an artifact was produced and requested. They do **not** prove that the
environment is running it. Staging promotion therefore requires both:

1. artifact/desired-state provenance from the trusted release and GitOps
   writer; and
2. a current, authenticated deployment identity receipt for the exact
   candidate source SHA and the current effective GitOps target.

The GHCR deploy run and its `head_sha` are never deployed-source evidence. The
`workflow_run` `head_sha` is the trusted main ref that executed the observer,
not the source SHA deployed in the cluster.

## Registered role contracts

`scripts/deployment-identity-policy.mjs` is the single role-contract owner.
`LANE_CONTRACTS` declares the required live workloads and the exact GitOps
overlay paths for each registered lane.

| Lane | Required roles | Trusted overlays |
| --- | --- | --- |
| `staging` | `agent`, `server`, `ui`, `mcp` | `environments/staging/nession/kustomization.yaml`, `environments/staging/mcp/kustomization.yaml`, `environments/staging/mcp/deployment.yaml` |
| `staging-01` | `agent`, `server`, `ui` | `environments/staging-01/nession/kustomization.yaml` |

Both overlays are resolved at one pinned `origin/gitops` revision. Workload
names and namespaces come from the trusted overlay/deployment files, never
from caller input. A missing required role, an unregistered supplemental
overlay or an unknown environment fails closed.

## Receipt contracts

Version 2 (`schema_version: 2`) receipts bind:

- `role_contract`: the registered roles and exact overlay paths;
- `source_sha`, `gitops_revision`, environment/namespace, observation time;
- `images[]`: declared repository/tag and the observed immutable repository +
  `sha256` digest for every role;
- `workloads[]`: Deployment name, UID, generation, observed generation,
  readiness, expected image tag and immutable `imageID`;
- `build`: the trusted staging release run/attempt/workflow/path, the
  provenance artifact id/name/digest and the SHA-256 of the exact provenance
  bytes used; and
- optional `remote_observation`: two bounded, monotonic read-only samples with
  zero Acceptance verdict; and
- optional `components[]`: per-role authenticated source/config/artifact
  identity for a role-selective snapshot lane (see below);
- optional `storage`: the managed Issue lane's registered shared claim,
  bound to the exact claim/volume names and UIDs and to `Bound`
  `ReadWriteMany` (see below); and
- optional `rollout_observation`: the bounded, strictly increasing rollout
  sample series for every registered workload (see below).

Legacy version 1 receipts with exactly `agent`/`server`/`ui` remain readable
as historical evidence under their original three-role contract. They are
never reinterpreted as four-role proof; a version-2 `staging` receipt without
`mcp` is invalid.

The canonical log receipt (`DEPLOYMENT_ATTESTATION_V1`) preserves the same
role set for Acceptance evidence. Deployed Case bindings carry
`identity_schema`/`roles`; legacy Case records without them remain readable
under the core three-role contract.

## Promotion qualification

`scripts/deployment-promotion-identity.mjs` reads the append-only
`acceptance-results` store, re-validates the stored record and its by-SHA
index, and re-reads the live GitHub source:

- `Deploy / Identity` run/attempt, branch/path/repository, successful `attest`
  job and its identity steps;
- the exact `nession-deployment-attestation-staging` artifact;
- the trusted `Release / Staging Artifacts` build run/attempt, successful
  `merge`/`provenance` jobs and exactly one unexpired
  `nession-build-provenance` artifact whose digest matches the receipt; and
- the current `origin/gitops` core + MCP overlays: every role tag must still
  target the candidate SHA and every workload name/namespace must still match
  the receipt.

`Release / Staging Convergence` qualifies promotion only when that evidence
is `QUALIFIED`. Explicit non-success reasons are:

| Reason | Meaning |
| --- | --- |
| `ARTIFACT_NOT_READY` | no successful trusted GHCR/GitOps deployment for the lane |
| `DEPLOYMENT_ATTESTATION_PENDING` | no four-role receipt yet, a newer observation is in progress, or the receipt is older than 24 hours |
| `DEPLOYMENT_NOT_READY` | a newer failed/cancelled observation supersedes the receipt |
| `DEPLOYMENT_IDENTITY_MISMATCH` | wrong lane/SHA/run/attempt/repository/artifact/role/digest/environment or malformed receipt |
| `SUPERSEDED` | current effective GitOps target no longer equals the candidate/receipt |
| `STALE_REQUIRED_STATUS` | the receipt changed between qualification and status publication |
| `INFRA_UNAVAILABLE` | the trusted store/GitHub/GitOps read could not complete |

A newer positive observation that is not yet the selected receipt is pending,
not a Pass. A newer failure, cancellation or in-progress observation
invalidates an older success. The 24-hour freshness bound is a refresh policy:
it prevents unbounded historical evidence from granting merge while leaving a
new staging deploy or a read-only `Deploy / Identity` observation as the
recovery path. It is not a cryptographic expiry and does not require Full
Regression or a new image build.

The controller re-reads the newest receipt and current GitOps revision
immediately before publishing `nession/convergence-qualification` or merging.
A changed execution id, target revision or candidate SHA blocks with
`STALE_REQUIRED_STATUS`/`SUPERSEDED`; a stale success is never left on the
required status.

## Wake and recovery

`Deploy / Identity` and `Deploy / Identity Ingest` completions (success,
failure or cancellation) wake the same serialized Convergence controller. The
event is a hint only: the controller independently re-reads the store, GitHub
run/job/artifact identity and current GitOps target. The two-hour schedule and
main pushes remain the missing-delivery backstop. Identity observation retries
are read-only and bounded; a failed observation never triggers a new image
build. There is no PR-controlled privileged token, auto-merge bypass or new
Deployment verifier.

## Rollout and compatibility

1. The policy/collector/validator and the promotion reader land first, with
   legacy version 1 receipts still readable by every existing consumer.
2. The `Deploy / Identity` workflow then resolves the registered MCP overlay,
   authenticates the build source and emits version 2 receipts. This workflow
   change is a separate checked-main PR; it is never smuggled through the
   staging release queue.
3. Until a fresh version 2 receipt for the candidate SHA exists, promotion
   reports `DEPLOYMENT_ATTESTATION_PENDING` and blocks. It does not fall back
   to GHCR success, a legacy three-role record, a workflow `head_sha` or an
   older positive observation.
4. Once the producer and its trusted Ingest have published the receipt, the
   same Convergence controller can read and qualify it. A failed or late
   observation wakes the controller but never rebuilds an image solely to
   retry observation.

No activation flag can silently restore the old artifact-only predicate.

## Limits

- A GitOps commit or ArgoCD write is not a ready workload.
- The identity chain is registered only for `staging` and `staging-01`;
  production identity remains future work (#1616).
- A missing trusted staging provider lane leaves the corresponding
  qualification and Acceptance evidence `Pending`; it is never inferred from a
  merge or a workflow success.

### Retained staging-01 baseline

Manual staging-01 observation can read the original three-role release
archive for the retained October baseline. The verifier pins the full
source SHA, producer workflow, run, attempt, artifact ID and archive
digest, and checks the original producer and upload steps. The observer
authenticates the downloaded archive bytes before reading the role
digests. Expiration or a mismatch leaves observation Pending. Shared
staging still requires its current four-role GHCR provenance.

## Issue-owned development storage (#5028)

The [shared PVC and directory-isolation contract](development-environment-storage.md) owns the target development-pool storage topology and supersedes the initial isolated-namespace bootstrap proposal. The Phase 1 lane description below records the bootstrap implementation; activating the revised topology requires the trusted writer and observer to agree on the registered target and verified storage boundaries.

## SHA-addressed snapshots (#5027)

`Release / Snapshot Artifacts` is an owner-authorized dispatch on protected
`main`. Its `source_sha` names a retrievable repository commit. The build job
verifies the detached checkout and uses the existing prebuilt Dockerfiles
and native compiler recipe for `linux/amd64` and `linux/arm64`. Branch build
hooks run in containers without repository write credentials, registry or
GitOps login, or trusted cache access. The publisher checks and copies the
resulting OCI archives on a separate runner.

Snapshot provenance extends the existing `nession-build-provenance.json`
format to version 2. It records the repository, full source SHA, build
profile, recipe and build-config digests, terminal settings, platform
list, and all four roles. Each role has a full-identity tag plus its
registry index and platform digests. The producer binds the separate
protected workflow SHA, GitHub Run and Attempt. Artifact ID and archive
digest are authenticated against the publication job receipt. A repeat
with the same source and build config verifies the existing published
receipt and digest readbacks before skipping the build.

GHCR is the sole GitOps deployment registry ([#4032](https://github.com/BestNathan/nession/issues/4032)).
`Deploy / Staging ACR` handles independent replication of Staging release
images and authenticated snapshots. `Release / Production` has its own ACR
replication job. The replication paths preserve authenticated GHCR source
digests and verify `linux/amd64` and `linux/arm64` for Server, Agent, UI and
MCP. ACR records its own index digests and provenance independently of
GitOps, deployment identity and release promotion.

The owner retired the manual native `hs-mac` ACR benchmark
([#3899](https://github.com/BestNathan/nession/issues/3899),
[#3847](https://github.com/BestNathan/nession/issues/3847)). Its historical
runs and acceptance records remain evidence about that benchmark.

`Deploy / Manual` takes a registered `environment`, the verified snapshot
`manifest_artifact_id`, and the inspected `expected_gitops_revision`. The
GitOps writer advances the lane by fast-forward only, pins each registered
role to `repository:tag@digest`, and reports the written GitOps revision.
Feature SHA deployments require an exclusively coordinated and separately
reviewed staging-01 lane with isolated credentials, storage and network.
The writer additionally checks the isolated namespace and the owner
enablement variable `NESSION_SNAPSHOT_ISOLATED_LANE`. An approved staging-01
snapshot targets `environments/staging-01/isolated/kustomization.yaml` in
`nession-staging-01`. The existing `environments/staging-01/nession` overlay
continues serving its legacy routes in `nession`. Approval of a build request
grants no rollout authority.

Use the writer's exact revision with `Deploy / Identity`. The observer
reads the GitOps snapshot artifact ID, authenticates the build manifest,
and verifies the declared index and the ready workloads' index or platform
digests. The existing ingest publishes the receipt to `acceptance-results`.
The deployed Case uses that stored binding and retains the source SHA even
if the development branch moves. Snapshot Actions artifacts are retained
for 90 days. The GitOps digest pins and ingested deployment records retain
their identities independently of the Actions archive.

The existing staging release and automatic deployment path retains its
version 1 provenance. Production remains in the qualified, versioned
release flow and the snapshot writer rejects it before any GitOps change.

### First-party shared-staging observation dispatch

The canonical `E2E / Staging Lanes` workflow on trusted `main` may dispatch a
read-only shared-staging `Deploy / Identity` observation with the exact pinned
GitOps revision and its own run/attempt provenance. `Deploy / Identity`
re-reads the caller and source runs, source job, and dispatch step through
GitHub's API before accepting the `first-party-snapshot` route. The route is
limited to `staging` snapshots, rejects Issue/allocation inputs, and denies
non-canonical workflows, wrong branches/events/refs, mismatched run identities,
and missing or malformed provenance. `scripts/ci/snapshot-provenance.mjs`
accepts this first-party context only for read-only `read` and
`read-components` after the policy selects `first-party-snapshot`; snapshot
creation (`prepare`/`emit`), `mirror`, and owner/Issue routes retain their
existing authorization boundaries. Owner manual routes, Issue routes,
`staging-01`, and production boundaries are unchanged. This dispatch is
read-only observation; it never deploys or expands the identity boundary.

## Role-selective component identity (#5169)

A role-selective update moves selected components (normally `server`) to a new
snapshot while every retained role keeps the exact artifact it already runs.
The GitOps overlay expresses this additively:

- `nession.dev/snapshot-artifact-id` remains the primary (updated) artifact;
- `nession.dev/snapshot-artifact-id-<role>` pins each retained role's own
  artifact;
- `nession.dev/updated-roles` names the roles that move.

`snapshotOverlayReference()` in `scripts/deployment-identity-policy.mjs` is
the single parser/validator for that annotation set. It returns the primary
identity plus a per-role artifact/source/config map, and rejects a partial
selection: every retained role must declare its own explicit artifact
annotation (it may equal the primary after a legitimate rollback), updated
roles must share one primary identity, and at least one role must be retained.
`nession.dev/updated-roles` is a literal list, not a sparse override: every
registered role is either updated or explicitly retained. The returned
`selective` flag distinguishes an explicit updated/retained split from a
uniform snapshot even when every role happens to pin the same artifact.

The authenticated component provenance document
(`kind: nession_component_build_provenance`, `schema_version: 1`) records one
manifest, artifact id/digest, manifest SHA-256 and snapshot build source per
role. `Deploy / Identity` stages it through
`issue-environment-snapshot.mjs stage-components` (Issue lane) or
`snapshot-provenance.mjs read-components` (owner lane), and the collector
authenticates every artifact independently before attesting. It never
combines component provenance with a single build source.

A role-selective receipt remains `schema_version: 2` but adds `components[]`:
`{role, source_sha, build_config_digest, artifact_id, retained, build}` for
every registered role. Top-level `source_sha`/`build`/`images[]` remain the
primary updated identity, so existing readers keep their meaning. A receipt is
valid only when at least one role is retained; promotion identity rejects
component receipts because a staging release must remain one build. Deployed
Case bindings expose the same `components` projection.

The Issue command `/env deploy <sha> roles=server` records the selective
intent. The lifecycle carries each retained role's prior authenticated
component forward, and the GitOps writer sets images and replicas only for
updated roles. A first deployment must be all-role because there is no prior
component identity to retain. Before committing, the writer renders the
overlay before and after its edits and fails closed unless every retained
role's PodTemplate is byte-identical and every updated role's template differs
only in its one component image. Identity annotations are scoped out of
PodTemplates, because Kustomize `commonAnnotations` would otherwise change the
PodTemplate hash and restart the retained pods the update must preserve.

A role-selective receipt on the managed Issue lane additionally binds the
measured live state. `storage` is the registered shared claim from
`development-environment-topology.mjs`, re-verified Bound/ReadWriteMany with
its exact claim and volume UIDs. `rollout_observation` is at most 64 strictly
increasing read-only samples taken by the trusted `Deploy / Identity` wait
loop; each sample covers every registered workload with Deployment
name/UID/generation/observed generation/replica counts, the effective
strategy, and the owned pods' UID/creation/deletion time/readiness/phase/
reason/digest. Every sample must agree with the attested workload identities,
the last sample must equal the attested generation, and retained roles must
show the same continuously Running/Ready pod instances in every sample. The
receipt is evidence of what was observed, not an assumption of zero downtime:
the deployed Cases read the series to prove cold-pull overlap, failed
readiness retraction and measured availability, and report a missing
observation as Pending rather than inferring it.

Nothing in this section changes the staging release flow: staging promotion
and production continue to require a uniform build.
