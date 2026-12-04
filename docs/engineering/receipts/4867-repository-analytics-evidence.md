# #4867 repository analytics resource and precision receipt

- Issue: [#4867](https://github.com/BestNathan/nession/issues/4867)
- Pull request: [#4894](https://github.com/BestNathan/nession/pull/4894)
- Collected: 2026-12-03 (UTC) on the feature worktree
- Tool code revision: `fb631da127520d9303cfb65799dec647c591f610`
- Analyzed source revision: `0579a3613f8a967cb64fea839d816f32192582e1` (Main)
- Fixed analysis day: `2026-12-02` (Asia/Shanghai); 90-day window `2026-09-04..2026-12-02`
- Consumer: PR-stage read-only Acceptance Agent for SC-02/SC-03/SC-05
  (`when: pr`, `method: agent`). This is developer-run evidence, not a trusted
  CI receipt or a publication verdict; trusted exact-head CI is linked below.

## Environment

- Darwin 27.2.0 (arm64), 10 CPUs, 24 GiB RAM, Node `v24.16.0`.
- Locked parsers: tree-sitter `0.21.1`, tree-sitter-bash `0.23.3`,
  tree-sitter-rust `0.21.0`, tree-sitter-typescript `0.21.2`,
  tree-sitter-javascript `0.21.4` (`scripts/repository-analytics/parser-deps`).
- `cloc` 2.02, sha256 `373b4424acdf4bfb38e735a85c8a0e5731ee789e2fd95df2618d254cbdb7f355`;
  `scc` 4.1.0, sha256 `53585861b69e6731655d6cd1b4be371e212b003b23a769f9eef34b879b3bc14b`.
- Every benchmark scenario runs in a fresh child process with an explicit Fact
  Store lifecycle; the parent samples the whole process tree every 200 ms
  (`ps` on Darwin, `/proc` on Linux) and reports tree RSS separately from the
  child's own `maxRSS`.

## Commands

```bash
# Core matrix (3 isolated runs per scenario)
node scripts/repository-analytics/benchmark.mjs \
  --repo <worktree> --head 0579a3613f8a967cb64fea839d816f32192582e1 \
  --parser-dir <worktree>/scripts/repository-analytics/parser-deps \
  --to 2026-12-02 --runs 3 \
  --scenarios cold-full-stock,warm-full-stock,cold-day,warm-day,cold-3day,cold-7day \
  --out docs/engineering/receipts/4867/bench-core.json

# 90-day backfill in 13 seven-day batches, shared persistent store, 3 runs
node scripts/repository-analytics/benchmark.mjs \
  --repo <worktree> --head 0579a3613f8a967cb64fea839d816f32192582e1 \
  --parser-dir <worktree>/scripts/repository-analytics/parser-deps \
  --to 2026-12-02 --runs 3 --scenarios 90day-batched \
  --out docs/engineering/receipts/4867/bench-90day.json

# Independent cloc/scc line-kind comparison and daily canonical digests
node scripts/repository-analytics/verify-real.mjs \
  <worktree> 0579a3613f8a967cb64fea839d816f32192582e1 \
  <worktree>/scripts/repository-analytics/parser-deps \
  /opt/homebrew/bin/scc /tmp/cloc 2026-11-30 2026-12-02 \
  docs/engineering/receipts/4867/verify-real.json
```

Machine-readable reports: [bench-core.json](4867/bench-core.json),
[bench-90day.json](4867/bench-90day.json),
[verify-real.json](4867/verify-real.json).

## SC-05: cold / warm / day / backfill resource measurements

| Scenario | median | max | process-tree peak RSS | single-process maxRSS | budget |
|---|---:|---:|---:|---:|---|
| cold-full-stock | 27,843 ms | 28,128 ms | 766 MiB | 556 MiB | hard pass; 15 s target missed |
| warm-full-stock | 359 ms | 369 ms | 112 MiB | 112 MiB | pass (≤1 s) |
| cold-day | 31,311 ms | 31,523 ms | 750 MiB | 587 MiB | pass (≤5 min) |
| warm-day | 2,457 ms | 2,478 ms | 167 MiB | 118 MiB | pass (≤30 s) |
| cold-3day | 38,925 ms | 40,917 ms | 758 MiB | 590 MiB | hard pass |
| cold-7day | 59,503 ms | 60,612 ms | 780 MiB | 569 MiB | hard pass (≤1 GiB) |
| 90day-batched | 363,104 ms | 363,431 ms | 695 MiB | 514 MiB | hard pass |

Cold full phases (3 runs): inventory 0.59–0.72 s, resolve 25.6–27.4 s,
apply 27–36 ms; 4213 parse calls, 14 worker batches, worker time 24.8–26.5 s.
Cold day: 5930 blobs / 58,263,043 B, 4363 parse calls; stock 28.4–29.1 s,
flow 2.1–2.2 s. Cold 7-day: 6729 blobs / 94,202,737 B, 4970 parse calls;
semantic flow 15.3–17.9 s. The 15 s cold-full target is reported as
`miss_target` and is not relaxed: the gap is native parser throughput
(worker_time ≈ resolve_ms), not cache/read or memory governance.

Cache behavior is measured, not inferred. Cold full reads 5739 unique blobs
(50,049,348 B) and writes 8,351,744 B / 2039 SQLite pages. Warm full runs with
0 blob reads, 0 parser calls, and 5752 physical + 4217 syntax + 5701 path
hits. Warm day runs with 0 blob reads, 0 parser calls, and 6457 physical +
4947 syntax + 6406 path hits. Cold/warm canonical digests are identical:
full `82328c5e0a2abc5239263c34e2cd46f40824e85c9d63b40580805d10a703a013`,
day `055fef2f1194d640bc98aba7eba8218139de56b5fed77e96092fd87031b2a457`.
All three runs of every scenario produce one digest. 3/7/90-day RSS stays
bounded (766/758/780/695 MiB), so neither history days nor parse count grows
the process-tree footprint.

90-day batched: 13 batches, 90 measured days, 1581 commits, 16,910 changed
file records, 702 renames, 12,777 parse calls, 16,945 blobs / 220,047,263 B
input, 767 worker batches, worker time 187.6 s, final store 30,691,328 B /
7493 pages; 3/3 digests identical.

## SC-02 / SC-03: independent sample comparison and classification report

`verify-real.json` records 25 independent samples (5 each for Rust, TypeScript,
TSX, JavaScript, Shell) chosen deterministically by OID. Result: 20 exact
matches, 5 explained differences, 0 unresolved.

The five explained rows are Shell files where `cloc` 2.02 counts the shebang as
code while the canonical line map and `scc` 4.1.0 treat it as a comment
(`code +1 / comment_only −1`): `gates/checks/rust-test-unit.sh`,
`gates/checks/web-coverage.sh`, `gates/checks/dev-workspace-commit.sh`,
`scripts/lib/git-diff-base.sh`, `scripts/seed-worktree-base.sh`. The two
TypeScript/TSX samples that differed in the original baseline now match both
tools exactly after grammar-gap comment recovery.

The same report records whole-repository classification output for the pinned
SHA: `rule_hits` for automation/configuration/deployment/documentation/gate/
pages/product-source/repository-metrics-tooling/skill/test/workflow paths, and
diagnostics `parse_error=14`, `parser_unavailable=1484`,
`unclassified_lines=95230`. Daily canonical digests for 2026-11-30/12-01/12-02
are `cf52bcb77e5d6e5074f11dadf8b8a5fdaa2d9b9866f7419cbe20ba6c41657877`,
`e3ff4ee2f8c89aee58928c32965b9b58738afc2506d212af72225756672f5f31`,
`c23686771e08b3317835052675870fece35644134f3bf06d77fff59d919d89c3`;
they equal the daily records produced by the no-cache full run. Precision did
not regress: diagnostics are unchanged from the pre-optimization collector.

## Exact-head CI and Gate evidence

- PR #4894 `fb631da12`: Quality [47038562266](https://github.com/BestNathan/nession/actions/runs/47038562266)
  (scope/tooling-check/rust-check/web-tests/web-check success), E2E
  [47038562231](https://github.com/BestNathan/nession/actions/runs/47038562231),
  Pages [47038562356](https://github.com/BestNathan/nession/actions/runs/47038562356),
  Case Smoke [47038562233](https://github.com/BestNathan/nession/actions/runs/47038562233).
- Local `./gates/run --suite quality-tooling`: 90/91; the only failure,
  `cloudflare-site-dns-selftest`, is the Linux-only `/proc` self-test on macOS.
  The same `scripts/ci/site-dns-tunnel.sh self-test` passes in
  `ubuntu:24.04` Docker, and the exact-head Linux `tooling-check` passes.

## Limits

This receipt is developer-run evidence. It does not prove a scheduled Main
publication, CAS/receipt readback, public Pages readback, or SC-09/SC-10; those
remain Pending until the trusted Main Metrics publisher and Pages Deploy run.
It does not authorize merging or mark any SC Pass by itself.
