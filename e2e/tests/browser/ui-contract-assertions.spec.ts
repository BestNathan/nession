// e2e/tests/browser/ui-contract-assertions.spec.ts
// #546 — reusable browser UI assertions over design/contracts (#545).
//
// Two halves:
//   1. Broken-fixture proofs — a deliberately violating DOM must make each
//      helper throw UI_CONTRACT_VIOLATION (with a passing sanity case so the
//      helpers are not inverted).
//   2. Real-pattern protection — shipped fixture surfaces (Session rows,
//      Workspace tool strip, App header) measured against their contracts.
//
// Expectations always come from design/generated/contracts.json; the only
// px in this file are intentional violations crafted for the proofs.
import { expect, test, type Page } from '@playwright/test';
import {
  captureRecipeTypography,
  expectActionOrder,
  expectAlignedY,
  expectControlBand,
  expectDistinctActionEmphasis,
  expectDrawnAffordance,
  expectGridColumns,
  expectInsetFocusOutline,
  expectNoPageOverflow,
  expectNoUnexpectedOverflow,
  expectQuietPointerFocus,
  expectReadOnlyFacts,
  expectRecipeRole,
  expectSameRecipeRole,
  expectSameRecipeTypography,
  expectScrollable,
  expectSingleLine,
  expectTokenHeight,
  expectTokenMaxHeight,
  expectTouchTarget,
  expectTouchTargetsWithin,
  expectVisibleWithin,
} from '../../helpers/ui-assert/assertions';
import { loadContracts, patternBlock } from '../../helpers/ui-assert/contracts';

test.skip(!process.env.CI, 'local only — runs in CI workflow only');

const WEB = { pattern: 'pattern.workspace-navigation', experience: 'web' as const, viewport: 'web.standard-desktop' };
// The single-line proof needs a pattern that still enforces it. workspace-navigation
// stopped doing so when its entries became labeled slots (`wrap: true`, owner
// follow-up 2026-10-03) — a name may take two lines inside its slot — so the
// proof uses session-header, which inherits the chrome category unchanged.
const HEADER_WEB = { pattern: 'pattern.session-header', experience: 'web' as const, viewport: 'web.standard-desktop' };
const ITEM_WEB = { pattern: 'pattern.session-item', experience: 'web' as const, viewport: 'web.standard-desktop' };
const ITEM_APP = { pattern: 'pattern.session-item', experience: 'app' as const, viewport: 'app.standard-phone' };

async function rejectsWith(assertion: Promise<void>, rule: string): Promise<void> {
  await expect(assertion).rejects.toThrow(/UI_CONTRACT_VIOLATION/);
  await expect(assertion).rejects.toThrow(new RegExp(`rule: ${rule}`));
}

/**
 * How far the work surface is pushed past the viewport, in px.
 *
 * `docs/design/composition.md` — "Extra viewport width belongs to the work
 * surface before it belongs to navigation" — has no contract row, so it is
 * asserted here (#1269). Measured as an *overhang* rather than `scrollWidth`:
 * the shell hides overflow, so `scrollWidth` reports the viewport even while
 * the surface sits 192px beyond it. That is also why this went unnoticed —
 * nothing scrolls, so nothing looks wrong except the terminal's own size.
 */
async function workSurfaceOverhang(page: Page): Promise<number> {
  return page.evaluate(() => {
    const main = document.querySelector('main');
    if (main === null) {
      throw new Error('UI_CONTRACT_VIOLATION — rule: work-surface — the shell has no <main>');
    }
    return Math.round(main.getBoundingClientRect().right - window.innerWidth);
  });
}

// ── 1. Broken-fixture proofs ───────────────────────────────────────────────

