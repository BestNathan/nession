import { expect, test } from '@playwright/test';

test('AI Resources exposes independent Skills and MCP tabs on Web with filtering and preview (#3251)', async ({
  page,
}) => {
  await page.setViewportSize({ width: 1180, height: 900 });
  await page.goto('/#/fixture/workspace?capability=ai&ai=ready');
  await expect(page.getByTestId('ai-resources-web')).toBeVisible({ timeout: 20_000 });
  await expect(page.getByTestId('ai-tab-skills')).toHaveAttribute('aria-selected', 'true');
  await expect(page.getByTestId('ai-tab-mcp')).toHaveAttribute('aria-selected', 'false');
  await expect(page.getByTestId('ai-session-context')).toBeVisible();
  await expect(page.getByTestId('ai-skill-row-review-go-claude')).toBeVisible();
  await expect(page.getByTestId('ai-skill-conflict-badge')).toHaveCount(2);

  // Source filter & search remain independent between Skills and MCP
  await page.getByTestId('ai-skills-filter-claude').click();
  await page.getByTestId('ai-skills-search').fill('review-go');
  await expect(page.getByTestId('ai-skill-row-review-go-claude')).toBeVisible();
  await expect(page.getByTestId('ai-skill-row-coding-standards-global')).toHaveCount(0);

  await page.getByTestId('ai-skill-row-review-go-claude').click();
  await expect(page.getByTestId('ai-skill-detail-title')).toHaveText('review-go');

  await page.getByTestId('ai-tab-mcp').click();
  await expect(page.getByTestId('ai-tab-mcp')).toHaveAttribute('aria-selected', 'true');
  await expect(page.getByTestId('ai-mcp-search')).toHaveValue('');
  await expect(page.getByTestId('ai-mcp-row-docs-claude')).toBeVisible();
  await page.getByTestId('ai-mcp-row-docs-claude').click();
  await expect(page.getByTestId('ai-mcp-detail-title')).toHaveText('docs');

  // Conversion preview excludes literal credentials and never auto-copies them
  await page.getByTestId('ai-mcp-action-share').click();
  await page.getByTestId('ai-mcp-share-preview-btn').click();
  await expect(page.getByTestId('ai-mcp-excluded-creds')).toContainText('header.Authorization');
  await page.getByTestId('ai-mcp-share-cancel').click();

  // Compact Web viewport keeps zero horizontal overflow
  await page.setViewportSize({ width: 1024, height: 768 });
  expect(
    await page.evaluate(
      () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
    ),
  ).toBeLessThanOrEqual(1);
});

test('AI Resources distinguishes partial, offline, and no-session states (#3251)', async ({
  page,
}) => {
  await page.setViewportSize({ width: 1180, height: 900 });

  await page.goto('/#/fixture/workspace?capability=ai&ai=partial');
  await page.reload();
  await expect(page.getByTestId('ai-resources-web')).toBeVisible({ timeout: 20_000 });
  await expect(page.getByTestId('ai-skills-partial-agy')).toBeVisible();
  await expect(page.getByTestId('ai-skill-row-review-go-claude')).toBeVisible();

  await page.goto('/#/fixture/workspace?capability=ai&ai=offline');
  await page.reload();
  await expect(page.getByTestId('ai-skills-offline')).toBeVisible({ timeout: 20_000 });

  await page.goto('/#/fixture/workspace?capability=ai&ai=no-session');
  await page.reload();
  await expect(page.getByTestId('ai-skills-no-session')).toBeVisible({ timeout: 20_000 });
});

test('AI Resources App list-detail uses single host Back and preserves capsule (#3251)', async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/#/fixture/app?ai=ready');
  await page.reload();
  await expect(page.getByTestId('ai-resources-app')).toBeVisible({ timeout: 20_000 });
  await expect(page.getByTestId('ai-skills-list')).toBeVisible();
  await expect(page.getByTestId('workspace-tool-bar')).toBeVisible();

  await page.getByTestId('ai-skill-row-review-go-claude').click();
  await expect(page.getByTestId('ai-skills-detail')).toBeVisible();
  await expect(page.getByTestId('ai-skill-detail-title')).toHaveText('review-go');
  await expect(page.getByTestId('workspace-tool-bar')).toBeVisible();

  await page.getByRole('button', { name: /back/i }).first().click();
  await expect(page.getByTestId('ai-skills-list')).toBeVisible();

  await page.setViewportSize({ width: 375, height: 812 });
  expect(
    await page.evaluate(
      () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
    ),
  ).toBeLessThanOrEqual(1);
});
