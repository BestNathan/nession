---
title: "Nession Gate execution architecture integrity"
description: "One canonical Gate catalog for reusable blocking checks, protected route inspection, and evidence-bound native exceptions"
topic: workflows
categories: ["architecture", "ci", "security", "workflows"]
status: verified
created_at: 2026-12-18T07:17:25Z
updated_at: 2026-12-18T07:17:25Z
sources: ["https://github.com/BestNathan/nession/blob/632e0ed91d9faa6e9bbbcf0afd883a8a3934b69a/gates/README.md", "https://github.com/BestNathan/nession/blob/632e0ed91d9faa6e9bbbcf0afd883a8a3934b69a/scripts/ci/gate-architecture.mjs", "https://github.com/BestNathan/nession/blob/632e0ed91d9faa6e9bbbcf0afd883a8a3934b69a/scripts/ci/gate-execution-routes.mjs", "https://github.com/BestNathan/nession/blob/632e0ed91d9faa6e9bbbcf0afd883a8a3934b69a/scripts/ci/quality-plan.mjs", "https://github.com/BestNathan/nession/blob/632e0ed91d9faa6e9bbbcf0afd883a8a3934b69a/scripts/ci/quality-plan-bundle.mjs", "https://github.com/BestNathan/nession/issues/5451", "https://github.com/BestNathan/nession/pull/5454", "https://github.com/BestNathan/nession/issues/5453"]
---

# Nession Gate execution architecture integrity

## Canonical route ownership

Reusable repository-blocking checks belong to the existing Gate catalog. Workflows, composite actions, Git hooks and Just recipes invoke the registered runner, a registered Gate ID or suite, and the canonical Quality planner selects applicable Gates. The `gate-architecture` Gate inspects literal selectors and recognizable reusable check commands in these execution entrypoints, including supported shell interpreters, environment and timeout forwarding, statically reachable shell wrappers and compound command constituents. It rejects unknown selectors, wrapper cycles, unresolved protected Quality routes, direct Gate adapters and duplicate planner or receipt entrypoints. The protected Quality planner and policy preflight read candidate Git objects as data, classifying reusable checks with the union of the protected and candidate catalog command declarations. Candidate metadata edits cannot remove a protected command signature from this comparison.

Build and provisioning orchestration remain legitimate where the existing contracts require them. Existing inline artifact assertions, the verified Prometheus provisioner and Store duplicate prerequisites have narrowly bound exceptions in the checker. Exception provenance and expiry govern migration or repair. The detector is a bounded static shell-grammar audit; generated commands and arbitrary program internals require separate applicable controls. The executable catalog, checker and [Gate documentation](https://github.com/BestNathan/nession/blob/632e0ed91d9faa6e9bbbcf0afd883a8a3934b69a/gates/README.md) own current details.

## Chrome native evidence boundary

The architecture Gate binds the separately authorized legacy Linux Chrome workflow, adapter and AppArmor profile by exact Git blob identity. It detects changed or additional direct entrypoints and enforces the recorded UTC expiry. The reviewed extraction and ancestry repairs are [#5476](https://github.com/BestNathan/nession/pull/5476) and [#5490](https://github.com/BestNathan/nession/pull/5490). The [legacy Linux run 50118528843](https://github.com/BestNathan/nession/actions/runs/50118528843/attempts/1) observed the actual sandboxed renderer lifecycle and teardown. Retirement of the legacy route requires a registered native Gate and a trusted, exact-source receipt that independently observes renderer isolation and teardown under the applicable protected capability. That replacement is tracked by [#5453](https://github.com/BestNathan/nession/issues/5453); it remains pending as of the Guard merge. A passing static Guard is evidence of routing integrity only. The specific runtime acceptance obligations in #5307 and #5308 retain their own source and authorization requirements.

## Evidence

[#5454](https://github.com/BestNathan/nession/pull/5454) merged at `632e0ed91d9faa6e9bbbcf0afd883a8a3934b69a` with a tree identical to the exact candidate `f52e3e3c5d88a37da939e6ee08c9e45ba6b00aa6`. [Quality run 50244591395, attempt 1](https://github.com/BestNathan/nession/actions/runs/50244591395/attempts/1) and the [architecture Gate job](https://github.com/BestNathan/nession/actions/runs/50244591395/job/154965421014) passed. The Guard's deterministic fixtures exercise the static detection and exception boundaries; exact-head protected checks govern integration, and [#5451](https://github.com/BestNathan/nession/issues/5451) retains the separate required native acceptance proof.

## Related knowledge

- [Nession CI, E2E and acceptance qualification timing](nession-ci-e2e-and-acceptance-qualification-timing.md) — applicable Quality and source-aligned acceptance scope.
- [Nession GitHub Actions workflow domains and trust boundaries](nession-github-actions-workflow-domains-and-trust-boundaries.md) — workflow authority and protected execution.
