# Frontend install and build measurements for #2745

These are measurements for [PR #5726](https://github.com/BestNathan/nession/pull/5726). Quality, E2E, artifact provenance and Acceptance each require their own successful receipts. This report records measured samples and has no authority to set their status.

## Local install and storage

Both worktrees used the same Mac, Node 24, one private empty cache/store per manager and sequential Web → E2E → Pages installs. npm used ci without audit or funding. pnpm used selected frozen project locks, a same-volume hardlink store and independent node_modules. Pages disabled install scripts under pnpm. Warm B starts without node_modules. Warm A reuses A after the cold install. Warm trials requested offline mode. Wall seconds from Python monotonic timing, one run per cell. Excludes browser and OS provisioning, Rust and dist.

| Tool | Cold A | Warm B | Warm A |
| --- | ---: | ---: | ---: |
| npm Web / E2E / Pages | 29.180 / 2.644 / 3.813 | 7.717 / 0.301 / 0.793 | 7.453 / 0.409 / 1.072 |
| pnpm Web / E2E / Pages | 31.411 / 2.134 / 3.420 | 6.907 / 0.364 / 0.861 | 1.626 / 0.718 / 0.524 |

Cold total regressed from 35.637 to 36.965 s with a registry retry. Warm B was 8.811 vs 8.132 s. Warm A was 8.934 vs 2.868 s. npm ci replaces an existing tree. The largest warm delta comes from retaining that tree. E2E warm installs regressed. Baseline and candidate use the same direct package versions, with missing direct imports declared at previously locked resolutions. The initial Web build was 31.119 s (TS 14.590, Vite 16.453). Candidate 44.886 s (TS 27.015, Vite 17.769) overlapped other tests and needs an isolated rerun. Pages UI Vite 458 vs 600 ms. No build speedup claimed.

Allocated bytes counted via lstat st_blocks × 512 deduplicated across store/cache then worktrees by device and inode, with no symlink traversal. npm cache 98,365,440 + A 564,645,888 + B 564,465,664 = 1,227,476,992 bytes. pnpm store 482,623,488 + A 1,949,696 + B 1,884,160 = 486,457,344 bytes. This measures allocated file blocks on the tested volume, excluding filesystem metadata outside those paths. Hardlink import was explicitly selected for this measurement. Default clone behavior on other filesystems can differ. Subsequent independent offline frozen installs verified each project materialized its own executable directory and all three rejected stale manifests.

## Web build

The npm checkout at 7de6e2b877 and pnpm candidate at cae4271431 used the same Web source, tsconfig, Vite config, timing wrapper and generated design inputs. Each ran the normal Web build with dependencies installed on the same Node 24 host. The interleaved order was PNNPPNNP then NPPNNPPN (P = pnpm, N = npm). All 16 builds succeeded. Each column reports its own median in seconds across eight runs.

| Manager | Wall | TypeScript | Vite | Font licensing | Other elapsed |
| --- | ---: | ---: | ---: | ---: | ---: |
| npm | 23.015 | 10.920 | 11.609 | 0.066 | 0.209 |
| pnpm | 24.325 | 11.845 | 11.835 | 0.062 | 0.289 |

Wall time increased 1.310 s (5.7%). Six of eight adjacent pairs were slower under pnpm. A sequential pair (36.211 vs 57.271 s) overlapped other checks. Eight direct Node invocations of the installed TypeScript compiler with no emit and extended diagnostics gave medians of 12.085 vs 12.195 s and 2,890 vs 2,877 input files. That smaller isolated difference leaves the cause of the full-build slowdown unresolved.

## GitHub Actions Web path

Linux x64, Node 24. Read the install step and job timestamps for the same Web unit/integration owners. The window starts at the earlier job start and ends at the later install completion. It includes job staggering, bootstrap and cache restore. It excludes queue time before either job starts and does not sum parallel jobs. Times are seconds, unit / integration. The cache column describes log evidence for those two jobs.

| Quality run and attempt | SHA | Cache | Install | Job wall | Window |
| --- | --- | --- | ---: | ---: | ---: |
| [npm baseline](https://github.com/BestNathan/nession/actions/runs/51981356892/attempts/1) | 7de6e2b877 | npm hit | 66 / 43 | 119 / 174 | 83 |
| [Bridge on npm source](https://github.com/BestNathan/nession/actions/runs/52221375194/attempts/2) | 41af3ef8a4 | pnpm store miss, npm ci | 49 / 59 | 98 / 224 | 164 |
| [pnpm cold](https://github.com/BestNathan/nession/actions/runs/52228870051/attempts/1) | d6d20dc755 | miss | 8 / 8 | 72 / 187 | 55 |
| [pnpm warm](https://github.com/BestNathan/nession/actions/runs/52231782523/attempts/1) | 676aa47c9f | exact key hit | 5 / 4 | 51 / 172 | 41 |

The two pnpm runs used the same Web key. Both cold jobs downloaded 914 packages and both warm jobs reused 914 with zero downloads. The warm cache restore steps took 2 and 3 s. The cold integration job took 13 s longer than the original baseline despite its shorter install. On the warm run the integration Gate itself took 147 s compared with the original 116 s. The faster dependency step therefore saved only 2 s on the longer job relative to the original hit. Runner contention, job start offsets and changes in test workload can affect these results. Both migrated runs had failures in other checks.

To repeat, select the exact Quality run and attempt, record the two jobs' start and completion and the Web install step boundaries, then confirm the store key and pnpm reused/downloaded counts in those jobs' logs. Keep the same lock inputs across miss and hit and use a clean dependency tree per job.
