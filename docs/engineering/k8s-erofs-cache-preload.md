# K8s EROFS Image Cache Persistence & Independent Pre-Download (`#5617`)

## 1. Audited Storage & Lifecycle Architecture (No Duplicate PVCs)

Both `nession-server` and `nession-agent` already mount the same persistent RWX NFS PVC at `/data` (`nession-server-data-staging` in `staging`; `prod-data` in `production` via `base/nession/deployment-{server,agent}.yaml`):

| Surface | Path on PVC (`/data`) | Owner | Survives Pod Rebuild? |
|---|---|---|---|
| Server OCI/EROFS CAS | `/data/server/images/blobs/sha256/<hex>` | `nession-server` | Yes (durable PVC) |
| Agent EROFS Cache | `/data/erofs/agents/<agent_id>/sha256/<hex>` (`AGENT_EROFS_STORAGE_DIR=/data/erofs`) | `nession-erofs::cache::ErofsCache` | Yes (durable PVC) |
| Agent Runtime FUSE Mounts | `/data/agent/mounts/physical/<layer_digest>` | `nession-erofs::mount_manager::MountManager` (`#4930`) | **No** (Pod mount-namespace runtime state; fenced by `namespace_id` + `exclusive_writer_lock`, unmounted on Session kill, re-mounted on demand after Pod rebuild) |

### Hard Separation of Concerns
- **Pre-download is strictly an independent CLI / K8s Job (`nession-server --preload-erofs`)**, never Agent startup pre-mounting and never a `toolchains.preload` business config.
- **Unified cache format**: `--preload-erofs` writes through `ErofsCache` + `CacheBlobStore` (`tmp/local-<uuid>.part` → `sha256` verification → atomic `rename` to `sha256/<hex>`), identical to `nession-agent`.
- **Uniform across Toolchains and Base Runtimes**: works identically for `io.nession.kind=tool` (e.g., `jq`, `agy`, `codex`) and `io.nession.kind=base_runtime` (`#4252`/`#4254`/`#4255`).
- **Architecture isolation**: explicit `--platform linux/<arch>` selects only the target node's child manifest/layer from an OCI Index; distinct architectures have distinct content-addressed `sha256` digests.
- **Concurrency, GC, and Lease safety**:
  - Safe to run concurrently with a live `nession-agent` Pod sharing `/data/erofs`: unique `.part` filenames + atomic `rename` avoid write races; already-verified digests are skipped with zero re-download.
  - Never touches `MountManager` or FUSE mounts; never evicts or unpins blobs (`CachePinner` protects all active mount leases).
- **Security**: fail-closed `NESSION_IMAGE_PULL_ORIGINS` and `NESSION_IMAGE_PULL_REDIRECT_HOSTS`; honors trusted `HTTPS_PROXY` / `NO_PROXY` without disabling TLS verification or forwarding `Authorization` headers across redirect targets.

## 2. Staging K8s Pre-Download Job Template (Staging Only)

Run as a one-shot K8s `Job` in namespace `nession` reusing the existing `nession-server-staging` image and existing persistent PVC `nession-server-data-staging` (never create a second PVC, never apply to production without separate approval). Set `command: ["nession-server"]` explicitly so the container invokes the binary directly without triggering the daemon entrypoint wrapper's `SERVER_AUTH_TOKEN` / MCP check:

```yaml
apiVersion: batch/v1
kind: Job
metadata:
  name: nession-erofs-preload-staging
  namespace: nession
spec:
  ttlSecondsAfterFinished: 600
  backoffLimit: 1
  template:
    spec:
      restartPolicy: Never
      containers:
        - name: preload
          image: ghcr.io/bestnathan/nession:server-snapshot-<attested-staging-sha>
          command: ["nession-server"]
          args:
            - --preload-erofs
            - --erofs-dir
            - /data/erofs
            - --server-blob-dir
            - /data/server/images/blobs
            - --agent-id
            - k8s-agent
            - --platform
            - linux/amd64
            - ghcr.io/bestnathan/nession-toolchain:jq-1.8.1
            - ghcr.io/bestnathan/nession-toolchain:agy-1.5.22
            - ghcr.io/bestnathan/nession-toolchain:codex-0.171.0
          env:
            - name: NESSION_IMAGE_PULL_ORIGINS
              value: "ghcr.io/bestnathan/nession-toolchain"
            - name: NESSION_IMAGE_PULL_REDIRECT_HOSTS
              value: "pkg-containers.githubusercontent.com"
            - name: HTTPS_PROXY
              value: "http://192.168.2.98:7895"
            - name: NO_PROXY
              value: "localhost,127.0.0.1,.svc,.cluster.local,.nhome.local,10.0.0.0/8,172.16.0.0/12,192.168.0.0/16"
          volumeMounts:
            - name: data
              mountPath: /data
              subPath: staging
      volumes:
        - name: data
          persistentVolumeClaim:
            claimName: nession-server-data-staging
```

## 3. Verification Procedure

1. Run the Job against a clean or partial `/data/erofs/agents/k8s-agent/sha256` and confirm JSON output reports `already_cached: false` on first run and `already_cached: true` on second run.
2. Enter a Host-Root Sandbox Session on `k8s-agent` mounting those digests and verify zero blob re-download from Server (mtime/inode of `sha256/<hex>` unchanged, fast mount).
3. Delete/recreate the `nession-agent-staging` Pod, confirm `/data/erofs/agents/k8s-agent/sha256/<hex>` survives with identical inodes/mtimes, enter a new Sandbox Session, and confirm zero duplicate blob download and clean FUSE mount + lease release on Session kill.

## 4. Kubernetes `/dev/fuse` Prerequisite for EROFS Mounts (`#5817`)

- **Image contents vs runtime device:** `Dockerfile.agent` already installs `erofsfuse`, `fusermount3`, and `fuse-overlayfs`, so a missing `/dev/fuse` in a Kubernetes Pod is a deployment/runtime gap rather than an image packaging gap.
- **Approved GitOps rollout required:** To enable real EROFS FUSE mounts on `k8s-agent`, update `gitops:base/nession/deployment-agent.yaml` through an operator-approved GitOps change to expose `/dev/fuse` (via a FUSE device plugin such as `smarter-device-manager` or an explicit `hostPath` `CharDevice` mount for `/dev/fuse`) together with the minimal required container `securityContext` mount capability (`SYS_ADMIN` / cluster-approved FUSE policy; avoid blanket `privileged: true` unless required by cluster runtime policy). Never mutate production Pods or cluster manifests directly bypassing GitOps approval.
- **Behavior without `/dev/fuse`:** When `/dev/fuse` is absent or inaccessible, `nession-agent` fails fast in readiness preflight (`error_kind: "unsupported"`, reporting `missing: ["/dev/fuse"]`) **before** downloading `/v2/` layers, creating intent journals, or waiting 10s for FUSE mount readiness, leaving `physical_mounts: []`. Unmounted zero-consumer `MountState::Failed` entries are reaped cleanly on acquire failure, Session cleanup, startup reconciliation, and mount observation, while active consumers (`consumer_count > 0`) and live failed unmounts (`mounted == true`) remain fail-closed. Normal non-mount tmux Sessions continue unaffected.
- **Joint acceptance with `#5813`:** Real EROFS FUSE mount → read → unmount → resource release → failed-record hygiene must be proven on a FUSE-capable Linux runtime (and in staging/production only after approved rollout). Layer download success alone never satisfies acceptance.