test.describe('assertion helpers detect deliberate violations', () => {
  test('single-line: two stacked lines fail, one line passes (web chrome)', async ({ page }) => {
    await page.setContent(`
      <div id="root" style="width: 300px; font-size: 16px; line-height: 20px;">
        <span>one line of text</span>
      </div>`);
    await expectSingleLine(page.locator('#root'), HEADER_WEB); // passes

    await page.setContent(`
      <div id="root" style="width: 300px; font-size: 16px; line-height: 20px;">
        <div>first line</div><div>second line</div>
      </div>`);
    await rejectsWith(expectSingleLine(page.locator('#root'), HEADER_WEB), 'single-line');
  });

  test('single-line is skipped when the contract allows wrap (session-item)', async ({ page }) => {
    await page.setContent(`
      <div id="root" style="width: 300px;"><div>row name</div><div>row metadata line</div></div>`);
    await expectSingleLine(page.locator('#root'), ITEM_WEB); // wrap: true — no violation
  });

  test('height: wrong control height fails, token height passes (terminal-capsule)', async ({ page }) => {
    const capsule = { pattern: 'pattern.terminal-capsule', experience: 'web' as const };
    const expected = patternBlock(capsule.pattern, 'web').heightTokenPx!;
    await page.setContent(`<div id="root" style="height: ${expected}px; box-sizing: border-box;"></div>`);
    await expectTokenHeight(page.locator('#root'), capsule); // passes

    await page.setContent(`<div id="root" style="height: ${expected + 12}px; box-sizing: border-box;"></div>`);
    await rejectsWith(expectTokenHeight(page.locator('#root'), capsule), 'height');
  });

  test('max-height: over the ceiling fails, at or under it passes (context-capsule)', async ({ page }) => {
    const capsule = { pattern: 'pattern.context-capsule', experience: 'app' as const };
    const ceiling = patternBlock(capsule.pattern, 'app').maxHeightTokenPx!;

    await page.setContent(`<div id="root" style="height: ${ceiling - 40}px; box-sizing: border-box;"></div>`);
    await expectTokenMaxHeight(page.locator('#root'), capsule); // under the ceiling — passes

    await page.setContent(`<div id="root" style="height: ${ceiling}px; box-sizing: border-box;"></div>`);
    await expectTokenMaxHeight(page.locator('#root'), capsule); // exactly at it — passes

    await page.setContent(`<div id="root" style="height: ${ceiling + 12}px; box-sizing: border-box;"></div>`);
    await rejectsWith(expectTokenMaxHeight(page.locator('#root'), capsule), 'max-height');
  });

  test('drawn affordance: a smaller circle inside the target passes, a filled one fails (terminal-capsule)', async ({ page }) => {
    // #1034. The App capsule is a 44px touch target holding a smaller painted
    // circle, and both halves are one DOM tree: a control carrying exactly one
    // `capsule-control-visual`. No existing helper can see the inner node —
    // they measure the element they are handed — which is why the pair needs
    // its own assertion rather than a tighter height check.
    //
    // Failing case is the silent revert: an affordance that grew back to the
    // band. Nothing about the control's own box changes when that happens, so
    // `expectTouchTarget` keeps passing and only this helper notices.
    const capsule = { pattern: 'pattern.terminal-capsule', experience: 'app' as const };
    const bandPx = patternBlock(capsule.pattern, 'app').heightTokenPx!;
    const visualPx = patternBlock(capsule.pattern, 'app').visualSizeTokenPx!;

    const control = (inner: number) =>
      `<div id="root" style="width: ${bandPx}px; height: ${bandPx}px;">
         <span data-testid="capsule-control-visual" style="display: block; width: ${inner}px; height: ${inner}px;"></span>
       </div>`;

    await page.setContent(control(visualPx));
    await expectDrawnAffordance(page.locator('#root'), capsule); // passes

    await page.setContent(control(bandPx));
    await rejectsWith(expectDrawnAffordance(page.locator('#root'), capsule), 'drawn-affordance');
  });

  test('overflow: overflowing child fails clip, contained content passes', async ({ page }) => {
    await page.setContent(`
      <div id="root" style="width: 120px; overflow: hidden;">
        <span style="display: inline-block; width: 240px;">wide content</span>
      </div>`);
    await rejectsWith(expectNoUnexpectedOverflow(page.locator('#root'), ITEM_WEB), 'overflow');

    await page.setContent(`<div id="root" style="width: 300px;"><span>fits</span></div>`);
    await expectNoUnexpectedOverflow(page.locator('#root'), ITEM_WEB); // passes
  });

  test('work surface: a floored flex item overhangs, min-w-0 contains it (#1269)', async ({ page }) => {
    // The mechanism #1269 shipped on, in isolation: a flex item with the
    // default `min-width: auto` is floored at its *content*, so a child wider
    // than the space available pushes the row past the viewport instead of
    // being contained. `main` is that item in the shell.
    //
    // `margin: 0` on the body is load-bearing: `setContent` gives it the UA's
    // 8px margin, which shifts the row right and leaves the *contained* case
    // overhanging by 8 — measured, and it fails the assertion below.
    const row = (mainStyle: string) => `
      <body style="margin: 0;">
        <div style="display: flex; width: 100vw;">
          <div style="flex: 0 0 246px;"></div>
          <main style="${mainStyle}"><div style="flex: 0 0 1200px; height: 10px;"></div></main>
        </div>
      </body>`;

    await page.setContent(row('display: flex; flex: 1 1 0%;'));
    expect(await workSurfaceOverhang(page)).toBeGreaterThan(0);

    await page.setContent(row('display: flex; flex: 1 1 0%; min-width: 0;'));
    expect(await workSurfaceOverhang(page)).toBeLessThanOrEqual(0);
  });

  test('touch target: undersized App hit area fails, 44px+ passes (session-item)', async ({ page }) => {
    await page.setContent(`<button id="root" style="width: 24px; height: 24px; padding: 0;"></button>`);
    await rejectsWith(expectTouchTarget(page.locator('#root'), ITEM_APP), 'touch-target');

    await page.setContent(`<button id="root" style="width: 48px; height: 48px; padding: 0;"></button>`);
    await expectTouchTarget(page.locator('#root'), ITEM_APP); // passes
  });

  test('touch target inside: a row that passes while a control in it does not (#1066)', async ({ page }) => {
    // The blind spot itself, reproduced. `expectTouchTarget` measures the box it
    // is handed; a row is 374×60 whether or not a 32px control is sitting in it,
    // so the first line below passes and only the enumeration notices.
    // The first control is a floor-clear one in **both** axes (44×46), so the
    // only thing this fixture can fail on is the control under test. At 40 wide
    // it was itself under the 44px floor and the assertion fired on it instead
    // — the enumeration was right, the fixture was wrong.
    const rowWith = (control: string) => `
      <div id="root" style="width: 374px; height: 60px; display: flex; gap: 8px;">
        <button style="width: 44px; height: 46px; padding: 0;"></button>
        ${control}
      </div>`;

    await page.setContent(rowWith('<button style="width: 32px; height: 32px; padding: 0;"></button>'));
    await expectTouchTarget(page.locator('#root'), ITEM_APP); // passes — the row's own box is fine
    await rejectsWith(expectTouchTargetsWithin(page.locator('#root'), ITEM_APP), 'touch-target-inside');

    await page.setContent(rowWith('<button style="width: 44px; height: 44px; padding: 0;"></button>'));
    await expectTouchTargetsWithin(page.locator('#root'), ITEM_APP); // passes

    // A control that cannot receive the tap is not one: SessionItem keeps both
    // presentations in the DOM and a breakpoint picks one, so counting the
    // `display: none` half would make every row fail in one experience.
    await page.setContent(rowWith('<button style="display: none; width: 32px; height: 32px; padding: 0;"></button>'));
    await expectTouchTargetsWithin(page.locator('#root'), ITEM_APP); // passes
  });

  test('visibility: target sticking out of its container fails', async ({ page }) => {
    await page.setContent(`
      <div id="container" style="position: relative; width: 100px; height: 60px; overflow: hidden;">
        <div id="inside" style="position: absolute; inset: 0 0 0 0;"></div>
      </div>`);
    await expectVisibleWithin(page.locator('#inside'), page.locator('#container'), ITEM_WEB); // passes

    await page.setContent(`
      <div id="container" style="position: relative; width: 100px; height: 60px; overflow: hidden;">
        <div id="outside" style="position: absolute; top: 30px; left: 0; width: 100px; height: 60px;"></div>
      </div>`);
    await rejectsWith(
      expectVisibleWithin(page.locator('#outside'), page.locator('#container'), ITEM_WEB),
      'visibility',
    );
  });

  test('alignment: off-center target fails, centered passes (chrome band)', async ({ page }) => {
    const opts = { pattern: 'pattern.session-header', experience: 'web' as const };
    await page.setContent(`
      <div id="container" style="position: relative; width: 300px; height: 80px;">
        <div class="child" style="position: absolute; top: 30px; width: 100px; height: 20px;"></div>
        <div class="child" style="position: absolute; top: 30px; left: 120px; width: 100px; height: 20px;"></div>
      </div>`);
    const children = page.locator('.child');
    await expectAlignedY([children.nth(0), children.nth(1)], page.locator('#container'), opts); // passes

    await page.setContent(`
      <div id="container" style="position: relative; width: 300px; height: 80px;">
        <div class="child" style="position: absolute; top: 4px; width: 100px; height: 20px;"></div>
        <div class="child" style="position: absolute; top: 56px; left: 120px; width: 100px; height: 20px;"></div>
      </div>`);
    await rejectsWith(
      expectAlignedY([children.nth(0), children.nth(1)], page.locator('#container'), opts),
      'align-y',
    );
  });

  test('scroll owner: overflowing non-scrollable region fails, scrollable passes', async ({ page }) => {
    const list = { pattern: 'pattern.session-list', experience: 'web' as const };
    await page.setContent(`
      <div id="root" style="height: 60px; overflow: hidden;">
        <div style="height: 300px;">tall content</div>
      </div>`);
    await rejectsWith(expectScrollable(page.locator('#root'), list), 'scroll-owner');

    await page.setContent(`
      <div id="root" style="height: 60px; overflow-y: auto;">
        <div style="height: 300px;">tall content</div>
      </div>`);
    await expectScrollable(page.locator('#root'), list); // passes
  });

  // #2750 — the two focus helpers are only useful if they can fail. Each proof
  // keeps every other part of the recipe valid so the reported rule is the one
  // under test: an outset outline must fail on geometry, an added box-shadow
  // ring on paint, and a pointer-focus outline on the pointer rule.
  test('focus outline: an inset token outline passes, an outset one and an outer ring fail (#2750)', async ({ page }) => {
    const tokens = `:root { --nession-ring: oklch(0.553 0.0118 261.773); --nession-focus-ring-width: 2px; --nession-focus-ring-offset: 2px; }`;
    const focusByKeyboard = async (id: string) => {
      await page.keyboard.press('Tab');
      await page.locator(`#${id}`).focus();
    };

    await page.setContent(`<style>${tokens} #inset:focus-visible { outline: 2px solid var(--nession-ring); outline-offset: -2px; }</style><button id="inset">inset</button>`);
    await focusByKeyboard('inset');
    await expectInsetFocusOutline(page.locator('#inset'), WEB); // passes

    await page.setContent(`<style>${tokens} #outer:focus-visible { outline: 2px solid var(--nession-ring); outline-offset: 2px; }</style><button id="outer">outer</button>`);
    await focusByKeyboard('outer');
    await rejectsWith(expectInsetFocusOutline(page.locator('#outer'), WEB), 'focus-outline');

    await page.setContent(`<style>${tokens} #ring:focus-visible { outline: 2px solid var(--nession-ring); outline-offset: -2px; box-shadow: 0 0 0 3px rgba(0, 0, 0, 0.4); }</style><button id="ring">ring</button>`);
    await focusByKeyboard('ring');
    await rejectsWith(expectInsetFocusOutline(page.locator('#ring'), WEB), 'focus-outline');
  });

  test('pointer focus: a border repaint passes, an outline fails (#2750)', async ({ page }) => {
    const tokens = `:root { --nession-ring: oklch(0.553 0.0118 261.773); --nession-focus-ring-width: 2px; --nession-focus-ring-offset: 2px; }`;

    await page.setContent(`<style>${tokens} #field { outline: none; } #field:focus { border-style: solid; border-width: 1px; border-color: var(--nession-ring); }</style><input id="field">`);
    await page.locator('#field').click();
    await expectQuietPointerFocus(page.locator('#field'), WEB, { border: 'ring' }); // passes

    await page.setContent(`<style>${tokens} #outlined:focus { outline: 2px solid var(--nession-ring); border-style: solid; border-width: 1px; border-color: var(--nession-ring); }</style><input id="outlined">`);
    await page.locator('#outlined').click();
    await rejectsWith(expectQuietPointerFocus(page.locator('#outlined'), WEB, { border: 'ring' }), 'focus-quiet');
  });
});

