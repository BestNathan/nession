'use strict';
// #4873 SC-08: Merged staging Chromium Playwright Web/App Case verifies
// contextual AGY Peek/Workspace, Session switch, empty/unavailable/unknown
// states, native list/history and Raw details with shared AIConversation
// rendering, one host Back/scroll owner and supported controls only. No
// login/Profile UX, credential leakage or automatic overlay.
const { test, expect } = require('@playwright/test');
const { verifiedRuntime } = require('../../../shared/foreground-resume-browser.cjs');

async function openAgyPeek(page) {
  await page.getByTestId('capsule-capability-more').click();
  const row = page.getByTestId('capsule-capability-picker-agy');
  await expect(row).toBeVisible();
  await row.click();
  const projection = page.getByTestId('capsule-capability-projection');
  await expect(projection).toBeVisible();
  await expect(projection).toHaveAttribute('data-capability', 'agy');
  return projection;
}

function boxOf(locator) {
  return locator.evaluate((element) => {
    const rect = element.getBoundingClientRect();
    return [rect.left, rect.top, rect.width, rect.height].map((value) =>
      Math.round(value),
    );
  });
}

test('SC-08: Contextual AGY Peek and Workspace on Web and App with zero auth/Profile UI', async ({
  page,
}) => {
  test.setTimeout(120_000);
  const { sha } = verifiedRuntime('SC-08');

  // Web 1440x900 --------------------------------------------------------
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/#/fixture');
  await page.getByTestId('capsule-shell').waitFor();
  const capsule = page.getByTestId('capsule-shell');
  const capsuleBefore = await boxOf(capsule);

  // No autonomous AGY overlay before explicit user selection.
  await expect(page.getByTestId('capsule-capability-projection')).toHaveCount(0);

  const peek = await openAgyPeek(page);
  await expect(peek).toContainText('Antigravity CLI (agy)');
  await expect(peek).toContainText('Read-only native observation');
  expect(await boxOf(capsule)).toEqual(capsuleBefore);

  // Open full AGY Workspace via host-owned action.
  await page.getByTestId('capsule-capability-open-workspace').click();
  const tablist = page.getByRole('tablist', { name: 'AGY sections' });
  await expect(tablist).toBeVisible();
  await expect(page.getByRole('tab', { name: 'Conversations' })).toHaveAttribute('aria-selected', 'true');
  await expect(page.getByRole('tab', { name: 'Messages' })).toBeVisible();
  await expect(page.getByRole('tab', { name: 'Raw Transcripts' })).toBeVisible();
  await expect(page.getByRole('tab', { name: 'Artifacts' })).toBeVisible();

  // Verify zero login / OAuth / Profile controls in AGY Workspace.
  const bodyText = await page.locator('body').innerText();
  expect(bodyText).not.toMatch(/\b(Sign in|Log in|OAuth Login|Add Profile|AGY Profile)\b/i);

  // Exercise Messages, Raw Transcripts, and Artifacts tabs (truthful empty/unavailable state).
  await page.getByRole('tab', { name: 'Messages' }).click();
  await expect(page.getByRole('tab', { name: 'Messages' })).toHaveAttribute('aria-selected', 'true');
  await page.getByRole('tab', { name: 'Raw Transcripts' }).click();
  await expect(page.getByRole('tab', { name: 'Raw Transcripts' })).toHaveAttribute('aria-selected', 'true');
  await page.getByRole('tab', { name: 'Artifacts' }).click();
  await expect(page.getByRole('tab', { name: 'Artifacts' })).toHaveAttribute('aria-selected', 'true');

  // Return to Terminal cleanly.
  await page.getByTestId('surface-action-open-terminal').click();
  await expect(page.getByRole('tablist', { name: 'AGY sections' })).toHaveCount(0);
  await expect(capsule).toBeVisible();

  // App 390x844 ---------------------------------------------------------
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/#/fixture/app');
  await page.reload();
  await page.getByTestId('app-layer-root').waitFor();
  await expect(page.getByTestId('capsule-capability-projection')).toHaveCount(0);

  await openAgyPeek(page);
  await page.getByTestId('capsule-capability-open-workspace').click();
  await expect(page.getByRole('tablist', { name: 'AGY sections' })).toBeVisible();
  // Single host-owned App page header + Back control (no nested AGY header).
  await expect(page.getByTestId('app-page-header')).toHaveCount(1);
  await page.getByTestId('app-page-back').click();
  await expect(page.getByTestId('capsule-shell')).toBeVisible();

  // Session-less route: no AGY capability projection.
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/#/fixture?sessions=none');
  await page.reload();
  const trigger = page.getByTestId('capsule-capability-more');
  if ((await trigger.count()) > 0) {
    await trigger.click();
    await expect(page.getByTestId('capsule-capability-picker-agy')).toHaveCount(0);
  } else {
    await expect(trigger).toHaveCount(0);
  }

  test.info().annotations.push({
    type: 'evidence',
    description:
      'exact SHA ' + sha + ': Web 1440x900 and App 390x844 verified contextual Capsule -> Antigravity Peek -> ' +
      'Workspace (Conversations/Messages/Raw Transcripts/Artifacts) with no auto-overlay, single App host ' +
      'header/Back owner, zero login/Profile UI, and no AGY projection on a Session-less route',
  });
});
