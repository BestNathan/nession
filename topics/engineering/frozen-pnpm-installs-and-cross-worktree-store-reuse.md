---
title: "Frozen pnpm installs and cross-worktree store reuse"
description: "One Node 24 package-manager pin, independent Web, E2E and public Pages locks, shared immutable content and source-bound Web dist"
topic: engineering
categories: ["build-cache","ci","frontend","worktree"]
status: verified
created_at: 2026-12-28T10:58:00Z
updated_at: 2026-12-28T10:58:00Z
sources: ["https://github.com/BestNathan/nession/issues/2745","https://github.com/BestNathan/nession/pull/5726","https://github.com/BestNathan/nession/blob/e3021bfdc16bc41d0f8b7ec54cae7258e81be13e/package.json","https://github.com/BestNathan/nession/blob/e3021bfdc16bc41d0f8b7ec54cae7258e81be13e/pnpm-workspace.yaml","https://github.com/BestNathan/nession/blob/e3021bfdc16bc41d0f8b7ec54cae7258e81be13e/scripts/ci/web-build-artifact.mjs","https://github.com/BestNathan/nession/blob/e3021bfdc16bc41d0f8b7ec54cae7258e81be13e/gates/checks/pages-native-offline.sh","https://github.com/BestNathan/nession/blob/e3021bfdc16bc41d0f8b7ec54cae7258e81be13e/docs/engineering/frontend-install-2745-measurements.md"]
---

# Frozen pnpm installs and cross-worktree store reuse

## Decision

The repository pins `pnpm@10.34.10` for Node 24 in package.json. Each frontend owns its manifest, pnpm lock and node_modules. Select one directory from the root with `pnpm --filter ./web --fail-if-no-match install --frozen-lockfile` or the equivalent E2E or Pages filter. Keep the root lock separate: its empty importer records shared resolver settings. Each worktree owns its links, generated executables, Vite state and dist.

Pages owns its React and Vite UI. Native projection and prototype security checks can run with Node alone before installing frontend dependencies. Only the credential-free UI builder needs Pages packages. The authenticated publication phase receives a validated artifact. Agent CLI bootstrap has a different lifecycle.

## Context and evidence

Independent locks keep a Pages dependency edit out of the Web install key. Reuse a same-volume pnpm store for immutable content. Measure two clean worktrees together with the manager cache or store and count allocated blocks once per device and inode. Record whether the second install starts from an empty dependency directory. Hardlinks and filesystem clones require different accounting.

A browser binary, a successful Web build, and a trusted regression receipt have different identities. The browser cache follows the E2E lock and a launch check. Web restore validates the exact source, producer attempt, Node and pnpm toolchain, locked inputs, Vite environment and file hashes. A rejected restore must fall back to the existing cold build. Preview still needs local Vite for the HTTP and WebSocket proxy.

[Measured installation and build evidence](https://github.com/BestNathan/nession/blob/e3021bfdc16bc41d0f8b7ec54cae7258e81be13e/docs/engineering/frontend-install-2745-measurements.md) records the store and both worktrees together. In the pinned CI comparison the two Web installs took eight seconds each cold, then five and four seconds warm. Both warm jobs reused all 914 packages. Job overlap affects the elapsed install window. The local Web build median increased 5.7%, so report install and build separately. The [CI builder probe](https://github.com/BestNathan/nession/actions/runs/52228896293) only covered the two Web stages.

For the Rust build boundary see [Local Rust build cache and per-worktree target disk bounds](local-rust-build-cache-and-per-worktree-target-disk-bounds.md).

## Limits and when to revisit

[Main Quality](https://github.com/BestNathan/nession/actions/runs/52275783474) passed on the merged source. The builder probe verifies packaging inputs only. Verify deployed identity separately before attributing staging behavior to a build. Recheck physical disk usage when changing filesystems or import methods. Investigate build time independently of install cache hits.