// ── 2. Real-pattern protection ─────────────────────────────────────────────

test.describe('real fixture surfaces satisfy their contracts', () => {
  test.use({ viewport: { width: 1440, height: 900 } });

  test('web: session rows never overflow their own bounds', async ({ page }) => {
    await page.goto('/#/fixture');
    const rows = page.getByTestId('session-item-row');
    await expect(rows).toHaveCount(6);
    for (let i = 0; i < 6; i += 1) {
      await expectNoUnexpectedOverflow(rows.nth(i), ITEM_WEB);
    }
  });

  test('web: a healthy shell keeps infrastructure context quiet', async ({ page }) => {
    await page.goto('/#/fixture');

    // Web has no Session header since #748. The shell is two columns; identity
    // is the selected row, and the only floating control over the work surface
    // is the surface capsule.
    await expect(page.getByTestId('session-header-line')).toHaveCount(0);
    await expect(page.getByTestId('sidebar-column')).toBeVisible();
    await expect(page.getByTestId('sidebar-agents-entry')).toBeVisible();
    await expect(page.getByTestId('sidebar-agents')).toHaveCount(0);

    // Healthy infrastructure is not permanent chrome — a member that carries
    // nothing actionable must not occupy space.
    await expect(page.getByTestId('agent-context')).toHaveCount(0);
    await expect(page.getByTestId('connection-status')).toHaveCount(0);
    await expect(page.getByTestId('server-connection')).toHaveCount(0);

    // Workspace stays reachable without gestures: the circular destination
    // action beside the capsule is the visible route (#1204), so its presence
    // is what the contract protects.
    await expect(page.getByRole('button', { name: 'Open Workspace' })).toBeVisible();
  });

  test('web: expanding the sidebar gives the work surface its width back (#1269)', async ({ page }) => {
    // #1195 fixed the sidebar column's own width, which is what made
    // *collapsing* hand the space over. Taking it back is the other half, and
    // the half a floor hides: `main` defaults to `min-width: auto`, so once the
    // Terminal had rendered at the collapsed width its grid held the column
    // open and expanding the sidebar left the row 192px past the viewport —
    // with no container resize, so no `terminal.resize` either, and the PTY
    // kept the collapsed cols.
    await page.goto('/#/fixture');
    await expect(page.locator('main')).toHaveCount(1);
    const surface = page.locator('main');
    const width = async () => Math.round(await surface.evaluate((el) => el.getBoundingClientRect().width));

    const expanded = await width();
    expect(await workSurfaceOverhang(page)).toBeLessThanOrEqual(0);

    await page.getByTestId('sidebar-collapse').click();
    await expect.poll(width).toBeGreaterThan(expanded);
    await expect(page.getByTestId('sidebar-rail')).toBeVisible();
    await expect(page.getByTestId('sidebar-open')).toHaveCount(0);

    await page.getByTestId('sidebar-rail-expand').click();
    await expect.poll(width).toBe(expanded);
    expect(await workSurfaceOverhang(page)).toBeLessThanOrEqual(0);
  });

  test('web: workspace capsule shows lifecycle-eligible capabilities and hides unavailable ones', async ({ page }) => {
    await page.goto('/#/fixture/workspace');
    const bar = page.getByTestId('workspace-tool-bar');
    await expect(bar).toBeVisible();

    // Capsule V2 (#1347 / #1455): every lifecycle-eligible capability with a
    // Workspace view is directly visible; unavailable/hidden capabilities do
    // not reserve dead navigation chrome.
    const nav = page.getByRole('navigation', { name: 'Workspace capabilities' });
    const allCaps = nav.locator('button[data-testid^="workspace-tool-"]');
    expect(await allCaps.count()).toBeGreaterThan(0);

    for (let i = 0; i < (await allCaps.count()); i += 1) {
      await expect(allCaps.nth(i)).toBeVisible();
      await expectSingleLine(allCaps.nth(i), WEB);
      await expectVisibleWithin(allCaps.nth(i), bar, WEB);
    }

    // Capsule V2: the capsule is the scrollable container, not a disclosure trigger.
    const capsule = page.getByTestId('workspace-capability-capsule');
    await expect(capsule).toBeVisible();
    await expectSingleLine(capsule, WEB);
    await expectVisibleWithin(capsule, bar, WEB);

    await page.goto('/#/fixture/workspace?files=unavailable');
    await expect(page.getByTestId('workspace-capability-unavailable')).toBeVisible();
    await expect(page.getByTestId('workspace-tool-files')).toHaveCount(0);
  });

  test('web: capability presence follows what the session was seen running', async ({ page }) => {
    // The route expresses observations (the pane's command and what it ran
    // before); the resolved state is the capability layer's to decide. Asserting
    // the *state* therefore proves the decision ran, not that a fixture echoed
    // a label back.
    await page.goto('/#/fixture/workspace?pane=claude.exe');
    const bar = page.getByTestId('workspace-tool-bar');
    const running = page.getByTestId('workspace-tool-claude-code');
    await expect(running).toHaveAttribute('data-capability-state', 'active');
    await expectSingleLine(running, WEB);
    await expectVisibleWithin(running, bar, WEB);

    await page.goto('/#/fixture/workspace?pane=zsh&observed=claude.exe');
    const ran = page.getByTestId('workspace-tool-claude-code');
    await expect(ran).toHaveAttribute('data-capability-state', 'relevant');
    await expect(ran).toHaveAttribute('data-capability-presence', 'contextual');
    await expectSingleLine(ran, WEB);
    await expectVisibleWithin(ran, bar, WEB);

    // Capsule V2 (#1347 / #1455): lifecycle-eligible capabilities remain in the
    // scrollable Capsule regardless of whether the session has run them.
    // Unavailable/hidden presence is the separate no-slot case above.
    await page.goto('/#/fixture/workspace');
    await expect(page.getByTestId('workspace-tool-claude-code')).toBeVisible();
  });

  test('web: lifecycle-eligible capabilities stay directly visible in the scrollable capsule', async ({ page }) => {
    await page.goto('/#/fixture/workspace?pane=claude.exe');

    // Capsule V2 (#1347 / #1455): there is no numeric cap on eligible direct
    // chrome; the bounded Capsule handles a larger eligible set by scrolling.
    const nav = page.getByRole('navigation', { name: 'Workspace capabilities' });
    const allCaps = nav.locator('button[data-testid^="workspace-tool-"]');
    expect(await allCaps.count()).toBeGreaterThan(0);
    // Eligible capabilities are visible in the Capsule rather than a More menu.
    await expect(page.getByTestId('workspace-capability-capsule')).toBeVisible();
  });
});

