---
title: "Nession Gate execution architecture integrity"
description: "One canonical Gate catalog for reusable blocking checks, protected route inspection, and evidence-bound native exceptions"
topic: workflows
categories: ["architecture", "ci", "security", "workflows"]
status: verified
created_at: 2026-12-18T07:17:25Z
updated_at: 2026-12-18T09:52:00Z
sources: ["https://github.com/BestNathan/nession/blob/632e0ed91d9faa6e9bbbcf0afd883a8a3934b69a/gates/README.md", "https://github.com/BestNathan/nession/blob/632e0ed91d9faa6e9bbbcf0afd883a8a3934b69a/scripts/ci/gate-architecture.mjs", "https://github.com/BestNathan/nession/blob/632e0ed91d9faa6e9bbbcf0afd883a8a3934b69a/scripts/ci/gate-execution-routes.mjs", "https://github.com/BestNathan/nession/blob/632e0ed91d9faa6e9bbbcf0afd883a8a3934b69a/scripts/ci/quality-plan.mjs", "https://github.com/BestNathan/nession/blob/632e0ed91d9faa6e9bbbcf0afd883a8a3934b69a/scripts/ci/quality-plan-bundle.mjs", "https://github.com/BestNathan/nession/blob/13f5691b1bb09f1e76e2e5153e2288da7052456b/gates/checks/chrome-native-linux.sh", "https://github.com/BestNathan/nession/issues/5451", "https://github.com/BestNathan/nession/pull/5454", "https://github.com/BestNathan/nession/issues/5453", "https://github.com/BestNathan/nession/pull/5502", "https://github.com/BestNathan/nession/pull/5508"]
---

# Nession Gate execution architecture integrity

## Canonical route ownership

Reusable repository-blocking checks belong to the existing Gate catalog. Workflows, composite actions, Git hooks and Just recipes invoke the registered runner, a registered Gate ID or suite, and the canonical Quality planner selects applicable Gates. The `gate-architecture` Gate inspects literal selectors and recognizable reusable check commands in these execution entrypoints, including supported shell interpreters, environment and timeout forwarding, statically reachable shell wrappers and compound command constituents. It rejects unknown selectors, wrapper cycles, unresolved protected Quality routes, direct Gate adapters and duplicate planner or receipt entrypoints. The protected Quality planner and policy preflight read candidate Git objects as data, classifying reusable checks with the union of the protected and candidate catalog command declarations. Candidate metadata edits cannot remove a protected command signature from this comparison.

Build and provisioning orchestration remain legitimate where the existing contracts require them. Existing inline artifact assertions, the verified Prometheus provisioner and Store duplicate prerequisites have narrowly bound exceptions in the checker. Exception provenance and expiry govern migration or repair. The detector is a bounded static shell-grammar audit; generated commands and arbitrary program internals require separate applicable controls. The executable catalog, checker and [Gate documentation](https://github.com/BestNathan/nession/blob/632e0ed91d9faa6e9bbbcf0afd883a8a3934b69a/gates/README.md) own current details.

## Chrome native evidence boundary

The architecture Gate binds the separately authorized legacy Linux Chrome workflow, adapter and AppArmor profile by exact Git blob identity. It detects changed or additional direct entrypoints and enforces the recorded UTC expiry. The reviewed extraction and ancestry repairs are [#5476](https://github.com/BestNathan/nession/pull/5476) and [#5490](https://github.com/BestNathan/nession/pull/5490). The [legacy Linux run 50118528843](https://github.com/BestNathan/nession/actions/runs/50118528843/attempts/1) observed the actual sandboxed renderer lifecycle and teardown.

The canonical registered native Gate replacement (`chrome-native-linux`) and trusted independent observer route under [#5453](https://github.com/BestNathan/nession/issues/5453) landed via [#5502](https://github.com/BestNathan/nession/pull/5502) (`6ab3505e9637a62b5ec1993e21d96704e1cf98a1`), observer/admission repairs [#5507](https://github.com/BestNathan/nession/pull/5507) (`242bba531f910136b1dd1a972d5da659f6c0579a`), [#5509](https://github.com/BestNathan/nession/pull/5509) (`fc4bb28324f95484ea5d5aef3e0e11eabf78cff8`), [#5510](https://github.com/BestNathan/nession/pull/5510) (`79bcf92fd8ca793e70de50816d47cf215495e3cc`), and registration PR [#5508](https://github.com/BestNathan/nession/pull/5508) (`13f5691b1bb09f1e76e2e5153e2288da7052456b`). Ordinary Quality execution on Ubuntu 24.04 x86_64 runs the pinned immutable browser and unprivileged fixture under the trusted observer, emitting an exact-source `NESSION_CHROME_MANAGED_V1` receipt bound to policy, candidate, run, attempt, and plan digest. A passing static Guard remains evidence of routing integrity only; the specific extension runtime acceptance obligations in #5308 retain their own source (`#5497`) and authorization requirements, and legacy route retirement remains governed by its recorded expiry and equivalence policy.

## Evidence

- Architecture Guard: [#5454](https://github.com/BestNathan/nession/pull/5454) merged at `632e0ed91d9faa6e9bbbcf0afd883a8a3934b69a` with a tree identical to the exact candidate `f52e3e3c5d88a37da939e6ee08c9e45ba6b00aa6`. [Quality run 50244591395, attempt 1](https://github.com/BestNathan/nession/actions/runs/50244591395/attempts/1) and the [architecture Gate job](https://github.com/BestNathan/nession/actions/runs/50244591395/job/154965421014) passed.
- Canonical Linux Native Gate (`chrome-native-linux`): [#5508](https://github.com/BestNathan/nession/pull/5508) merged at `13f5691b1bb09f1e76e2e5153e2288da7052456b` from exact candidate `91abf78c179b1adb320106512d7f4ff3b788a5c0` against protected policy `79bcf92fd8ca793e70de50816d47cf215495e3cc`. [Quality run 50268205885, attempt 1](https://github.com/BestNathan/nession/actions/runs/50268205885/attempts/1), [Gate chrome-native-linux job](https://github.com/BestNathan/nession/actions/runs/50268205885/job/155043828553), and [atomic-receipts job](https://github.com/BestNathan/nession/actions/runs/50268205885/job/155045016601) passed, emitting `NESSION_CHROME_MANAGED_V1` (`plan_digest` `7cc7074936d5a37023ca20fccfafb656b74b1c405ad264137953907d0e852657`, `browser_sha256` `0b20b130e7edd9dd51873be867761295fe0cfad490c2b9a64f95bd3cfc08fa71`, `fixture_uid: 1002`, two managed profiles independently observed at `renderer_pid_depth: 3`, `seccomp: 2`, `renderer_filters: 1`, `no_new_privs: 1`, `cap_eff: 0`, `teardown: true`).

## Related knowledge

- [Nession CI, E2E and acceptance qualification timing](nession-ci-e2e-and-acceptance-qualification-timing.md) — applicable Quality and source-aligned acceptance scope.
- [Nession GitHub Actions workflow domains and trust boundaries](nession-github-actions-workflow-domains-and-trust-boundaries.md) — workflow authority and protected execution.
