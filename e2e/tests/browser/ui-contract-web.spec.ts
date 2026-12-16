// e2e/tests/browser/ui-contract-matrix.spec.ts
// #547 — canonical Web/App viewport validation matrix.
//
// The matrix itself (ids, sizes, experience tags) is the SINGLE source in
// design/contracts/viewports.json (#545 resolver embeds it into
// design/generated/contracts.json). Nothing below redefines a dimension.
// Describe names carry "<experience>.<viewport>" so CI reports the failing
// experience + viewport in the test title; assertion failures also include
// the viewport id via the helper's structured violation output.
//
// Density isolation: web rows only run web-block assertions (no touch
// target); app rows enforce the app touch target from the app block.
import { expect, test } from '@playwright/test';
import {
  expectDrawnAffordance,
  expectInsetFocusOutline,
  expectNoPageOverflow,
  expectNoUnexpectedOverflow,
  expectMaxWidth,
  expectPaddingX,
  expectQuietPointerFocus,
  expectRadius,
  expectSingleLine,
  expectTokenHeight,
  expectTokenMaxHeight,
  expectTouchTarget,
  expectTouchTargetsWithin,
  expectVisibleWithin,
  waitForSettledBox,
} from '../../helpers/ui-assert/assertions';
import {
  expectFormFieldAlignment,
  expectSingleWorkspaceScrollOwner,
  expectWorkspaceMasterDetail,
  growUntilWorkspaceScrolls,
} from '../../helpers/ui-assert/layout';
import { loadContracts, patternBlock, type Experience } from '../../helpers/ui-assert/contracts';
import { swipeHorizontally } from '../../helpers/shell';
import { waitForFixtureTerminal } from '../../helpers/fixtureVisual';

import {
  viewports,
  PATTERN_SESSION_HEADER,
  PATTERN_SESSION_ITEM,
  PATTERN_WORKSPACE_NAV,
  PATTERN_TERMINAL_CAPSULE,
  PATTERN_POPUP_MENU,
  PATTERN_CONTEXT_CAPSULE,
  optsFor,
  assertSessionRowsClipped,
  assertPopupMenu,
  upperCapsuleVisualSignature,
  assertContextCapsule,
  contextCapsuleBoxInState,
  assertSameHeightAcrossSenseStates,
  assertRowOpensDetail,
  assertWorkspaceEntryStateKeepsVisualGrammar,
  capsuleOuterBox,
  captureProductionWorkspaceCapabilityRow,
  assertProductionCapabilityCountOnlyChangesScrollExtent,
  assertCapabilityRowCssStress,
  assertWebCapsuleOuterGeometry,
  assertDestinationSharesCapsuleMaterial,
  assertCapabilityTriggerPlain,
  assertCapsuleControls
} from '../../helpers/uiContractMatrix';

test.skip(!process.env.CI, 'local only — runs in CI workflow only');