test.describe('app fixtures at 390×844', () => {
  test.use({ viewport: { width: 390, height: 844 } });

  test('sessions page rows and header hold their contracts', async ({ page }) => {
    await page.goto('/#/fixture/app');
    // The App opens on the Terminal root — navigate to Sessions
    // first (same as fixture-matrix.spec.ts).
    await page.getByTestId('app-header-sessions').first().click();
    await expect(page.getByTestId('app-layer-sessions')).toBeInViewport();
    const rows = page.getByTestId('session-item-row');
    await expect(rows.first()).toBeInViewport();
    for (let i = 0; i < 6; i += 1) {
      await expectTouchTarget(rows.nth(i), ITEM_APP);
      await expectNoUnexpectedOverflow(rows.nth(i), ITEM_APP);
    }
  });
});

// ── 3. Capability visual recipes (#3138) ───────────────────────────────────
//
// #3137 gave Project and Sandbox one content grammar (ResourceDetail,
// ConfigurationForm, OperationSurface). Those acceptance Cases proved the
// grammar once at that PR's SHA; this block is the ongoing enforcement. It
// runs in the canonical Browser Design profile, consumes the pattern
// contracts' `parts` map (never a second copy of 16px/12.5px), and compares
// the two independent consumers relationally as well as against their roles.
//
// The viewport ids and dimensions come from design/contracts/viewports.json;
// SC-02 names the three Web widths and the three App sizes.

