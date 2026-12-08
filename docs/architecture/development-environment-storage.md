# Development environment storage and shared PVC contract

**Owner decision (2026-12-08), #5028.** Target architecture for the Issue-owned development environment pool. This supersedes the initial per-slot namespace and dynamically provisioned PVC bootstrap proposal. The architecture is approved; live activation and acceptance remain subject to verified evidence. [Deployment Identity](deployment-identity.md) owns deployment receipts.

## Storage is infrastructure, not an allocation

The platform owns NFS exports, PVs, PVCs, capacity and access policy. Nession consumes an explicitly registered, already Bound, persistent RWX claim. An Issue allocation reserves compute capacity and exclusive use of logical directories, not a storage volume. No per-Issue/per-slot dynamic PVC/PV provisioning, new StorageClass, provisioner installation, new NFS export or volume reclamation belongs to the environment pool. A missing or unsuitable approved claim makes the slot unavailable, not a reason to provision storage.

The existing shared staging overlay uses pre-existing NFS storage with subPath mounts. Legacy staging-01 uses static prebound Retain PV/PVC pairs on its own NFS directories. Preserve these historical mounts and data until explicitly migrated. The isolated-namespace bootstrap's nfs-client claims remained Pending without a dynamic provisioner; that is not the target architecture. See [shared staging](https://github.com/BestNathan/nession/blob/gitops/environments/staging/nession/kustomization.yaml), [legacy staging-01](https://github.com/BestNathan/nession/blob/gitops/environments/staging-01/nession/pv-pvc.yaml) and [owner clarification](https://github.com/BestNathan/nession/issues/5028#issuecomment-7505085261).

## Namespace and directory isolation

PVC references are namespace-scoped. Use the approved claim namespace (currently nession), rather than creating a namespace and PVC per slot. Separate workloads through unique names, per-slot labels/selectors, service identities, scoped credentials and routes, and ingress/egress NetworkPolicies. Production and existing shared/legacy staging state are outside the pool.

[#5136](https://github.com/BestNathan/nession/pull/5136) proposes the existing Bound RWX claim nession/nession-server-data-staging. This is a candidate registration, not proof of a successful mount. Verify actual claim identity and backing storage before activation.

Example registered layout:

```text
approved shared RWX PVC
├── existing staging and legacy paths   # never pool-owned
└── nession-issue-environments/
    ├── staging-01/
    │   ├── server-data/                 # Server + Agent: /data
    │   └── claude-home/                 # Agent: /root/.claude
    └── staging-02/
        ├── server-data/
        └── claude-home/
```

Trusted topology maps each slot and role to fixed allowed subPaths. Callers cannot supply arbitrary claims or paths. Server and Agent within one slot share intended data, including NESSION_HOME and EROFS cache layout; Agent home is separate per slot. Mutable databases, session state, configuration, credentials and workspaces must not cross independent allocations. Same-Issue redeployment preserves its state. No product or cleanup container mounts the shared root, a parent, another slot or legacy data. Validate canonical paths and reject traversal, symlinks, aliases and overlap. No alternative raw NFS mount or privileged host access for branch-controlled workloads. Mount restrictions, backend access, Pod identity and network policy must jointly enforce the boundary; subPath alone is not a security sandbox.

## Allocation lifecycle and recovery

The existing trusted GitOps writer owns environment_id, owner_issue, allocation_id and lifecycle. The registered topology determines storage paths; no new storage service or allocation database is required.

| Operation | Storage behavior |
| --- | --- |
| Acquire | Verify approved Bound claim and clean available slot paths; allocate exclusive ownership; initialize only fixed directories via the trusted path if needed. |
| Deploy/redeploy | Recheck owner and allocation fence; mount registered subPaths; preserve data across SHA changes and failures. |
| Release/Issue close | Recheck fence; retain evidence; stop owned workloads and verify quiescence; revoke temporary access; reset only owned mutable directories and verify cleanup. |
| Reacquire | Require observed cleanup, fresh allocation identity and credentials. |
| Failure/retry | Keep slot unavailable until verified; stale operations cannot modify a later allocation. |

Cleanup is authorized, bounded, owner-controlled and restricted to exact slot subPaths, with no shared-root mount, symlink following, arbitrary path input, unnecessary API token or egress. Failure to prove ownership, path, quiescence or cleanup leaves the slot unavailable. Never delete/reclaim shared PVC/PV, backing export, shared root, legacy or other slot data, or retained evidence. Repeated cleanup is safe for the same allocation and refused for stale allocations.

The platform registers each exact claim/PV pair and resolves the canonical slot directories, their inode identities and overlapping paths or aliases. To use registration as ongoing release proof, protected platform enforcement must prevent other workloads from mounting the reserved directories through any volume alias and prevent branch-controlled workloads from altering slot network isolation. The release observation must establish that the registered enforcement is still in force for the exact allocation and GitOps revision.

Without enforceable exclusivity, an explicit release can use a fresh authenticated platform consumer and effective network-policy inventory, paired with the observer's read of the named Bound claim and PV. A namespaced NetworkPolicy controls traffic and does not authorize storage exclusivity. If neither proof path is available, the writer holds the allocation in `releasing` after requesting shutdown and credential rotation. It neither cleans the paths nor returns the slot to the pool. Routine close reconciliation does not collect a full-cluster inventory or open a Kubernetes tunnel.

The writer verifies the scoped cleanup Job and then stages a separate tokenless Job that reads only the allocation credential key. It checks the mounted replacement and emits a receipt with the transition, cleanup and native execution identities. The same GitOps transaction archives the verified release receipt and frees the slot. Historical deployment evidence remains in the existing Run Store.

## Activation and acceptance

Before a slot becomes usable or a deployed criterion passes, trusted GitOps and Deployment Identity owners must verify:

- Approved claim is Bound, RWX, persistent and in the workload namespace. Actual claim/PV identity and backing storage, not desired YAML alone, are checked.
- Rendered and live mounts match registered disjoint subPaths; required roles are Ready with expected digests and startup/health results. Prove intended read/write access and separation without inspecting or modifying other environments' data.
- Selectors, service identities, scoped credentials, routes and network boundaries match topology; shared/legacy staging and production are unchanged.
- Allocation, full source SHA, artifact manifest, GitOps revision, observation and deployed Case are bound to authenticated evidence, retained independently of the live slot.
- Controlled release/reacquisition proves owned-path cleanup, stale-allocation rejection and preservation of shared claim and other environments. Missing/failed proof stays Pending/Fail.

Migrate the inactive bootstrap through the existing trusted writer only after checking consumers, claim identity and rollback. Do not delete existing PV/PVCs or data to make the design work. #5027 SC-03 requires verified revised topology and an exclusive window. #5029 must not enable global admission until dependencies have actual accepted evidence. Backend provisioning, capacity and production storage migration are platform concerns outside this MVP.
