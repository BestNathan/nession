# Scoped Visual Gate Routing

**Owner:** `scripts/e2e-visual-selection.mjs` + `gates/checks/e2e-visual-scoped.sh`  
**Tracking:** [#4841](https://github.com/BestNathan/nession/issues/4841)  
**Related:** [#1512](https://github.com/BestNathan/nession/issues/1512) (canonical browser tree), [#3465](https://github.com/BestNathan/nession/issues/3465) (scoped completion policy), [#4042](https://github.com/BestNathan/nession/issues/4042) / Full run `46599119412`, [#4809](https://github.com/BestNathan/nession/pull/4809)

## Why this contract exists

Staging-to-main promotion PR `#4809` (`e466e04fa3efc23d6bc0addf7bf2f1524d4db5e7..49c576e479c47598a24267736ab5798aa778b94e`) modified shared shell, Session presentation, App/Web layout, and fixture sources:

- `web/src/app/ShellMain.tsx`
- `web/src/app/Sidebar.tsx`
- `web/src/app/capsulePresence.ts`
- `web/src/app/capsuleProjections.ts`
- `web/src/app/experiences/app/AppLayout.tsx`
- `web/src/app/experiences/app/AppSessionsSurface.tsx`
- `web/src/app/experiences/app/EnvAppLayout.tsx`
- `web/src/app/experiences/web/EnvWebLayout.tsx`
- `web/src/app/fixture/fixtureEnv.ts`
- `web/src/app/fixture/fixtureSessions.ts`
- `web/src/app/fixture/useFixtureSessions.ts`
- `web/src/capabilities/env/**`

Within `e2e/tests/`, `#4809` only modified `e2e/tests/browser/fixture-env.spec.ts`. Because `promotionE2ESelection` (`scripts/staging-convergence-pr.mjs`) selected only directly touched `*.spec.ts` files and `.github/workflows/e2e-tests.yml` only unioned the four `BROWSER_DESIGN_IDS` (`ui-contract-assertions`, `ui-contract-matrix`, `ui-contract-web`, `design-renderer-boundary`), both `E2E / Tests` runs (`46549634451` and `46549632744`) reported green without executing any `fixture-visual*` screenshot spec. Seventeen screenshot drifts then surfaced later in Main Full Regression `46599119412` (`5758f9340517b1c91e4e77f650dd5e8707a7af06`, ~15m 28s).

Ordinary PRs had the same gap whenever an Issue's `## E2E Verification` omitted `fixture-visual*` specs.

## Single canonical owners

| Responsibility | Canonical Owner |
| --- | --- |
| Affected-area taxonomy & bounded visual family selection | `scripts/e2e-visual-selection.mjs` |
| Gate adapter (coalesced verify + standalone web-only run) | `gates/checks/e2e-visual-scoped.sh` (`e2e-visual-scoped`) |
| Spec ID discovery & uniqueness | `e2e/runner/test-catalog.cjs` |
| Per-ID assertion verification | `e2e/runner/selected-report.mjs` (`summarize`) |
| Screenshot comparison tolerance (`maxDiffPixelRatio: 0.002`) | `e2e/helpers/fixtureVisual.ts` |
| CI workflow routing (plan, coalesce/standalone, receipt emit) | `.github/workflows/e2e-tests.yml` |
| Deterministic negative/positive selftests | `gates/checks/e2e-selected-report-selftest.sh` |

No second dependency graph or source-file-to-E2E-ID map is maintained. Individual Issue-selected E2E IDs remain owned by `scripts/issue-e2e-plan.mjs` and the typed Issue declaration contract.

## Canonical affected-area taxonomy

| Affected Area | Visual Family | Selected Specs (live catalog) | Tests / Snapshots | Selection Reason |
| --- | --- | --- | --- | --- |
| `app-layout` (`web/src/app/experiences/app/**`) | `app` | `fixture-visual-app`, `fixture-visual-app-compact`, `fixture-visual-app-landscape` (3) | 28 / 31 | `app-layout-change` |
| `web-layout` (`web/src/app/experiences/web/**`) | `web` | `fixture-visual`, `fixture-visual-web-compact` (2) | 16 / 19 | `web-layout-change` |
| `app-layout` + `web-layout` | `all` | All 5 `fixture-visual*` specs | 44 / 50 | `app-and-web-layout-change` |
| `shared-rendering` (`web/src/App.tsx`, `web/src/app/**`, `components/`, `capabilities/`, `product/`, `platform/`, `shared/`, `extensions/`, `generated/`) | `all` | All 5 `fixture-visual*` specs | 44 / 50 | `shared-rendering-change` |
| `shared-styles-tokens-fonts` (`design/**`, `web/public/**`, CSS/SCSS/font assets, Web/root JS manifests, preview build scripts) | `all` | All 5 `fixture-visual*` specs | 44 / 50 | `shared-styles-tokens-or-fonts-change` |
| `fixture-data` (`web/src/app/fixture/**` excluding tests, `e2e/fixtures/**`) | `all` | All 5 `fixture-visual*` specs | 44 / 50 | `fixture-data-change` |
| `snapshot-test-infra` (`e2e/tests/browser/__snapshots__/**`, `fixture-visual*.spec.ts`, `migration-parity.json`, Playwright config/setup/runtime, `e2e-visual-scoped` files, `e2e-tests.yml`) | `all` | All 5 `fixture-visual*` specs | 44 / 50 | `snapshot-or-test-infra-change` |
| `unknown-rendering` (other `web/**` paths) | `all` | All 5 `fixture-visual*` specs | 44 / 50 | `unknown-rendering-conservative-all-visual` |
| `unknown` (unrecognized path, empty/invalid diff, unverifiable base) | `all` | All 5 `fixture-visual*` specs | 44 / 50 | `unknown-path-conservative-all-visual` / `unverifiable-change-scope` |
| `non-visual` (docs, Rust/backend, Cargo, unrelated workflows/tooling, Web unit/integration tests, non-visual E2E specs, Pages) | `none` | 0 | 0 / 0 | `no-visual-impact` |

`all` dynamically unions `VISUAL_FAMILIES.web`, `VISUAL_FAMILIES.app`, and any additional `fixture-visual*` ID discovered by `e2e/runner/test-catalog.cjs`. It never expands ordinary PRs to the full 63-spec browser suite.

Git diffs use `--no-renames` so moving a visual file (for example `web/src/index.css` -> `docs/old.md`) still exposes the visual path.

## Execution modes and fail-closed receipts

Every `E2E / Tests` PR and push run emits one bounded job-log receipt prefixed with `E2E_VISUAL_SCOPED_RECEIPT_V1`:

- **Coalesced (`mode: "coalesced"`):** When the Issue plan is `selected`, `E2E / Tests` unions the planned visual IDs into the same Playwright process (deduped) and verifies them via `./gates/run e2e-visual-scoped` (`E2E_VISUAL_REPORT` / `E2E_VISUAL_ASSERTIONS` / `E2E_VISUAL_PLAN` / `E2E_VISUAL_SHA`). `assertions.json` for `issue-e2e-collect.mjs` stays filtered strictly to Issue-obligated `plan_ids`.
- **Standalone (`mode: "standalone"`):** When the Issue plan is `not-required` but the exact diff is visually applicable, `./gates/run e2e-visual-scoped` runs only the selected `fixture-visual*` specs in `E2E_RUNTIME_WEB_ONLY=1` mode (no Server/Agent/tmux).
- **Non-applicable (`mode: "not-applicable"`):** When `applicable === false`, `status` is explicitly `"not-applicable"` (never `"pass"`), `selected_count === 0`, `executed_count === 0`, `tests_passed === 0`, and `assertions === 0`.

Verification delegates to `e2e/runner/selected-report.mjs` (`summarize()`) and fails closed on:

- missing or zero selected visual specs when `applicable === true`;
- missing executed spec, skipped test, flaky test, or red screenshot (`unexpected`);
- zero executed assertions;
- foreign or mismatched `head_sha` / `base_sha` / plan digest;
- non-applicable receipt claiming `status: "pass"` or nonzero executions;
- duplicate or malformed `E2E_VISUAL_SCOPED_RECEIPT_V1` log lines.

## Scoped convergence and safety boundaries

- Required branch-protection checks on `main` stay unchanged: `rust-check`, `web-check`, and `nession/convergence-qualification` (`strict: false`).
- No unconditional Full Regression is introduced for ordinary PRs or staging convergence/promotion.
- `FIXTURE_SCREENSHOT.maxDiffPixelRatio` remains `0.002`; CI never runs `--update-snapshots` automatically.
- `e2e-visual-scoped` is registered in `gates/suites/e2e.gates`, parity-checked in `scripts/gate-consumer-parity.mjs`, and selftest-guarded by `e2e-selected-report-selftest` in `scripts/detector-selftest-coverage.mjs`.
