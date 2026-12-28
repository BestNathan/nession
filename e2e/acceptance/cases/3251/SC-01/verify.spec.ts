// #3251 SC-01: AI appears as one current-Session-bound Workspace capability
// with independent Skills/MCP tabs, multi-Harness source filtering, detail per
// resource location, no separate Agent picker, and single host-owned App Back.
import { expect, test } from '@playwright/test';

const WEB = '/#/fixture/workspace?capability=ai&ai=ready';
const APP = '/#/fixture/app?ai=ready';

test('SC-01: AI Workspace capability Web master/detail and App list-detail', async ({ page }) => {
  test.setTimeout(180_000);
  const sha = String(process.env.NESSION_ACCEPTANCE_TARGET_SHA ?? '');
  expect(sha).toMatch(/^[0-9a-f]{40}$/);

  // Web 1180x900
  await page.setViewportSize({ width: 1180, height: 900 });
  await page.goto(WEB);
  await expect(page.getByTestId('ai-resources-web')).toBeVisible();
  await expect(page.getByTestId('ai-tab-skills')).toHaveAttribute('aria-selected', 'true');
  await expect(page.getByTestId('ai-tab-mcp')).toHaveAttribute('aria-selected', 'false');
  await expect(page.getByTestId('ai-session-context')).toBeVisible();
  await expect(page.getByTestId('ai-skill-row-review-go-claude')).toBeVisible();
  await expect(page.getByTestId('ai-skill-conflict-badge')).toHaveCount(2);

  // Source filter works independently
  await page.getByTestId('ai-skills-filter-claude').click();
  await expect(page.getByTestId('ai-skill-row-review-go-claude')).toBeVisible();
  await expect(page.getByTestId('ai-skill-row-coding-standards-global')).toHaveCount(0);
  await page.getByTestId('ai-skills-filter-all').click();

  // Select Skill detail
  await page.getByTestId('ai-skill-row-review-go-claude').click();
  await expect(page.getByTestId('ai-skill-detail-title')).toHaveText('review-go');

  // Switch to MCP tab
  await page.getByTestId('ai-tab-mcp').click();
  await expect(page.getByTestId('ai-tab-mcp')).toHaveAttribute('aria-selected', 'true');
  await expect(page.getByTestId('ai-mcp-row-docs-claude')).toBeVisible();
  await page.getByTestId('ai-mcp-row-docs-claude').click();
  await expect(page.getByTestId('ai-mcp-detail-title')).toHaveText('docs');

  // Web compact 1024x768 no horizontal overflow
  await page.setViewportSize({ width: 1024, height: 768 });
  const webOverflow = await page.evaluate(
    () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
  );
  expect(webOverflow).toBeLessThanOrEqual(1);

  // App 390x844 list -> detail with host-owned single Back + persistent capsule
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(APP);
  await page.reload();
  await expect(page.getByTestId('ai-resources-app')).toBeVisible();
  await page.getByTestId('ai-tab-skills').click();
  await expect(page.getByTestId('ai-skill-row-review-go-claude')).toBeVisible();
  await page.getByTestId('ai-skill-row-review-go-claude').click();
  await expect(page.getByTestId('ai-skill-detail-title')).toHaveText('review-go');
  await expect(page.locator('[data-testid="workspace-tool-bar"]')).toBeVisible();

  // Single host Back returns from detail -> list
  await page.getByRole('button', { name: /back/i }).first().click();
  await expect(page.getByTestId('ai-skill-row-review-go-claude')).toBeVisible();

  // App compact 375x812 no horizontal overflow
  await page.setViewportSize({ width: 375, height: 812 });
  const appOverflow = await page.evaluate(
    () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
  );
  expect(appOverflow).toBeLessThanOrEqual(1);
});