function canonicalViewport(experience: 'web' | 'app', width: number) {
  const row = loadContracts().viewports.find(
    (item) => item.experience === experience && item.width === width,
  );
  if (row === undefined) {
    throw new Error(
      `canonical ${experience} viewport ${width} is missing from design/contracts/viewports.json`,
    );
  }
  return row;
}

const DETAIL = 'pattern.resource-detail';
const FORM = 'pattern.configuration-form';
const OPERATION = 'pattern.operation-surface';

for (const width of [1440, 1180, 1024]) {
  const viewport = canonicalViewport('web', width);

  test.describe(`${viewport.id}: capability recipes (#3138)`, () => {
    test.use({ viewport: { width: viewport.width, height: viewport.height } });

    test('Project and Sandbox resolve the approved detail/form/operation roles', async ({ page }) => {
      test.setTimeout(110_000);
      const base = { experience: 'web' as const, viewport: viewport.id };
      const detailOpts = { ...base, pattern: DETAIL };
      const formOpts = { ...base, pattern: FORM };
      const operationOpts = { ...base, pattern: OPERATION };

      // ── Project Detail: ResourceDetail ──
      await page.goto('/#/fixture?projects=canonical');
      await page.getByTestId('sidebar-projects-toggle').click();
      await page.getByTestId('project-item-row').first().click();
      const detail = page.getByTestId('project-detail');
      await expect(detail).toHaveAttribute('data-recipe', 'resource-detail');
      await expectRecipeRole(detail.locator('[data-recipe-part="detail-title"]').first(), {
        ...detailOpts,
        part: 'detail-title',
      });
      const projectSection = detail.locator('[data-recipe-part="detail-section-title"]').first();
      await expectRecipeRole(projectSection, { ...detailOpts, part: 'detail-section-title' });
      const projectFactLabel = detail.locator('[data-recipe-part="detail-fact-label"]').first();
      await expectRecipeRole(projectFactLabel, { ...detailOpts, part: 'detail-fact-label' });
      await expectRecipeRole(detail.locator('[data-recipe-part="detail-fact-value"]').first(), {
        ...detailOpts,
        part: 'detail-fact-value',
      });
      await expectReadOnlyFacts(detail, detailOpts);
      await expectNoPageOverflow(page, detailOpts);
      const projectSectionStyle = await captureRecipeTypography(projectSection);
      const projectFactLabelStyle = await captureRecipeTypography(projectFactLabel);

      // ── Sandbox Inside: the same content hierarchy on observed state ──
      await page.goto('/#/fixture/workspace?capability=sandbox&sandbox=inside');
      const inside = page.getByTestId('sandbox-inside');
      await expect(inside).toBeVisible();
      await expectRecipeRole(inside.locator('[data-recipe-part="detail-title"]').first(), {
        ...detailOpts,
        part: 'detail-title',
      });
      const insideSection = inside.locator('[data-recipe-part="detail-section-title"]').first();
      await expectRecipeRole(insideSection, { ...detailOpts, part: 'detail-section-title' });
      await expectSameRecipeTypography(projectSectionStyle, insideSection, {
        ...detailOpts,
        part: 'detail-section-title',
      });
      const insideFactLabel = inside.locator('[data-recipe-part="detail-fact-label"]').first();
      await expectRecipeRole(insideFactLabel, { ...detailOpts, part: 'detail-fact-label' });
      await expectSameRecipeTypography(projectFactLabelStyle, insideFactLabel, {
        ...detailOpts,
        part: 'detail-fact-label',
      });
      await expectReadOnlyFacts(inside, detailOpts);
      await expectNoPageOverflow(page, detailOpts);

      // ── Project Settings: OperationSurface + ConfigurationForm ──
      await page.goto('/#/fixture?projects=canonical');
      await expect(page.getByTestId('sidebar-projects-toggle')).toHaveAttribute('aria-expanded', 'true');
      await page.getByTestId('project-item-row').first().click();
      await page.getByTestId('project-detail-settings').click();
      const settings = page.getByTestId('project-settings-dialog');
      await expect(settings).toHaveAttribute('data-recipe', 'operation-surface');
      await expectRecipeRole(
        settings.locator('[data-recipe-part="operation-title"]'),
        { ...operationOpts, part: 'operation-title' },
      );
      const projectFormSection = settings.locator('[data-recipe-part="form-section-title"]').first();
      await expectRecipeRole(projectFormSection, { ...formOpts, part: 'form-section-title' });
      await expectRecipeRole(
        settings.locator('[data-recipe-part="form-section-description"]').first(),
        { ...formOpts, part: 'form-section-description' },
      );
      const projectFormHelp = settings.locator('[data-recipe-part="form-help"]').first();
      await expectRecipeRole(projectFormHelp, { ...formOpts, part: 'form-help' });
      const projectFormLabel = settings.locator('[data-recipe-part="form-label"]').first();
      await expectControlBand(settings.locator('#project-settings-name'), formOpts);
      await expectGridColumns(
        settings.locator('[data-recipe-part="form-grid"]').first(),
        2,
        formOpts,
      );
      const cancel = settings.getByRole('button', { name: 'Cancel' });
      const save = settings.getByTestId('project-settings-submit');
      await expectControlBand(cancel, formOpts);
      await expectControlBand(save, formOpts);
      await expectActionOrder(cancel, save, operationOpts);
      await expectDistinctActionEmphasis(cancel, save, operationOpts);
      await expectNoPageOverflow(page, formOpts);
      const projectFormSectionStyle = await captureRecipeTypography(projectFormSection);
      const projectFormHelpStyle = await captureRecipeTypography(projectFormHelp);
      const projectFormLabelStyle = await captureRecipeTypography(projectFormLabel);

      // An action-level failure uses the shared operation-error role.
      await page.keyboard.press('Escape');
      await page.getByTestId('sidebar-projects-actions').click();
      await page.getByTestId('project-create').click();
      const create = page.getByTestId('create-project-dialog');
      await create.getByTestId('project-create-submit').click();
      const operationError = create.getByTestId('project-dialog-error');
      await expect(operationError).toHaveAttribute('data-recipe-part', 'operation-error');
      await expectRecipeRole(operationError, { ...operationOpts, part: 'operation-error' });
      await page.keyboard.press('Escape');

      // ── Sandbox Outside: the same form grammar, independently mounted ──
      await page.goto('/#/fixture/workspace?capability=sandbox');
      const composer = page.getByTestId('sandbox-composer');
      await expect(composer).toBeVisible();
      await page.getByTestId('sandbox-section-policies').click();
      await page.getByTestId('sandbox-tab-filesystem').click();
      const sandboxForm = composer.locator('[data-recipe="configuration-form"]').first();
      await expect(sandboxForm).toBeVisible();
      const sandboxSection = sandboxForm.locator('[data-recipe-part="form-section-title"]').first();
      await expectRecipeRole(sandboxSection, { ...formOpts, part: 'form-section-title' });
      await expectSameRecipeTypography(projectFormSectionStyle, sandboxSection, {
        ...formOpts,
        part: 'form-section-title',
      });
      const sandboxHelp = sandboxForm.locator('[data-recipe-part="form-help"]').first();
      await expectRecipeRole(sandboxHelp, { ...formOpts, part: 'form-help' });
      await expectSameRecipeTypography(projectFormHelpStyle, sandboxHelp, {
        ...formOpts,
        part: 'form-help',
      });
      const sandboxLabel = sandboxForm.locator('[data-recipe-part="form-label"]').first();
      await expectSameRecipeTypography(projectFormLabelStyle, sandboxLabel, {
        ...formOpts,
        part: 'form-label',
      });
      await expectControlBand(page.getByTestId('sandbox-working-dir'), formOpts);
      await expectNoPageOverflow(page, formOpts);

      // A real field error is the recipe's FormField error, at the field.
      await page.getByTestId('sandbox-tab-resource').click();
      await page.getByTestId('sandbox-resource-add').click();
      await page.getByTestId('sandbox-section-overview').click();
      await page.getByTestId('sandbox-preflight').click();
      await page.getByTestId('sandbox-section-policies').click();
      await page.getByTestId('sandbox-tab-resource').click();
      const fieldError = page.getByTestId('sandbox-resource-key-error-0');
      await expect(fieldError).toHaveAttribute('data-recipe-part', 'form-error');
      await expectRecipeRole(fieldError, { ...formOpts, part: 'form-error' });

      // A long technical value wraps instead of widening the page.
      await page.getByTestId('sandbox-tab-filesystem').click();
      await page.getByTestId('sandbox-fs-read-add').click();
      await page.getByTestId('sandbox-fs-read-0').fill(
        '/Users/nathan/code/nession/.claude/worktrees/feat-3138-capability-visual-proof/web/src/product/project/components/very-long-directory',
      );
      await expectNoPageOverflow(page, formOpts);
    });
  });
}

