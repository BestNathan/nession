# Operational readback receipts

One-time sanitized evidence records that an operational precondition was met,
kept next to the executable owner that consumes them.

- `4588-tls-cutover-readback.json` — **not present.** It would prove the
  certificate/edge readiness that unblocks retiring Nession's legacy Cloudflare
  Origin CA TLS. Schema and gate:
  [`scripts/gitops-tls-contract.mjs`](../../../scripts/gitops-tls-contract.mjs)
  (run as the `gitops-tls-contract` Gate against the `gitops` branch).

  A first version was recorded on 2026-11-28 and withdrawn the same day: the
  cutover attempt it attested regressed the public staging MCP endpoint, because
  the Cloudflare origin hop reaches the Higress TLS listener without SNI and the
  chain that answers it only exists while the Ingress keeps both its `tls` block
  and `higress.io/ssl-redirect`. So `noRemainingConsumer` was not true, and the
  Gate must not be satisfied by a receipt that predates a verified cutover. The
  required ordering before a receipt may be recorded again is written in
  `environments/staging/mcp/ingress.yaml` on the `gitops` branch and in
  [`cloudflare-site-provisioning.md`](../cloudflare-site-provisioning.md).

- `4719-parallel-cutover-readback.json` — **not present.** It would prove the
  independently attested parallel public/private cutover: exact
  Nession/nsible/nitops/GitOps revisions, the actual HK/private paths, both TLS
  lifecycles and positive/negative protocol evidence, with
  `noRemainingConsumer: true`. Schema and validator:
  [`scripts/ci/site-registry/gateway-rollout.mjs`](../../../scripts/ci/site-registry/gateway-rollout.mjs),
  consumed by
  [`retire-origin-ca.mjs`](../../../scripts/ci/site-registry/retire-origin-ca.mjs).
  Missing, stale or mismatched receipts block Origin CA retirement; the
  prerequisite order and evidence checklist are in
  [`parallel-gateway-contract.md`](../parallel-gateway-contract.md). This entry
  is a Nession parent contract; #4588 still owns the actual hostname/TLS
  retirement.

- [`4796-terminal-io-stability.md`](4796-terminal-io-stability.md) — **present
  (2026-12-01).** Focused repeat-run evidence for
  [#4796](https://github.com/BestNathan/nession/issues/4796) SC-02: the 20/20
  and 10/10 `--retries=0` runs, the four-test file-reference group, and the
  seven existing file-link Acceptance Cases at
  `bb870536040d4351fad9f75403cb0028f4feffab`. Consumed by the PR-stage
  `Acceptance / Orchestrator` Agent; it is developer evidence, not a trusted
  CI receipt.

- [`4867-repository-analytics-evidence.md`](4867-repository-analytics-evidence.md)
  — **present (2026-12-03).** SC-02/SC-03/SC-05 resource and precision
  evidence for [#4867](https://github.com/BestNathan/nession/issues/4867) on
  fixed Main `0579a3613f8a967cb64fea839d816f32192582e1`: three isolated runs
  per cold/warm/day/3-day/7-day scenario plus a 13-batch 90-day backfill with
  process-tree RSS, cache hit/miss/parse counts and canonical digests, and the
  25-sample `cloc`/`scc` comparison. Machine-readable reports under
  [`4867/`](4867/). Consumed by the PR-stage `Acceptance / Orchestrator` Agent;
  developer evidence, not a trusted CI receipt.

- [`5858-ci-store-cost-comparison.md`](5858-ci-store-cost-comparison.md) —
  **present (2026-12-31).** Equivalent-workload before-vs-after CI / Store
  workflow convergence cost comparison and cutover readback for
  [#5858](https://github.com/BestNathan/nession/issues/5858) (PR `#5864`,
  merged `main` `78d4508a1adcd097e6ccd2b45ceb8b17e35b34ce`, `scheduler` rev
  15–19): anchored to the post-`#5848` baseline (`256 → 199` runs, `4.9%`
  normalized key downstream drop), documenting eliminated PR skipped
  `CI / Web Dist Reuse Proof` runs, retired `#5451` and governance drill/CAS
  duplicate steps, live Sigstore SAN verifications, live EventBridge deliveries,
  and zero new HTTP 403 rate-limiting failures.

Rules: receipts contain public facts only (revisions, gateway identity,
certificate serial/SAN/expiry, probe outcomes, Run/Attempt). Never record tokens,
private keys or sealed material. A receipt is a point-in-time attestation; when
the underlying state changes materially, supersede it with a new reviewed entry
rather than editing history silently. Rollback never requires deleting a receipt.