for (const row of viewports.filter((v) => v.experience === 'web')) {
  test.describe(`${row.id} ${row.width}×${row.height}`, () => {
    test.use({ viewport: { width: row.width, height: row.height } });

    test('session rows stay clipped; workspace capsule shows lifecycle-eligible capabilities', async ({ page }) => {
      await page.goto('/#/fixture');
      await assertSessionRowsClipped(page, 'web', row.id);

      await page.goto('/#/fixture/workspace');
      const bar = page.getByTestId('workspace-tool-bar');
      await expect(bar).toBeVisible();

      // Capsule V2 (#1347 / #1455): the row is scrollable, but hidden /
      // unavailable capabilities do not reserve dead chrome.
      const nav = page.getByRole('navigation', { name: 'Workspace capabilities' });
      const allCaps = nav.locator('button[data-testid^="workspace-tool-"]');
      expect(await allCaps.count()).toBeGreaterThan(0);

      for (let i = 0; i < (await allCaps.count()); i += 1) {
        await expect(allCaps.nth(i)).toBeVisible();
        await expectSingleLine(allCaps.nth(i), optsFor(PATTERN_WORKSPACE_NAV, 'web', row.id));
        await expectVisibleWithin(allCaps.nth(i), bar, optsFor(PATTERN_WORKSPACE_NAV, 'web', row.id));
      }

      const capsule = page.getByTestId('workspace-capability-capsule');
      await expect(capsule).toBeVisible();
      await expectSingleLine(capsule, optsFor(PATTERN_WORKSPACE_NAV, 'web', row.id));
      await expectVisibleWithin(capsule, bar, optsFor(PATTERN_WORKSPACE_NAV, 'web', row.id));

      // Compact navigation identity is capability-owned. The visual label uses
      // shortTitle while the control's accessible/title identity stays full.
      const env = page.getByTestId('workspace-tool-env');
      await expect(page.getByTestId('workspace-tool-env-label')).toHaveText('Env');
      await expect(env).toHaveAttribute('aria-label', 'Environment');
      await expect(env).toHaveAttribute('title', 'Environment');
      await expect(page.getByTestId('workspace-tool-claude-code-label')).toHaveText('Claude');

      // An unavailable capability is explanatory content only, never a
      // disabled navigation advertisement.
      await page.goto('/#/fixture/workspace?files=unavailable');
      await expect(page.getByTestId('workspace-capability-unavailable')).toBeVisible();
      await expect(page.getByTestId('workspace-tool-files')).toHaveCount(0);
    });

    test('Workspace Capsule keeps one outer height and anchor across state/label changes (#1455)', async ({ page }) => {
      await assertWebCapsuleOuterGeometry(page);
    });

    test('Workspace Capsule production capability set changes horizontal scroll extent only (#1455)', async ({ page }) => {
      await assertProductionCapabilityCountOnlyChangesScrollExtent(page);
    });

    test('destination actions share Capsule material without sharing its radius (#1455)', async ({ page }) => {
      await assertDestinationSharesCapsuleMaterial(
        page,
        '/#/fixture',
        'capsule-shell',
        'surface-action-open-workspace',
      );
      await assertDestinationSharesCapsuleMaterial(
        page,
        '/#/fixture/workspace',
        'workspace-capability-capsule',
        'surface-action-open-terminal',
      );
    });

    test('+ is identical while the Claude CLI is open, with no Work Ring (#2663)', async ({ page }) => {
      await assertCapabilityTriggerPlain(
        page,
        '/#/fixture?pane=claude.exe',
        '/#/fixture',
      );
    });

    test('workspace capability state does not fork its visual grammar (#1451)', async ({ page }) => {
      await assertWorkspaceEntryStateKeepsVisualGrammar(page);
    });

    test('the Context Capsule is a stacked Capsule, not a menu (#1347 SC-41–44)', async ({ page }) => {
      await page.goto('/#/fixture');
      await expect(page.getByTestId('terminal-capsule')).toBeVisible();

      await assertContextCapsule(page, 'web', row.id);
    });

    test('picking an ordinary capability opens its detail, and the Workspace from there', async ({ page }) => {
      await assertRowOpensDetail(page, '/#/fixture');
    });

    test('terminal capsule controls hold the control token height', async ({ page }) => {
      await page.goto('/#/fixture');
      await assertCapsuleControls(page, 'web', row.id);
    });

    test('a wrapping/overflow regression at this viewport fails automatically', async ({ page }) => {
      // Synthetic clip violation scoped to this matrix row: a fixed-width
      // element must not overflow the viewport-sized clip container.
      await page.setContent(`
        <div id="clip" style="width: 100%; overflow: hidden; box-sizing: border-box;">
          <span style="display: inline-block; width: 6000px;">regression widow</span>
        </div>`);
      await expect(
        expectNoUnexpectedOverflow(page.locator('#clip'), optsFor(PATTERN_SESSION_ITEM, 'web', row.id)),
      ).rejects.toThrow(/UI_CONTRACT_VIOLATION/);

      await page.setContent(`<div id="clip"><span>fits at ${row.width}px</span></div>`);
      await expectNoUnexpectedOverflow(page.locator('#clip'), optsFor(PATTERN_SESSION_ITEM, 'web', row.id));
    });

    // #2750 — focus is an interaction state, not outer chrome. Pointer/touch
    // must not add a halo or second frame; keyboard focus must be locatable
    // inside the control. The assertions read the focus tokens from the
    // element, so they fail if a literal ring or an outset outline returns.
    test('focus is modality-aware and stays inside the control (#2750)', async ({ page }) => {
      const SESSION_LIST = 'pattern.session-list';
      await page.goto('/#/fixture');

      // Text-entry fields match :focus-visible on pointer focus, so the border
      // itself carries the focus state — no second frame may appear.
      await page.getByTestId('sidebar-search-toggle').click();
      const search = page.getByRole('textbox', { name: 'Search sessions' });
      await search.click();
      await expect(search).toBeFocused();
      await expectQuietPointerFocus(search, optsFor(SESSION_LIST, 'web', row.id), { border: 'ring' });

      // The Sessions header follows the search field. Both icon controls
      // use the token inset outline for keyboard focus.
      await page.keyboard.press('Tab');
      const view = page.getByRole('button', { name: 'Session view' });
      await expect(view).toBeFocused();
      await expectInsetFocusOutline(view, optsFor(SESSION_LIST, 'web', row.id));
      await page.keyboard.press('Tab');
      const filters = page.getByTestId('session-list-filters');
      await expect(filters).toBeFocused();
      await expectInsetFocusOutline(filters, optsFor(SESSION_LIST, 'web', row.id));

      // Pointer focus on a button paints no focus chrome at all. Return to the
      // text field by pointer first so the button's focus modality is fresh.
      await search.click();
      await filters.click();
      await expect(filters).toBeFocused();
      await expectQuietPointerFocus(filters, optsFor(SESSION_LIST, 'web', row.id));

      // Tabs: the pointer selects quietly; arrow navigation shows focus inside
      // the existing tab geometry.
      await page.goto('/#/fixture/workspace?capability=env');
      await page.getByTestId('env-profile-row-server::staging.env').click();
      const rawTab = page.getByRole('tab', { name: 'Raw' });
      await rawTab.click();
      await expect(rawTab).toBeFocused();
      await expectQuietPointerFocus(rawTab, optsFor(PATTERN_WORKSPACE_NAV, 'web', row.id));

      await page.keyboard.press('ArrowLeft');
      const variablesTab = page.getByRole('tab', { name: 'Variables' });
      await expect(variablesTab).toBeFocused();
      await expectInsetFocusOutline(variablesTab, optsFor(PATTERN_WORKSPACE_NAV, 'web', row.id));

      // Menu rows are located by their focused surface, not by a focus ring.
      await page.getByTestId('env-new-menu').click();
      await page.keyboard.press('ArrowDown');
      const focusedItem = page.locator('[role="menuitem"]:focus');
      await expect(focusedItem).toHaveCount(1);
      await expectQuietPointerFocus(focusedItem, optsFor(PATTERN_POPUP_MENU, 'web', row.id));
      const accent = await focusedItem.evaluate((el) => {
        const probe = el.ownerDocument.createElement('span');
        probe.style.backgroundColor = 'var(--nession-accent)';
        el.ownerDocument.body.appendChild(probe);
        const resolved = getComputedStyle(probe).backgroundColor;
        probe.remove();
        return resolved;
      });
      await expect.poll(() => focusedItem.evaluate((el) => getComputedStyle(el).backgroundColor)).toBe(accent);
      await page.keyboard.press('Escape');
    });

    test('a focused invalid field keeps its error border and still shows focus (#2750)', async ({ page }) => {
      await page.goto('/#/fixture');
      await page.getByTestId('sidebar-search-toggle').click();
      const search = page.getByRole('textbox', { name: 'Search sessions' });
      await search.evaluate((el) => el.setAttribute('aria-invalid', 'true'));
      await search.click();
      await expect(search).toBeFocused();

      // The invalid state owns the border; the transition means it must be
      // polled rather than sampled on the click frame.
      const destructive = await search.evaluate((el) => {
        const probe = el.ownerDocument.createElement('span');
        probe.style.color = 'var(--nession-destructive)';
        el.ownerDocument.body.appendChild(probe);
        const resolved = getComputedStyle(probe).color;
        probe.remove();
        return resolved;
      });
      await expect.poll(() => search.evaluate((el) => getComputedStyle(el).borderTopColor)).toBe(destructive);

      // ...and focus still has an inside-the-control indicator.
      await expectInsetFocusOutline(search, optsFor('pattern.session-list', 'web', row.id));
    });

    test('capability surfaces keep the host layout and one intended scroll owner (#3194)', async ({ page }) => {
      const opts = {
        pattern: 'pattern.workspace-navigation',
        experience: 'web' as const,
        viewport: row.id,
      };

      // Files: the shared master/detail recipe clips the host; the tree and
      // viewer own their own local scroll.
      await page.goto('/#/fixture/workspace?capability=files');
      const files = page.getByTestId('file-workspace');
      await expect(files).toBeVisible();
      await expectWorkspaceMasterDetail(files, opts);
      await expectNoPageOverflow(page, opts);

      // A Workspace detail takes its scroll ancestry from the shared recipe,
      // not from the product component.
      await page.goto('/#/fixture/workspace?capability=session');
      await expect(page.getByTestId('session-details-web')).toHaveAttribute(
        'data-workspace-scroll-owner',
        'true',
      );
      await expectNoPageOverflow(page, opts);

      // A long configuration state has exactly one scroller, the policy panel;
      // its fields keep one label/control edge.
      await page.goto('/#/fixture/workspace?capability=sandbox');
      await page.getByTestId('sandbox-section-policies').click();
      await page.getByTestId('sandbox-tab-filesystem').click();
      await growUntilWorkspaceScrolls(page, 'sandbox-fs-read-add');
      const sandboxForm = page.locator('[data-recipe="configuration-form"]').first();
      await expectFormFieldAlignment(sandboxForm, opts);
      await expectSingleWorkspaceScrollOwner(page.getByTestId('workspace-tool-content'), {
        ...opts,
        recipe: false,
      });
      await expectNoPageOverflow(page, opts);
    });
  });
}
