# Session Image Mounts — #4887

[Requirement](https://github.com/BestNathan/nession/issues/4887) · candidate design, synthetic fixture only.

## Scenario / fidelity contract
- Surface: existing Sandbox capability-local Images crop, not a full Web/App shell. Source baseline main cae12345a9596c3343098448242a076dc4c241bc: SandboxWorkspace.tsx (Overview/Images/Workspaces/Policies), SandboxImagesPanel.tsx (canonical Images panel + Distribution), SandboxPlugin.ts (prepare/cache observations). Existing WorkspacePanel owns page depth/back, WorkspaceShell owns capsule; neither is duplicated in this crop. Candidate change: Mounts within Images, shared Library Mount action. Non-Images sections are static context labels, not mocked navigation.
- Goal: select a registered image in Native Session, choose optional safe alias, acquire temporary lease, see its actual scope and release; observe a shared mount retained by Capability or Sandbox. Distinguish cache, physical mount and Session use; no hot injection.
- Click Mounts or Library, select image, optional alias, Mount, inspect path, copy, release. External fixture controls simulate Native/Sandbox, partial/offline/empty, failed preparation then retry, and Reset.
- State: simulated in memory; no real registry, cache, credentials, Agent, subprocess, persistence or network. Sample digest abbreviations are not real identifiers. Cancel is a mock; real pending operation must reconcile with server outcome.
- Responsive preview 1180/1024/390/375 using shared presentation frame; same capability crop adapts to width, not full product App navigation. Product styling is a neutral approximation, not pixel identity; full Web/App shell and fixture visual parity unverified.
- Authoring verification: 8 deterministic reducer assertions executed (invalid alias, pending, fail, retry success, managed refusal, independent shared lease, offline refusal, empty). Static markup and shared frame references reviewed; actual Chromium interaction/geometry/focus/clipboard and HTTPS publication readback unverified at source creation. Production acceptance is separate; no evidence claimed.
- Non-goals: Agent-level UI, arbitrary absolute mount targets, dynamic Sandbox injection, Claude packaging migration, persistent bindings.

Run by opening index.html through the shared prototype static site.