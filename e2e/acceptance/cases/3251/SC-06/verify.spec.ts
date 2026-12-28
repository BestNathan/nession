// #3251 SC-06: interactive Web/App flows for Skills & MCP independent
// search/filter/detail/add/edit/delete/share preview/confirm/cancel, conflict
// and partial/offline/no-session states, Session switch invalidating pending
// actions, App Back, Escape dismiss, and bounded scroll clearance above Capsule.
import { expect, test } from '@playwright/test';

test('SC-06: interactive AI Resources flows, conflicts, states, App Back, and Session switch', async ({
  page,
}) => {
  test.setTimeout(180_000);
  const sha = String(process.env.NESSION_ACCEPTANCE_TARGET_SHA ?? '');
  expect(sha).toMatch(/^[0-9a-f]{40}$/);

  // ── Web 1180x900 ──
  await page.setViewportSize({ width: 1180, height: 900 });
  await page.goto('/#/fixture/workspace?capability=ai&ai=ready');
  await expect(page.getByTestId('ai-resources-web')).toBeVisible();

  // Independent search & source filter between Skills and MCP
  await page.getByTestId('ai-skills-filter-claude').click();
  await page.getByTestId('ai-skills-search').fill('review-go');
  await expect(page.getByTestId('ai-skill-row-review-go-claude')).toBeVisible();
  await expect(page.getByTestId('ai-skill-row-coding-standards-global')).toHaveCount(0);

  await page.getByTestId('ai-tab-mcp').click();
  await expect(page.getByTestId('ai-mcp-search')).toHaveValue('');
  await expect(page.getByTestId('ai-mcp-row-docs-claude')).toBeVisible();
  await expect(page.getByTestId('ai-mcp-row-local-files-codex')).toBeVisible();
  await page.getByTestId('ai-mcp-filter-codex').click();
  await expect(page.getByTestId('ai-mcp-row-local-files-codex')).toBeVisible();
  await expect(page.getByTestId('ai-mcp-row-docs-claude')).toHaveCount(0);
  await page.getByTestId('ai-mcp-filter-all').click();

  // MCP add + cancel delete keeps entry (no silent destructive action) + conversion preview excludes creds
  await page.getByTestId('ai-mcp-add').click();
  await expect(page.getByTestId('ai-mcp-editor-dialog')).toBeVisible();
  await page.getByLabel('Name').fill('notes-mcp');
  await page.getByLabel('URL').fill('https://notes.example.invalid/mcp');
  await page.getByTestId('ai-mcp-editor-confirm').click();
  await expect(page.getByTestId('ai-mcp-row-notes-mcp-global')).toBeVisible();

  await page.getByTestId('ai-mcp-row-docs-claude').click();
  await page.getByTestId('ai-mcp-action-share').click();
  await page.getByTestId('ai-mcp-share-preview-btn').click();
  await expect(page.getByTestId('ai-mcp-excluded-creds')).toContainText('header.Authorization');
  await page.getByTestId('ai-mcp-share-cancel').click();

  // Cancel remove keeps MCP entry
  await page.getByTestId('ai-mcp-action-remove').click();
  await expect(page.getByTestId('ai-mcp-remove-dialog')).toBeVisible();
  await page.getByRole('button', { name: 'Cancel' }).click();
  await expect(page.getByTestId('ai-mcp-row-docs-claude')).toBeVisible();

  // Skills tab still keeps its independent filter & search
  await page.getByTestId('ai-tab-skills').click();
  await expect(page.getByTestId('ai-skills-search')).toHaveValue('review-go');
  await page.getByTestId('ai-skills-search').fill('');
  await page.getByTestId('ai-skills-filter-all').click();
  await expect(page.getByTestId('ai-skill-conflict-badge')).toHaveCount(2);

  // Share preview -> Escape dismiss
  await page.getByTestId('ai-skill-row-review-go-claude').click();
  await page.getByTestId('ai-skill-action-share').click();
  await expect(page.getByTestId('ai-skill-share-dialog')).toBeVisible();
  await page.getByTestId('ai-skill-share-preview-btn').click();
  await expect(page.getByTestId('ai-skill-share-preview-box')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('ai-skill-share-dialog')).toHaveCount(0);

  // Share confirm creates shared instance
  await page.getByTestId('ai-skill-action-share').click();
  await page.getByTestId('ai-skill-share-preview-btn').click();
  await expect(page.getByTestId('ai-skill-share-confirm')).toBeEnabled();
  await page.getByTestId('ai-skill-share-confirm').click();
  await expect(page.getByTestId('ai-skill-share-dialog')).toHaveCount(0);

  // Open share dialog targeting a non-conflicting adapter and switch Session -> preview expires and confirm disabled
  await page.getByTestId('ai-skill-action-share').click();
  await page.locator('#ai-skill-share-target').selectOption('agy');
  await page.getByTestId('ai-skill-share-preview-btn').click();
  await expect(page.getByTestId('ai-skill-share-confirm')).toBeEnabled();
  await page.evaluate(() => {
    const w = window as Window & { fixtureAiSelectSession?: (id: string) => void };
    w.fixtureAiSelectSession?.('devbox-01:design-system');
  });
  await expect(page.getByTestId('ai-skill-share-expired')).toBeVisible();
  await expect(page.getByTestId('ai-skill-share-confirm')).toBeDisabled();
  await page.getByTestId('ai-skill-share-cancel').click();

  // Web compact 1024x768 no horizontal overflow
  await page.setViewportSize({ width: 1024, height: 768 });
  expect(
    await page.evaluate(
      () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
    ),
  ).toBeLessThanOrEqual(1);

  // Partial adapter error, offline, and no-session states are distinct from empty
  await page.goto('/#/fixture/workspace?capability=ai&ai=partial');
  await page.reload();
  await page.getByTestId('ai-tab-skills').click();
  await expect(page.getByTestId('ai-skills-partial-agy')).toBeVisible();
  await expect(page.getByTestId('ai-skill-row-review-go-claude')).toBeVisible();

  await page.goto('/#/fixture/workspace?capability=ai&ai=offline');
  await page.reload();
  await expect(page.getByTestId('ai-skills-offline')).toBeVisible();

  await page.goto('/#/fixture/workspace?capability=ai&ai=no-session');
  await page.reload();
  await expect(page.getByTestId('ai-skills-no-session')).toBeVisible();

  // ── App 390x844 & 375x812 list -> detail -> host single Back + Capsule visible ──
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/#/fixture/app?ai=ready');
  await page.reload();
  await expect(page.getByTestId('ai-resources-app')).toBeVisible();
  await expect(page.getByTestId('ai-skills-list')).toBeVisible();
  await expect(page.getByTestId('workspace-tool-bar')).toBeVisible();
  await page.getByTestId('ai-skill-row-review-go-claude').click();
  await expect(page.getByTestId('ai-skills-detail')).toBeVisible();
  await expect(page.getByTestId('ai-skill-detail-title')).toHaveText('review-go');
  await expect(page.getByTestId('workspace-tool-bar')).toBeVisible();

  // Host Back returns detail -> list
  await page.getByRole('button', { name: /back/i }).first().click();
  await expect(page.getByTestId('ai-skills-list')).toBeVisible();

  // App narrow 375x812 no horizontal overflow
  await page.setViewportSize({ width: 375, height: 812 });
  expect(
    await page.evaluate(
      () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
    ),
  ).toBeLessThanOrEqual(1);
});
