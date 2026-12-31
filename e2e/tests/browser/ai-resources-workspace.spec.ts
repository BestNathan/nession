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
  const shareDialog = page.getByTestId('ai-mcp-share-dialog');
  await expect(shareDialog).toBeVisible();
  await expect(shareDialog).toHaveAttribute('data-size', 'standard');
  await page.getByTestId('ai-mcp-share-preview-btn').click();
  await expect(page.getByTestId('ai-mcp-excluded-creds')).toContainText('header.Authorization');

  // Verify dialog viewport gutter, DialogBody horizontal padding, and short-viewport scroll (#5831)
  await page.setViewportSize({ width: 844, height: 390 });
  await expect
    .poll(() =>
      shareDialog.evaluate((el) => {
        const rect = el.getBoundingClientRect();
        return {
          settled: el.getAnimations().every((a) => a.playState !== 'running'),
          left: Math.round(rect.left),
          rightGap: Math.round(window.innerWidth - rect.right),
          top: Math.round(rect.top),
          bottomGap: Math.round(window.innerHeight - rect.bottom),
        };
      }),
    )
    .toEqual(
      expect.objectContaining({
        settled: true,
        left: expect.any(Number),
        rightGap: expect.any(Number),
        top: expect.any(Number),
        bottomGap: expect.any(Number),
      }),
    );
  const shareMetrics = await shareDialog.evaluate((el) => {
    const rect = el.getBoundingClientRect();
    const body = el.querySelector('[data-slot="dialog-body"]') as HTMLElement;
    const bodyStyle = getComputedStyle(body);
    body.scrollTop = body.scrollHeight;
    return {
      left: rect.left,
      rightGap: window.innerWidth - rect.right,
      top: rect.top,
      bottomGap: window.innerHeight - rect.bottom,
      padLeft: parseFloat(bodyStyle.paddingLeft),
      padRight: parseFloat(bodyStyle.paddingRight),
      scrollHeight: body.scrollHeight,
      clientHeight: body.clientHeight,
      scrollTop: body.scrollTop,
    };
  });
  expect(shareMetrics.left).toBeGreaterThanOrEqual(15);
  expect(shareMetrics.rightGap).toBeGreaterThanOrEqual(15);
  expect(shareMetrics.top).toBeGreaterThanOrEqual(15);
  expect(shareMetrics.bottomGap).toBeGreaterThanOrEqual(15);
  expect(shareMetrics.padLeft).toBeGreaterThanOrEqual(16);
  expect(shareMetrics.padRight).toBeGreaterThanOrEqual(16);
  if (shareMetrics.scrollHeight > shareMetrics.clientHeight + 1) {
    expect(shareMetrics.scrollTop).toBeGreaterThan(0);
  }
  await page.getByTestId('ai-mcp-share-cancel').click();

  // Verify detail pane scrollport contracts cleanly and scrolls on constrained height (#5831)
  await page.setViewportSize({ width: 1024, height: 420 });
  const detailScroll = await page.getByTestId('ai-mcp-detail').evaluate((el) => {
    const before = el.scrollTop;
    el.scrollTop = el.scrollHeight;
    return {
      scrollHeight: el.scrollHeight,
      clientHeight: el.clientHeight,
      before,
      after: el.scrollTop,
    };
  });
  if (detailScroll.scrollHeight > detailScroll.clientHeight + 1) {
    expect(detailScroll.after).toBeGreaterThan(detailScroll.before);
  }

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

  await page.getByTestId('app-page-back').click();
  await expect(page.getByTestId('ai-skills-list')).toBeVisible();

  await page.setViewportSize({ width: 375, height: 812 });
  expect(
    await page.evaluate(
      () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
    ),
  ).toBeLessThanOrEqual(1);
});
