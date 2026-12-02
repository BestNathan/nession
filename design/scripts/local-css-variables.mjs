/**
 * Canonical cross-file contract for Nession runtime-measured local CSS variables.
 *
 * These variables carry live DOM measurements (capsule occlusion height, upper
 * panel clearance, fitted fixed-column terminal width) that cannot be expressed
 * as static design tokens. Both `visual-vocabulary-source.mjs` (producer/surface
 * ownership enforcement) and `visual-token-drift.mjs` (unowned-local-variable
 * detection) consume this single owner.
 */
export const LOCAL_CSS_VARIABLE_OWNERS = Object.freeze({
  '--nession-local-terminal-capsule-occlusion': ['web/src/product/terminal/capsule/hooks/useCapsuleDockClearance.ts'],
  // The upper panel's scroll clearance (#2710) is a second value from the same
  // producer. It is deliberately not folded into the fit occlusion above:
  // that one changes xterm rows, this one only scrolls the rendered screen.
  '--nession-local-terminal-capsule-panel-clearance': ['web/src/product/terminal/capsule/hooks/useCapsuleDockClearance.ts'],
  '--nession-local-terminal-content-bottom-inset': ['web/src/index.css', 'web/src/platform/terminal-runtime/capsule/occlusionScroll.ts'],
  '--nession-local-terminal-content-width': [
    'web/src/index.css',
    'web/src/platform/terminal-runtime/controller/TerminalController.ts',
    'web/src/app/fixture/FixtureTerminal.tsx',
  ],
  '--nession-local-workspace-content-bottom-inset': ['web/src/app/workspace/hooks/useWorkspaceCapsuleClearance.ts'],
  // #4115: the honest trailing extent of the element that actually scrolls,
  // and the band the Host-owned bottom actions slot spends. Both are published
  // by the same Workspace occlusion owner.
  '--nession-local-workspace-scroll-bottom-inset': ['web/src/app/workspace/hooks/useWorkspaceCapsuleClearance.ts'],
  '--nession-local-workspace-actions-bottom-inset': ['web/src/app/workspace/hooks/useWorkspaceCapsuleClearance.ts'],
});

/**
 * Static ownership of the surface that consumes each dynamic variable.
 * These prefixes intentionally approximate the React/CSS boundary; browser
 * acceptance remains responsible for computed inheritance and visual bounds.
 */
export const LOCAL_CSS_VARIABLE_SURFACES = Object.freeze({
  '--nession-local-terminal-capsule-occlusion': [
    'web/src/index.css', 'web/src/product/terminal/', 'web/src/platform/terminal-runtime/',
  ],
  '--nession-local-terminal-capsule-panel-clearance': [
    'web/src/product/terminal/', 'web/src/platform/terminal-runtime/',
  ],
  '--nession-local-terminal-content-bottom-inset': [
    'web/src/index.css', 'web/src/product/terminal/', 'web/src/platform/terminal-runtime/',
  ],
  '--nession-local-terminal-content-width': [
    'web/src/index.css', 'web/src/product/terminal/', 'web/src/platform/terminal-runtime/',
  ],
  '--nession-local-workspace-content-bottom-inset': [
    'web/src/shared/lib/workspaceScrollClearance.ts',
    'web/src/app/workspace/', 'web/src/app/experiences/', 'web/src/capabilities/',
  ],
  '--nession-local-workspace-scroll-bottom-inset': [
    'web/src/shared/lib/workspaceScrollClearance.ts',
    'web/src/app/workspace/', 'web/src/app/experiences/', 'web/src/capabilities/',
    'web/src/platform/',
  ],
  '--nession-local-workspace-actions-bottom-inset': [
    'web/src/app/workspace/', 'web/src/shared/lib/workspaceScrollClearance.ts',
  ],
});
