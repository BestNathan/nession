// e2e/tests/browser/session-metadata.spec.ts
//
// #2789 — Session metadata is Session-owned work context, separate from the
// tmux name and the Session identity. These cases drive the production
// `SessionDetails` / `SessionList` components against the fixture's canned
// Agent store, so the Web and App experiences are proven on the real DOM.
//
// Local runs are forbidden for the same reason as fixture-app.spec.ts: the
// e2e webServer stack operates tmux. CI-only.
import { expect, test, type Page } from '@playwright/test';

declare global {
  interface Window {
    fixtureSessionMetadata?: {
      /** Report a same-public-id replacement under a new durable instance (#3424). */
      replaceIncarnation: (sessionId: string, options?: { report?: boolean; revision?: number }) => void;
      /** Report the current incarnation again: an ordinary list refresh (#3424). */
      refresh: (sessionId: string) => void;
      /** Hold the next metadata read until `releaseRead()` (#3319). */
      holdNextRead: () => void;
      releaseRead: () => void;
      /** Hold the next successful save answer until `releaseSave()` (#2970). */
      releaseSave: () => void;
      saves: () => number;
      saveRequests: () => readonly { expected_revision: unknown; expected_instance_id: unknown }[];
      heldRead: () => boolean;
    };
  }
}

test.skip(!process.env.CI, 'local only — runs in CI workflow only');

const SELECTED_ID = 'devbox-01:fix-terminal-reconnect';