for (const width of [390, 375, 844]) {
  const viewport = canonicalViewport('app', width);

  test.describe(`${viewport.id}: capability recipes (#3138)`, () => {
    test.use({ viewport: { width: viewport.width, height: viewport.height } });

    test('App keeps one header, stacked touch hierarchy and the App roles', async ({ page }) => {
      test.setTimeout(110_000);
      const base = { experience: 'app' as const, viewport: viewport.id };
      const detailOpts = { ...base, pattern: DETAIL };
      const formOpts = { ...base, pattern: FORM };

      // ── Project Detail: the host names the depth; content does not repeat it ──
      await page.goto('/#/fixture/app?projects=canonical');
      await page.reload();
      await page.getByTestId('app-layer-root').waitFor();
      await page.getByTestId('app-header-sessions').first().click();
      await page.getByTestId('app-projects-disclosure').click();
      await page.getByTestId('project-item-row').first().click();
      const detail = page.getByTestId('app-project-detail');
      await expect(detail).toBeVisible();
      await expect(detail.getByTestId('app-page-header')).toHaveCount(1);
      await expect(page.getByTestId('project-detail-title')).toHaveCount(1);
      await expect(detail.locator('[data-recipe-part="detail-title"]')).toHaveCount(0);
      const appDetail = page.getByTestId('project-detail');
      const appSection = appDetail.locator('[data-recipe-part="detail-section-title"]').first();
      await expectRecipeRole(appSection, { ...detailOpts, part: 'detail-section-title' });
      const appFactLabel = appDetail.locator('[data-recipe-part="detail-fact-label"]').first();
      await expectRecipeRole(appFactLabel, { ...detailOpts, part: 'detail-fact-label' });
      await expectRecipeRole(appDetail.locator('[data-recipe-part="detail-fact-value"]').first(), {
        ...detailOpts,
        part: 'detail-fact-value',
      });
      await expectReadOnlyFacts(appDetail, detailOpts);
      await expectNoPageOverflow(page, detailOpts);
      const appSectionStyle = await captureRecipeTypography(appSection);
      const appFactLabelStyle = await captureRecipeTypography(appFactLabel);

      // ── Project Create: one header, stacked fields at the touch band ──
      await page.getByTestId('app-page-back').click();
      await expect(page.getByTestId('app-sessions-surface')).toBeVisible();
      await page.getByTestId('app-projects-actions').click();
      await page.getByTestId('project-create').click();
      const create = page.getByTestId('app-project-create-page');
      await expect(create).toBeVisible();
      await expect(create.getByTestId('app-page-header')).toHaveCount(1);
      const appFormSection = create.locator('[data-recipe-part="form-section-title"]').first();
      await expectRecipeRole(appFormSection, { ...formOpts, part: 'form-section-title' });
      await expectRecipeRole(
        create.locator('[data-recipe-part="form-section-description"]').first(),
        { ...formOpts, part: 'form-section-description' },
      );
      const appFormHelp = create.locator('[data-recipe-part="form-help"]').first();
      await expectRecipeRole(appFormHelp, { ...formOpts, part: 'form-help' });
      await expectControlBand(create.locator('#project-create-name'), formOpts);
      await expectControlBand(create.getByTestId('project-create-submit'), formOpts);
      await expectGridColumns(create.locator('[data-recipe-part="form-grid"]').first(), 1, formOpts);
      await expectNoPageOverflow(page, formOpts);
      const appFormSectionStyle = await captureRecipeTypography(appFormSection);
      const appFormHelpStyle = await captureRecipeTypography(appFormHelp);

      // ── Settings: the same operation grammar, Back as the only leave ──
      await create.getByTestId('app-page-back').click();
      await expect(page.getByTestId('app-sessions-surface')).toBeVisible();
      await page.getByTestId('project-item-row').first().click();
      await page.getByTestId('project-detail-settings').click();
      const settings = page.getByTestId('app-project-settings-page');
      await expect(settings).toBeVisible();
      await expect(settings.getByTestId('app-page-header')).toHaveCount(1);
      await expect(settings.locator('[data-recipe-part="operation-title"]')).toHaveCount(1);
      const settingsSection = settings.locator('[data-recipe-part="form-section-title"]').first();
      await expectRecipeRole(settingsSection, { ...formOpts, part: 'form-section-title' });
      await expectSameRecipeTypography(appFormSectionStyle, settingsSection, {
        ...formOpts,
        part: 'form-section-title',
      });
      await expectControlBand(settings.locator('#project-settings-name'), formOpts);
      await expectControlBand(settings.getByTestId('project-settings-submit'), formOpts);
      await expectNoPageOverflow(page, formOpts);
      await settings.getByTestId('app-page-back').click();
      await expect(page.getByTestId('app-project-detail')).toBeVisible();

      // ── Sandbox Outside: one host header and the shared form roles ──
      await page.goto('/#/fixture/app');
      await page.reload();
      await page.getByTestId('app-layer-root').waitFor();
      await page.getByTestId('app-header-workspace').click();
      await page.getByTestId('workspace-tool-sandbox').click();
      await expect(page.getByTestId('sandbox-workspace')).toBeVisible();
      await expect(
        page.getByTestId('app-layer-workspace').getByTestId('app-page-header'),
      ).toHaveCount(1);
      await page.getByTestId('sandbox-section-policies').click();
      await page.getByTestId('sandbox-tab-filesystem').click();
      const sandboxForm = page
        .getByTestId('sandbox-composer')
        .locator('[data-recipe="configuration-form"]')
        .first();
      const sandboxSection = sandboxForm.locator('[data-recipe-part="form-section-title"]').first();
      await expectRecipeRole(sandboxSection, { ...formOpts, part: 'form-section-title' });
      await expectSameRecipeTypography(appFormSectionStyle, sandboxSection, {
        ...formOpts,
        part: 'form-section-title',
      });
      const sandboxHelp = sandboxForm.locator('[data-recipe-part="form-help"]').first();
      await expectSameRecipeTypography(appFormHelpStyle, sandboxHelp, {
        ...formOpts,
        part: 'form-help',
      });
      await expectControlBand(page.getByTestId('sandbox-working-dir'), formOpts);
      await expectGridColumns(
        sandboxForm.locator('[data-recipe-part="form-grid"]').first(),
        1,
        formOpts,
      );
      await expectNoPageOverflow(page, formOpts);

      // ── Sandbox Inside: observed facts, no input chrome, one header ──
      await page.goto('/#/fixture/app?sandbox=inside');
      await page.reload();
      await page.getByTestId('app-layer-root').waitFor();
      await page.getByTestId('app-header-workspace').click();
      await page.getByTestId('workspace-tool-sandbox').click();
      const inside = page.getByTestId('sandbox-inside');
      await expect(inside).toBeVisible();
      await expect(
        page.getByTestId('app-layer-workspace').getByTestId('app-page-header'),
      ).toHaveCount(1);
      const insideSection = inside.locator('[data-recipe-part="detail-section-title"]').first();
      await expectRecipeRole(insideSection, { ...detailOpts, part: 'detail-section-title' });
      await expectSameRecipeTypography(appSectionStyle, insideSection, {
        ...detailOpts,
        part: 'detail-section-title',
      });
      const insideFactLabel = inside.locator('[data-recipe-part="detail-fact-label"]').first();
      await expectRecipeRole(insideFactLabel, { ...detailOpts, part: 'detail-fact-label' });
      await expectSameRecipeTypography(appFactLabelStyle, insideFactLabel, {
        ...detailOpts,
        part: 'detail-fact-label',
      });
      await expectReadOnlyFacts(inside, detailOpts);
      await expectNoPageOverflow(page, detailOpts);
    });
  });
}