test.describe('Web', () => {
  test.use({ viewport: { width: 1440, height: 900 } });

  test('reads, edits, saves and cancels Session metadata in Workspace', async ({ page }) => {
    await page.goto('/#/fixture/workspace?capability=session&sessionMetadata=normal');

    await expect(page.getByTestId('session-details')).toBeVisible();
    await expect(page.getByTestId('session-title')).toHaveText(
      'Terminal reconnect reliability',
    );
    // The display title never replaces the Session identity.
    await expect(page.getByTestId('session-details')).toContainText(SELECTED_ID);

    await page.getByTestId('session-metadata-edit').click();
    const title = page.getByLabel('Title');
    await expect(title).toHaveValue('Terminal reconnect reliability');
    await title.fill('Reconnect hardening');
    await page.getByLabel('Description').fill('Verify the control-mode recovery path.');

    // Keyboard entry: Enter commits a tag.
    const tagEntry = page.getByLabel('Add tag');
    await tagEntry.fill('recovery');
    await tagEntry.press('Enter');
    await expect(page.getByTestId('session-metadata-tags-editor')).toContainText('#recovery');

    await page.getByTestId('session-metadata-save').click();
    await expect(page.getByTestId('session-metadata-notice')).toContainText(
      'Session ID are unchanged',
    );
    await expect(page.getByTestId('session-title')).toHaveText('Reconnect hardening');
    await expect(page.getByTestId('session-metadata-tags-view')).toContainText('#recovery');
    await expect(page.getByTestId('session-details')).toContainText(SELECTED_ID);

    // Cancel discards the draft and restores the saved view.
    await page.getByTestId('session-metadata-edit').click();
    await page.getByLabel('Title').fill('Discarded draft');
    await page.getByTestId('session-metadata-cancel').click();
    await expect(page.getByTestId('session-title')).toHaveText('Reconnect hardening');
    await expect(page.getByTestId('session-metadata-notice')).toHaveCount(0);
  });

  test('legacy and metadata titles drive Session navigation', async ({ page }) => {
    await page.goto('/#/fixture?sessionMetadata=normal');

    const row = page.getByTestId(`session-item-${SELECTED_ID}`);
    await expect(row.getByTestId('session-item-title')).toHaveText(
      'Terminal reconnect reliability',
    );
    // A Session without metadata keeps its tmux name.
    await expect(
      page.getByTestId('session-item-macbook:review-pr-561').getByTestId('session-item-title'),
    ).toHaveText('review-pr-561');
    // Tags stay out of navigation rows.
    await expect(page.getByTestId('session-metadata-tag')).toHaveCount(0);

    await page.goto('/#/fixture/workspace?capability=session&sessionMetadata=legacy');
    await expect(page.getByTestId('session-title')).toHaveText('fix-terminal-reconnect');
    await expect(page.getByTestId('session-metadata-description-empty')).toContainText(
      'no saved details yet',
    );

    await page.getByTestId('session-metadata-edit').click();
    await page.getByLabel('Title').fill('First saved title');
    await page.getByTestId('session-metadata-save').click();
    await expect(page.getByTestId('session-title')).toHaveText('First saved title');
  });

  test('a revision conflict keeps the draft until the user discards it', async ({ page }) => {
    await page.goto('/#/fixture/workspace?capability=session&sessionMetadata=conflict');

    await expect(page.getByTestId('session-title')).toHaveText(
      'Terminal reconnect reliability',
    );
    await page.getByTestId('session-metadata-edit').click();
    await page.getByLabel('Title').fill('My unsaved draft');
    await page.getByTestId('session-metadata-save').click();

    const conflict = page.getByTestId('session-metadata-conflict');
    await expect(conflict).toBeVisible();
    await expect(conflict).toContainText('Your draft is still here');
    await expect(page.getByLabel('Title')).toHaveValue('My unsaved draft');

    await page.getByTestId('session-metadata-reload').click();
    await expect(page.getByTestId('session-title')).toHaveText(
      'Terminal reconnect — updated elsewhere',
    );
    await expect(page.getByTestId('session-metadata-conflict')).toHaveCount(0);
    await expect(page.getByTestId('session-metadata-editor')).toHaveCount(0);
  });

  test('a same-name incarnation replacement clears the cached context in place', async ({ page }) => {
    await page.goto('/#/fixture/workspace?capability=session&sessionMetadata=incarnation');

    await expect(page.getByTestId('session-title')).toHaveText(
      'Terminal reconnect reliability',
    );

    // The fixture reports the same public id under a new durable instance;
    // the production metadata owner fences the old read and reads the new one.
    await page.evaluate(
      (id) => window.fixtureSessionMetadata?.replaceIncarnation(id),
      SELECTED_ID,
    );

    // No reload, no reconnect: the details view falls back to the session name and
    // then shows the new instance's empty metadata.
    await expect(page.getByTestId('session-title')).toHaveText('fix-terminal-reconnect');
    await expect(page.getByTestId('session-metadata-description-empty')).toContainText(
      'no saved details yet',
    );
    await expect(page.getByTestId('session-details')).not.toContainText(
      'Terminal reconnect reliability',
    );
  });

  async function beginEmptyDraft(page: Page) {
    await page.goto('/#/fixture/workspace?capability=session&sessionMetadata=stale-draft');
    await expect(page.getByTestId('session-metadata-description-empty')).toContainText('no saved details yet');
    await page.getByTestId('session-metadata-edit').click();
    await page.getByLabel('Title').fill('Draft for the original Session');
  }

  test('an observed same-name replacement refuses an old revision-zero draft before sending it (#3981)', async ({ page }) => {
    await beginEmptyDraft(page);
    await page.evaluate((id) => window.fixtureSessionMetadata?.replaceIncarnation(id), SELECTED_ID);
    await page.getByTestId('session-metadata-save').click();

    await expect(page.getByTestId('session-metadata-notice')).toContainText('This Session was replaced');
    await expect(page.getByLabel('Title')).toHaveValue('Draft for the original Session');
    expect(await page.evaluate(() => window.fixtureSessionMetadata?.saveRequests())).toEqual([]);
    await page.getByTestId('session-metadata-cancel').click();
    await expect(page.getByTestId('session-metadata-description-empty')).toContainText('no saved details yet');
    await expect(page.getByTestId('session-title')).toHaveText('fix-terminal-reconnect');
  });

  for (const revision of [0, 2]) {
    test(`the Agent receives the draft identity before a replacement at revision ${revision} is reported (#3981)`, async ({ page }) => {
      await beginEmptyDraft(page);
      await page.evaluate(({ id, revision }) => {
        window.fixtureSessionMetadata?.replaceIncarnation(id, { report: false, revision });
      }, { id: SELECTED_ID, revision });
      await page.getByTestId('session-metadata-save').click();

      await expect(page.getByTestId('session-metadata-conflict')).toContainText('Your draft is still here');
      await expect(page.getByLabel('Title')).toHaveValue('Draft for the original Session');
      expect(await page.evaluate(() => window.fixtureSessionMetadata?.saveRequests())).toEqual([
        { expected_revision: 0, expected_instance_id: 'fixture-instance-1' },
      ]);

      await page.evaluate((id) => window.fixtureSessionMetadata?.refresh(id), SELECTED_ID);
      await page.getByTestId('session-metadata-reload').click();
      await expect(page.getByTestId('session-metadata-editor')).toHaveCount(0);
      await expect(page.getByTestId('session-title')).toHaveText('fix-terminal-reconnect');
      await expect(page.getByTestId('session-metadata-description-empty')).toBeVisible();
    });
  }

  // #3748 — a save's successful answer is only the cache's answer while the
  // public id still names the instance the write was sent under. These Cases
  // hold the answer the fixture committed to the previous incarnation, recreate
  // the Session under the same name, and settle the two responses in both
  // orders. The sidebar row and the Edit details dialog read the same cache
  // entry, so both are asserted.
  const INCARNATION_ROUTE = '/#/fixture?sessionMetadata=ownership-save';
  const OLD_SAVE_TITLE = 'Previous incarnation title';
  const TMUX_NAME = 'fix-terminal-reconnect';

  async function beginHeldSave(page: Page) {
    await page.goto(INCARNATION_ROUTE);
    const row = page.getByTestId(`session-item-${SELECTED_ID}`);
    await expect(row.getByTestId('session-item-title')).toHaveText(
      'Terminal reconnect reliability',
    );

    // The authoritative list names the current durable instance before the
    // write starts; the save is sent under it (#3424/#3748).
    await page.evaluate((id) => window.fixtureSessionMetadata?.refresh(id), SELECTED_ID);

    await page.getByTestId(`session-actions-${SELECTED_ID}`).click();
    await page.getByTestId(`session-actions-edit-${SELECTED_ID}`).click();
    const dialog = page.getByTestId('session-details-dialog');
    await expect(dialog).toBeVisible();
    await expect(page.getByTestId('session-title')).toHaveText(
      'Terminal reconnect reliability',
    );

    await page.getByLabel('Title').fill(OLD_SAVE_TITLE);
    await page.getByTestId('session-metadata-save').click();
    // The fixture commits the write to the previous incarnation and holds its
    // answer until the Case releases it.
    await expect.poll(() => page.evaluate(() => window.fixtureSessionMetadata?.saves())).toBe(1);
    return { row, dialog };
  }

  test('a held save answer cannot restore the previous incarnation after its replacement read', async ({ page }) => {
    const { row, dialog } = await beginHeldSave(page);

    // The tmux Session is killed and recreated under the same public id; the
    // replacement's empty metadata read settles first. The editor is still
    // saving, so the header and row are the cache projections that are visible.
    await page.evaluate(
      (id) => window.fixtureSessionMetadata?.replaceIncarnation(id),
      SELECTED_ID,
    );
    await expect(page.getByTestId('session-title')).toHaveText(TMUX_NAME);
    await expect(row.getByTestId('session-item-title')).toHaveText(TMUX_NAME);

    // The previous incarnation's already-committed answer now settles. It must
    // neither publish its title nor fence the replacement's answer.
    await page.evaluate(() => window.fixtureSessionMetadata?.releaseSave());
    await expect(page.getByTestId('session-metadata-notice')).toContainText(
      'This Session was replaced',
    );
    await expect(page.getByLabel('Title')).toHaveValue(OLD_SAVE_TITLE);
    await expect(page.getByTestId('session-title')).toHaveText(TMUX_NAME);
    await expect(row.getByTestId('session-item-title')).toHaveText(TMUX_NAME);
    await page.getByTestId('session-metadata-cancel').click();
    await expect(dialog).not.toContainText(OLD_SAVE_TITLE);
    await expect(dialog).toContainText('no saved details yet');
  });

  test('a held save answer cannot fence the replacement read that settles after it', async ({ page }) => {
    const { row, dialog } = await beginHeldSave(page);

    // Hold the new instance's own read, then recreate the Session.
    await page.evaluate(() => window.fixtureSessionMetadata?.holdNextRead());
    await page.evaluate(
      (id) => window.fixtureSessionMetadata?.replaceIncarnation(id),
      SELECTED_ID,
    );
    await expect.poll(() => page.evaluate(() => window.fixtureSessionMetadata?.heldRead())).toBe(true);
    await expect(page.getByTestId('session-title')).toHaveText(TMUX_NAME);
    await expect(row.getByTestId('session-item-title')).toHaveText(TMUX_NAME);

    // The old answer settles first. It must not publish, and it must not fence
    // the replacement's still-pending read.
    await page.evaluate(() => window.fixtureSessionMetadata?.releaseSave());
    await expect(page.getByTestId('session-metadata-notice')).toContainText(
      'This Session was replaced',
    );
    await expect(page.getByLabel('Title')).toHaveValue(OLD_SAVE_TITLE);
    await expect(page.getByTestId('session-title')).toHaveText(TMUX_NAME);
    await expect(row.getByTestId('session-item-title')).toHaveText(TMUX_NAME);
    await expect.poll(() => page.evaluate(() => window.fixtureSessionMetadata?.heldRead())).toBe(true);

    // Releasing the replacement's read publishes its own empty context.
    await page.evaluate(() => window.fixtureSessionMetadata?.releaseRead());
    await page.getByTestId('session-metadata-cancel').click();
    await expect(page.getByTestId('session-metadata-loading')).toHaveCount(0);
    await expect(page.getByTestId('session-metadata-description-empty')).toContainText(
      'no saved details yet',
    );
    await expect(page.getByTestId('session-title')).toHaveText(TMUX_NAME);
    await expect(row.getByTestId('session-item-title')).toHaveText(TMUX_NAME);
    await expect(dialog).not.toContainText(OLD_SAVE_TITLE);
  });

  test('a save for the unchanged incarnation still updates the row and details', async ({ page }) => {
    // The negative control for the incarnation fence: with no replacement
    // observed, the successful answer publishes immediately (SC-02).
    const { row, dialog } = await beginHeldSave(page);

    await page.evaluate(() => window.fixtureSessionMetadata?.releaseSave());
    await expect(page.getByTestId('session-metadata-notice')).toContainText(
      'Session ID are unchanged',
    );
    await expect(page.getByTestId('session-title')).toHaveText(OLD_SAVE_TITLE);
    await expect(row.getByTestId('session-item-title')).toHaveText(OLD_SAVE_TITLE);
    await expect(dialog).toContainText(OLD_SAVE_TITLE);
  });

  test('an unreachable Agent reports the failure instead of a save', async ({ page }) => {
    await page.goto('/#/fixture/workspace?capability=session&sessionMetadata=offline');

    await expect(page.getByTestId('session-metadata-error')).toContainText('Agent is offline');
    await expect(page.getByTestId('session-metadata-edit')).toHaveCount(0);
    await expect(page.getByTestId('session-title')).toHaveText('fix-terminal-reconnect');

    await page.getByTestId('session-metadata-retry').click();
    await expect(page.getByTestId('session-metadata-error')).toContainText('Agent is offline');
  });
});

test.describe('App', () => {
  test.use({ viewport: { width: 390, height: 844 }, hasTouch: true });

  test('edits metadata at Workspace depth with a reachable leave', async ({ page }) => {
    await page.goto('/#/fixture/app?sessionMetadata=normal');
    await page.getByTestId('app-header-workspace').click();
    await page.getByTestId('workspace-tool-session').click();

    await expect(page.getByTestId('session-details-app')).toBeVisible();
    await expect(page.getByTestId('session-title')).toHaveText(
      'Terminal reconnect reliability',
    );

    await page.getByTestId('session-metadata-edit').click();
    // The editor scrolls inside the App's bounded Workspace scroller; the
    // navigation bar stays outside it and remains reachable.
    const save = page.getByTestId('session-metadata-save');
    await save.scrollIntoViewIfNeeded();
    await expect(save).toBeInViewport();
    await expect(page.getByTestId('app-page-header')).toBeVisible();

    await page.getByLabel('Title').fill('App edited title');
    await save.tap();
    await expect(page.getByTestId('session-title')).toHaveText('App edited title');

    await page.getByTestId('app-page-back').click();
    await expect(page.getByTestId('app-layer-workspace')).toHaveCount(0);
  });
});