test.describe('capability recipe regression proofs (#3138)', () => {
  const viewport = canonicalViewport('web', 1440);
  test.use({ viewport: { width: viewport.width, height: viewport.height } });

  test('an intentional role regression is detected by the contract owner', async ({ page }) => {
    const detailOpts = {
      pattern: DETAIL,
      experience: 'web' as const,
      viewport: viewport.id,
    };
    await page.goto('/#/fixture?projects=canonical');
    await page.getByTestId('sidebar-projects-toggle').click();
    await page.getByTestId('project-item-row').first().click();
    const detail = page.getByTestId('project-detail');
    const title = detail.locator('[data-recipe-part="detail-title"]').first();
    const section = detail.locator('[data-recipe-part="detail-section-title"]').first();

    // Promote the quiet section heading to the title's metrics. The values come
    // from the production title role, not a copied px literal, so the proof
    // cannot drift away from the rule it is proving.
    const titleStyle = await captureRecipeTypography(title);
    await section.evaluate((el, style) => {
      el.style.fontSize = style.fontSize;
      el.style.fontWeight = style.fontWeight;
      el.style.lineHeight = style.lineHeight;
    }, titleStyle);

    await expect(
      expectRecipeRole(section, { ...detailOpts, part: 'detail-section-title' }),
    ).rejects.toThrow(/typography-role/);
  });

  test('a read-only fact that borrows field chrome is detected', async ({ page }) => {
    const detailOpts = {
      pattern: DETAIL,
      experience: 'web' as const,
      viewport: viewport.id,
    };
    await page.goto('/#/fixture?projects=canonical');
    await page.getByTestId('sidebar-projects-toggle').click();
    await page.getByTestId('project-item-row').first().click();
    const detail = page.getByTestId('project-detail');
    await detail
      .locator('[data-recipe-part="detail-fact"]')
      .first()
      .evaluate((el) => {
        el.style.border = '1px solid rgb(0, 0, 0)';
      });
    await expect(expectReadOnlyFacts(detail, detailOpts)).rejects.toThrow(/read-only-fact/);
  });

  test('the approved Web/App variant passes instead of being flattened to sameness', async ({
    page,
  }) => {
    const webViewport = canonicalViewport('web', 1440);
    const appViewport = canonicalViewport('app', 390);

    await page.setViewportSize({ width: webViewport.width, height: webViewport.height });
    await page.goto('/#/fixture?projects=canonical');
    await page.getByTestId('sidebar-projects-toggle').click();
    await page.getByTestId('project-item-row').first().click();
    const webSection = page
      .getByTestId('project-detail')
      .locator('[data-recipe-part="detail-section-title"]')
      .first();
    await expectRecipeRole(webSection, {
      pattern: DETAIL,
      experience: 'web',
      viewport: webViewport.id,
      part: 'detail-section-title',
    });
    const webStyle = await captureRecipeTypography(webSection);

    await page.setViewportSize({ width: appViewport.width, height: appViewport.height });
    await page.goto('/#/fixture/app?projects=canonical');
    await page.reload();
    await page.getByTestId('app-layer-root').waitFor();
    await page.getByTestId('app-header-sessions').first().click();
    await page.getByTestId('project-item-row').first().click();
    const appSection = page
      .getByTestId('project-detail')
      .locator('[data-recipe-part="detail-section-title"]')
      .first();
    await expectRecipeRole(appSection, {
      pattern: DETAIL,
      experience: 'app',
      viewport: appViewport.id,
      part: 'detail-section-title',
    });
    const appStyle = await captureRecipeTypography(appSection);

    // Both experiences pass their own role, and the roles are deliberately not
    // the same size: the App keeps its own density instead of inheriting Web's.
    expect(appStyle.fontSize).not.toBe(webStyle.fontSize);
  });
});
