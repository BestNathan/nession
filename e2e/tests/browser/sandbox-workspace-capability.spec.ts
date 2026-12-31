// e2e/tests/browser/sandbox-workspace-capability.spec.ts
import { expect, test, type Page } from '@playwright/test';

// Local runs are forbidden: the webServer stack compiles and runs
// nession-server/agent (which operate tmux), and globalSetup executes
// `tmux kill-server` — disturbs the developer's local tmux. CI-only:
// .github/workflows/e2e.yml sets CI=true.
test.skip(!process.env.CI, 'local only — runs in CI workflow only');

/**
 * Issues #3124, #3143, #3408 and #3435: the Sandbox capability is a
 * Session-context surface with four sections and five policy entries.
 *
 * The fixture routes name what the Agent answered (`?sandbox=…`), never a
 * rendering. These assertions cover the explicit outside draft, the empty-first
 * native editors, per-implementation support, preflight invalidation, the one
 * confirmation, the inside effective projection, and the truthful no-Enter
 * states — on Web and App at the Issues' viewport pairs.
 *
 * The managed Workspace attachment itself is proven by the exact-Agent-test
 * staging Case at `e2e/acceptance/cases/3435/SC-03/`, not by this fixture.
 */

async function openWebSandbox(page: Page, query = ''): Promise<void> {
  await page.goto(`/#/fixture/workspace?capability=sandbox${query}`);
  await expect(page.getByTestId('sandbox-workspace')).toBeVisible();
}

async function openAppSandbox(page: Page, query = ''): Promise<void> {
  // The scenario is a route input read at load: navigate with it first. A
  // second hash-only `goto` does not reload the app, and the already-mounted
  // capability would keep its previous Agent answer.
  await page.goto(`/#/fixture/app${query}`);
  await page.getByTestId('app-header-workspace').click();
  await page.getByTestId('workspace-tool-sandbox').click();
  await expect(page.getByTestId('sandbox-workspace')).toBeVisible();
}

async function openSection(page: Page, section: string): Promise<void> {
  await page.getByTestId(`sandbox-section-${section}`).click();
}

async function selectTab(page: Page, tab: string): Promise<void> {
  if (tab === 'overview') {
    await openSection(page, 'overview');
    return;
  }
  await openSection(page, 'policies');
  await page.getByTestId(`sandbox-tab-${tab}`).click();
  await expect(page.getByTestId(`sandbox-tab-${tab}`)).toHaveAttribute('aria-selected', 'true');
}

test.describe('Web 1180', () => {
  test.use({ viewport: { width: 1180, height: 900 } });

  test('four sections and five policy entries switch directly without history depth (#3408 SC-01, SC-03)', async ({
    page,
  }) => {
    await openWebSandbox(page);
    const historyLength = await page.evaluate(() => window.history.length);

    for (const section of ['overview', 'images', 'workspaces', 'policies']) {
      await expect(page.getByTestId(`sandbox-section-${section}`)).toBeVisible();
    }
    // Overview owns the summary, preview and Enter actions.
    await expect(page.getByTestId('sandbox-policy-preview')).toBeVisible();
    await openSection(page, 'policies');
    await expect(page.getByTestId('sandbox-tabs')).toBeVisible();
    for (const tab of ['filesystem', 'network', 'process', 'resource', 'syscall']) {
      await expect(page.getByTestId(`sandbox-tab-${tab}`)).toBeVisible();
    }
    // Only the selected policy panel is materialized.
    await expect(page.getByTestId('sandbox-resource-add')).toHaveCount(0);
    await expect(page.getByTestId('sandbox-syscall-profile')).toHaveCount(0);

    const content: Record<string, string> = {
      filesystem: 'sandbox-fs-read',
      network: 'sandbox-network-mode',
      process: 'sandbox-namespace-pid',
      resource: 'sandbox-resource-add',
      syscall: 'sandbox-syscall-profile',
    };
    for (const tab of Object.keys(content)) {
      await selectTab(page, tab);
      await expect(page.getByTestId(content[tab])).toBeVisible();
    }

    // The Overview summary is a second direct switch, not a drill-down.
    await selectTab(page, 'overview');
    await page.getByTestId('sandbox-summary-network').click();
    await expect(page.getByTestId('sandbox-tab-network')).toHaveAttribute('aria-selected', 'true');
    await expect(page.getByTestId('sandbox-network-mode')).toBeVisible();

    // Keyboard tab semantics: arrows move within the vertical list, Home/End
    // jump to its ends, and selection never creates history.
    await selectTab(page, 'filesystem');
    await page.getByTestId('sandbox-tab-filesystem').focus();
    await page.keyboard.press('ArrowDown');
    await expect(page.getByTestId('sandbox-tab-network')).toHaveAttribute(
      'aria-selected',
      'true',
    );
    await page.keyboard.press('End');
    await expect(page.getByTestId('sandbox-tab-syscall')).toHaveAttribute('aria-selected', 'true');
    await page.keyboard.press('Home');
    await expect(page.getByTestId('sandbox-tab-filesystem')).toHaveAttribute(
      'aria-selected',
      'true',
    );
    expect(await page.evaluate(() => window.history.length)).toBe(historyLength);
  });

  test('sticky left navigation and one wide scrolling editor at 1180 (#3143 SC-02)', async ({
    page,
  }) => {
    await openWebSandbox(page);
    await selectTab(page, 'resource');
    for (let index = 0; index < 8; index += 1) {
      await page.getByTestId('sandbox-resource-add').click();
    }
    await expect(page.getByTestId('sandbox-resource-row-7')).toBeVisible();

    const content = page.getByTestId('sandbox-tab-content');
    const scrollable = await content.evaluate(
      (element) => element.scrollHeight > element.clientHeight,
    );
    expect(scrollable).toBe(true);

    const tabsBefore = await page.getByTestId('sandbox-tabs').boundingBox();
    const contentBox = await content.boundingBox();
    expect(tabsBefore).not.toBeNull();
    expect(contentBox).not.toBeNull();
    expect(tabsBefore!.x + tabsBefore!.width).toBeLessThanOrEqual(contentBox!.x + 1);
    expect(contentBox!.x + contentBox!.width).toBeLessThanOrEqual(1180);

    await content.evaluate((element) => {
      element.scrollTop = element.scrollHeight;
    });
    const tabsAfter = await page.getByTestId('sandbox-tabs').boundingBox();
    expect(tabsAfter).not.toBeNull();
    expect(Math.abs(tabsAfter!.y - tabsBefore!.y)).toBeLessThan(1);

    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth - window.innerWidth,
    );
    expect(overflow).toBeLessThanOrEqual(1);
    const paddingBottom = await content.evaluate(
      (element) => getComputedStyle(element).paddingBottom,
    );
    expect(parseFloat(paddingBottom)).toBeGreaterThan(0);
  });

  test('draft and fresh preflight survive tab switches; edits invalidate (#3143 SC-05)', async ({
    page,
  }) => {
    await openWebSandbox(page);
    await selectTab(page, 'resource');
    await page.getByTestId('sandbox-resource-add').click();
    await page.getByTestId('sandbox-resource-key-0').fill('cpu.max');
    await page.getByTestId('sandbox-resource-value-0').fill('200000 100000');

    await selectTab(page, 'overview');
    await page.getByTestId('sandbox-preflight').click();
    await expect(page.getByTestId('sandbox-preflight-ok')).toBeVisible();
    await expect(page.getByTestId('sandbox-enter')).toBeEnabled();
    await expect(page.getByTestId('sandbox-policy-preview')).toContainText('cpu.max');

    // Merely switching peer tabs preserves the draft and the validation.
    await selectTab(page, 'filesystem');
    await selectTab(page, 'syscall');
    await selectTab(page, 'overview');
    await expect(page.getByTestId('sandbox-preflight-ok')).toBeVisible();
    await expect(page.getByTestId('sandbox-enter')).toBeEnabled();

    // An actual edit invalidates it.
    await selectTab(page, 'resource');
    await page.getByTestId('sandbox-resource-value-0').fill('200000 1000000');
    await selectTab(page, 'overview');
    await expect(page.getByTestId('sandbox-preflight-ok')).toHaveCount(0);
    await expect(page.getByTestId('sandbox-enter')).toBeDisabled();

    // Confirm and Enter use the exact assembled payload.
    await selectTab(page, 'resource');
    await page.getByTestId('sandbox-resource-value-0').fill('200000 100000');
    await selectTab(page, 'overview');
    await page.getByTestId('sandbox-preflight').click();
    await expect(page.getByTestId('sandbox-enter')).toBeEnabled();
    await page.getByTestId('sandbox-enter').click();
    await expect(page.getByTestId('sandbox-confirm')).toBeVisible();
    await page.getByTestId('sandbox-confirm-enter').click();
    await expect(page.getByTestId('sandbox-inside')).toBeVisible();
    await selectTab(page, 'resource');
    await expect(page.getByTestId('sandbox-effective-resource-cpu.weight')).toContainText('100');
    await selectTab(page, 'overview');
    await expect(page.getByTestId('sandbox-scope-note')).toContainText(
      'future Panes or Windows are not inside this Sandbox',
    );
  });

  test('every registered implementation reports its measured status in its tab (#3161 SC-04)', async ({
    page,
  }) => {
    await openWebSandbox(page);

    await selectTab(page, 'filesystem');
    await expect(page.getByTestId('sandbox-implementation-status-filesystem.access')).toHaveText(
      'available',
    );
    await expect(
      page.getByTestId('sandbox-implementation-status-filesystem.composition'),
    ).toHaveText('available');
    await expect(page.getByTestId('sandbox-fs-read')).toBeEnabled();

    await selectTab(page, 'network');
    await expect(page.getByTestId('sandbox-implementation-status-network')).toHaveText(
      'available',
    );
    await expect(page.getByTestId('sandbox-network-mode')).toBeEnabled();

    await selectTab(page, 'process');
    await expect(
      page.getByTestId('sandbox-implementation-status-process.linux_namespaces'),
    ).toHaveText('available');
    await expect(page.getByTestId('sandbox-namespace-pid')).not.toHaveAttribute(
      'aria-disabled',
      'true',
    );

    await selectTab(page, 'resource');
    await expect(page.getByTestId('sandbox-implementation-status-resource.cgroup_v2')).toHaveText(
      'available',
    );
    await expect(page.getByTestId('sandbox-resource-add')).toBeEnabled();

    await selectTab(page, 'syscall');
    await expect(page.getByTestId('sandbox-implementation-status-syscall.seccomp')).toHaveText(
      'available',
    );
    await expect(page.getByTestId('sandbox-syscall-profile')).toBeEnabled();
  });

  test('Filesystem declares RootFS, mounts and a Workspace with a live Preview (#3405, #3408 SC-02)', async ({
    page,
  }) => {
    await openWebSandbox(page);
    await selectTab(page, 'filesystem');
    await expect(page.getByTestId('sandbox-filesystem-preview')).toBeVisible();
    await expect(page.getByTestId('sandbox-filesystem-preview-rootfs')).toContainText(
      'Local host root',
    );

    await page.getByTestId('sandbox-rootfs-image').click();
    await page.getByTestId('sandbox-image-row').first().click();
    await page.getByTestId('sandbox-image-select-submit').click();
    await expect(page.getByTestId('sandbox-rootfs-selected')).toBeVisible();
    await expect(page.getByTestId('sandbox-rootfs-cache')).toContainText('Verified');

    await page.getByTestId('sandbox-mount-add').click();
    const dialog = page.getByTestId('sandbox-image-select-dialog');
    await expect(dialog).toHaveAttribute('data-size', 'xl');
    const dialogMetrics = await dialog.evaluate((el) => {
      const rect = el.getBoundingClientRect();
      const body = el.querySelector('[data-slot="dialog-body"]') as HTMLElement;
      const bodyStyle = getComputedStyle(body);
      return {
        left: rect.left,
        rightGap: window.innerWidth - rect.right,
        padLeft: parseFloat(bodyStyle.paddingLeft),
        padRight: parseFloat(bodyStyle.paddingRight),
      };
    });
    expect(dialogMetrics.left).toBeGreaterThanOrEqual(15);
    expect(dialogMetrics.rightGap).toBeGreaterThanOrEqual(15);
    expect(dialogMetrics.padLeft).toBeGreaterThanOrEqual(16);
    expect(dialogMetrics.padRight).toBeGreaterThanOrEqual(16);
    await dialog.getByTestId('sandbox-image-row').first().click();
    await dialog.getByTestId('sandbox-mount-target').fill('/opt/rust');
    await dialog.getByTestId('sandbox-image-select-submit').click();
    await expect(page.getByTestId('sandbox-mount-row')).toHaveCount(1);
    await expect(page.getByTestId('sandbox-mount-target-0')).toHaveValue('/opt/rust');
    await expect(page.getByTestId('sandbox-filesystem-preview-mount-0')).toContainText(
      '/opt/rust',
    );
    await expect(page.getByTestId('sandbox-filesystem-preview-mount-0')).toContainText(
      'read-only',
    );

    await page.getByTestId('sandbox-workspace-auto').click();
    await expect(page.getByTestId('sandbox-filesystem-preview-workspace')).toContainText(
      'Auto by Session name',
    );

    await page.getByTestId('sandbox-section-overview').click();
    await page.getByTestId('sandbox-preflight').click();
    await expect(page.getByTestId('sandbox-preflight-ok')).toBeVisible();
    await expect(page.getByTestId('sandbox-enter')).toBeEnabled();
  });

  test('Workspaces lists, creates and refuses to delete a leased Workspace (#3407, #3408 SC-02)', async ({
    page,
  }) => {
    await openWebSandbox(page);
    await openSection(page, 'workspaces');
    await expect(page.getByTestId('sandbox-workspaces')).toBeVisible();
    await expect(page.getByTestId('sandbox-workspace-row')).toHaveCount(3);

    // Selecting a row expands its observed detail in place (#3797 SC-01).
    const available = page
      .getByTestId('sandbox-workspace-row')
      .filter({ hasText: 'fixture-workspace' });
    await available.getByTestId('sandbox-workspace-row-select').click();
    const detail = page.getByTestId('sandbox-workspace-detail');
    await expect(detail).toContainText('Agent-managed');
    await expect(detail.getByTestId('sandbox-workspace-detail-bytes')).toContainText('bytes');
    await expect(detail.getByTestId('sandbox-workspace-detail-lowers')).toContainText(
      'sha256:',
    );

    // A Project Existing Location is user-owned and has no delete action.
    const location = page
      .getByTestId('sandbox-workspace-row')
      .filter({ hasText: 'user-owned' });
    await expect(location.getByTestId('sandbox-workspace-no-delete')).toBeVisible();
    await expect(location.getByTestId('sandbox-workspace-delete')).toHaveCount(0);

    await page.getByTestId('sandbox-workspaces-create-name').fill('demo');
    await page.getByTestId('sandbox-workspaces-create').click();
    await expect(page.getByTestId('sandbox-workspace-row')).toHaveCount(4);

    // Delete is refused before the Agent is asked while the Workspace is leased.
    const leased = page
      .getByTestId('sandbox-workspace-row')
      .filter({ hasText: 'fixture-session-auto' });
    await expect(leased.getByTestId('sandbox-workspace-delete')).toBeDisabled();
    await expect(page.getByTestId('sandbox-workspace-delete-confirm')).toHaveCount(0);
    await expect(page.getByTestId('sandbox-workspace-row')).toHaveCount(4);
  });

  test('Distribution separates an active transfer from verified bytes (#3412, #3408 SC-02)', async ({
    page,
  }) => {
    await openWebSandbox(page, '&sandbox=agent-cache-downloading');
    await openSection(page, 'images');
    await page.getByTestId('images-section-distribution').click();
    await expect(page.getByTestId('sandbox-distribution')).toBeVisible();

    const first = page.getByTestId('sandbox-distribution-row').first();
    await expect(first.getByTestId('sandbox-distribution-phase')).toHaveText('Downloading');
    await expect(first.getByTestId('sandbox-distribution-transfer')).toHaveText(
      '1.0 MiB / 4.0 MiB',
    );
    await expect(first.getByTestId('sandbox-distribution-active')).toBeVisible();

    const second = page.getByTestId('sandbox-distribution-row').nth(1);
    await expect(second.getByTestId('sandbox-distribution-phase')).toHaveText('Verified');
    await expect(second.getByTestId('sandbox-distribution-active')).toHaveCount(0);
  });

  test('Distribution never calls a resumable partial active or mount-ready (#3412)', async ({
    page,
  }) => {
    await openWebSandbox(page, '&sandbox=agent-cache-resumable');
    await openSection(page, 'images');
    await page.getByTestId('images-section-distribution').click();
    const first = page.getByTestId('sandbox-distribution-row').first();
    await expect(first.getByTestId('sandbox-distribution-phase')).toHaveText(
      'Resumable partial',
    );
    await expect(first.getByTestId('sandbox-distribution-active')).toHaveCount(0);
    await expect(first.getByTestId('sandbox-distribution-detail')).toContainText('partial');
  });

  test('macOS disables Linux-native implementations per tab (#3161 SC-04)', async ({ page }) => {
    await openWebSandbox(page, '&sandbox=macos');

    await selectTab(page, 'filesystem');
    await expect(page.getByTestId('sandbox-implementation-status-filesystem.access')).toHaveText(
      'unavailable',
    );
    await expect(page.getByTestId('sandbox-fs-read-add')).toBeDisabled();
    await expect(page.getByTestId('sandbox-fs-write-add')).toBeDisabled();
    await expect(page.getByTestId('sandbox-fs-read-disabled')).toBeVisible();

    await selectTab(page, 'network');
    await expect(page.getByTestId('sandbox-implementation-status-network')).toHaveText(
      'available',
    );
    await page.getByTestId('sandbox-network-mode').click();
    await expect(page.getByTestId('sandbox-network-mode-deny')).not.toHaveAttribute(
      'aria-disabled',
      'true',
    );
    await expect(page.getByTestId('sandbox-network-mode-restricted')).toHaveAttribute(
      'aria-disabled',
      'true',
    );
    await page.keyboard.press('Escape');

    await selectTab(page, 'process');
    await expect(
      page.getByTestId('sandbox-implementation-status-process.linux_namespaces'),
    ).toHaveText('unavailable');
    await expect(page.getByTestId('sandbox-namespace-pid')).toHaveAttribute(
      'aria-disabled',
      'true',
    );

    await selectTab(page, 'resource');
    await expect(page.getByTestId('sandbox-implementation-status-resource.cgroup_v2')).toHaveText(
      'unavailable',
    );
    await expect(page.getByTestId('sandbox-resource-add')).toBeDisabled();

    await selectTab(page, 'syscall');
    await expect(page.getByTestId('sandbox-implementation-status-syscall.seccomp')).toHaveText(
      'unavailable',
    );
    await expect(page.getByTestId('sandbox-syscall-profile')).toBeDisabled();
  });

  test('a measured missing CPU delegation disables the field and blocks the draft (#3124 SC-02)', async ({
    page,
  }) => {
    await openWebSandbox(page, '&sandbox=limited');
    await selectTab(page, 'resource');

    await expect(page.getByTestId('sandbox-implementation-status-resource.cgroup_v2')).toHaveText(
      'available',
    );
    const cpuOption = page.locator('#sandbox-resource-key-options option[value="cpu.max"]');
    await expect(cpuOption).toHaveCount(1);
    await expect(cpuOption).toContainText('unavailable');

    await page.getByTestId('sandbox-resource-add').click();
    await page.getByTestId('sandbox-resource-key-0').fill('cpu.max');
    await expect(page.getByTestId('sandbox-resource-value-0')).toBeDisabled();
    await expect(page.getByTestId('sandbox-resource-value-unavailable-0')).toContainText(
      'not delegated',
    );
    await selectTab(page, 'overview');
    await page.getByTestId('sandbox-preflight').click();
    await expect(page.getByTestId('sandbox-preflight-errors')).toContainText('not installable');
    await expect(page.getByTestId('sandbox-enter')).toBeDisabled();
  });

  test('native cgroup files are discovered, raw text passes through and lifecycle keys fail (#3141 SC-04)', async ({
    page,
  }) => {
    await openWebSandbox(page);
    await selectTab(page, 'resource');

    // Discovery, not the retired four-key allowlist.
    for (const key of ['cpu.weight', 'memory.high', 'io.max']) {
      await expect(
        page.locator(`#sandbox-resource-key-options option[value="${key}"]`),
      ).toHaveCount(1);
    }

    await page.getByTestId('sandbox-resource-add').click();
    await page.getByTestId('sandbox-resource-key-0').fill('cpu.weight');
    await page.getByTestId('sandbox-resource-value-0').fill('100');
    await page.getByTestId('sandbox-resource-add').click();
    await page.getByTestId('sandbox-resource-key-1').fill('cpu.max');
    await page.getByTestId('sandbox-resource-value-1').fill('200000 100000');
    await page.getByTestId('sandbox-resource-add').click();
    await page.getByTestId('sandbox-resource-key-2').fill('cgroup.procs');
    await page.getByTestId('sandbox-resource-value-2').fill('4242');

    await selectTab(page, 'overview');
    await page.getByTestId('sandbox-preflight').click();
    await expect(page.getByTestId('sandbox-preflight-errors')).toContainText('lifecycle');
    await expect(page.getByTestId('sandbox-enter')).toBeDisabled();

    await selectTab(page, 'resource');
    await page.getByTestId('sandbox-resource-remove-2').click();
    await selectTab(page, 'overview');
    await page.getByTestId('sandbox-preflight').click();
    await expect(page.getByTestId('sandbox-preflight-ok')).toBeVisible();
    await page.getByTestId('sandbox-enter').click();
    await page.getByTestId('sandbox-confirm-enter').click();
    await expect(page.getByTestId('sandbox-inside')).toBeVisible();
    await selectTab(page, 'resource');
    await expect(page.getByTestId('sandbox-effective-resource-cpu.weight')).toContainText('100');
    await expect(page.getByTestId('sandbox-effective-resource-memory.high')).toBeVisible();
  });

  test('a kernel-native value failure leaves the Native Pane intact (#3141 SC-04)', async ({
    page,
  }) => {
    await openWebSandbox(page, '&sandbox=enter-fail');
    await selectTab(page, 'resource');
    await page.getByTestId('sandbox-resource-add').click();
    await page.getByTestId('sandbox-resource-key-0').fill('cpu.weight');
    await page.getByTestId('sandbox-resource-value-0').fill('100');
    await selectTab(page, 'overview');
    await page.getByTestId('sandbox-preflight').click();
    await expect(page.getByTestId('sandbox-preflight-ok')).toBeVisible();
    await page.getByTestId('sandbox-enter').click();
    await page.getByTestId('sandbox-confirm-enter').click();
    await expect(page.getByTestId('sandbox-enter-error')).toContainText('os error 22');
    await page.getByTestId('sandbox-cancel-confirm').click();
    await expect(page.getByTestId('sandbox-composer')).toBeVisible();
    await expect(page.getByTestId('sandbox-inside')).toHaveCount(0);
  });

  test('inside keeps the same read-only tabs and the EROFS evidence (#3143 SC-04, SC-06)', async ({
    page,
  }) => {
    await openWebSandbox(page, '&sandbox=inside-erofs');
    await expect(page.getByTestId('sandbox-inside')).toBeVisible();
    await expect(page.getByTestId('sandbox-scope-note')).toContainText(
      'future Panes or Windows are not inside this Sandbox',
    );
    await openSection(page, 'policies');
    await expect(page.getByTestId('sandbox-tabs')).toBeVisible();

    await selectTab(page, 'filesystem');
    await expect(page.getByTestId('sandbox-effective-erofs')).toBeVisible();
    await expect(page.getByTestId('sandbox-fs-read')).toHaveCount(0);
    await expect(page.getByTestId('sandbox-fs-write')).toHaveCount(0);

    await selectTab(page, 'network');
    await expect(page.getByTestId('sandbox-effective-network-mode')).toHaveText('deny');

    await selectTab(page, 'process');
    await expect(page.getByTestId('sandbox-effective-namespaces')).toContainText('pid');

    await selectTab(page, 'resource');
    await expect(page.getByTestId('sandbox-effective-resource-cpu.weight')).toBeVisible();
    await expect(page.getByTestId('sandbox-effective-resource-memory.high')).toBeVisible();
    await expect(page.getByTestId('sandbox-resource-add')).toHaveCount(0);

    await selectTab(page, 'syscall');
    await expect(page.getByTestId('sandbox-effective-syscall-seccomp.profile')).toBeVisible();
    await expect(page.getByTestId('sandbox-syscall-profile')).toHaveCount(0);
  });

  test('unknown/unsupported/offline never claim protection or offer Enter (#3124 SC-05)', async ({
    page,
  }) => {
    await openWebSandbox(page, '&sandbox=unknown');
    await expect(page.getByTestId('sandbox-unavailable')).toBeVisible();
    await expect(page.getByTestId('sandbox-status')).toHaveText('unknown');
    await expect(page.getByTestId('sandbox-enter')).toHaveCount(0);
    await expect(page.getByTestId('sandbox-tabs')).toHaveCount(0);

    await openWebSandbox(page, '&sandbox=unsupported');
    await expect(page.getByTestId('sandbox-unavailable')).toBeVisible();
    await expect(page.getByTestId('sandbox-enter')).toHaveCount(0);

    await openWebSandbox(page, '&sandbox=offline');
    await expect(page.getByTestId('sandbox-context-error')).toBeVisible();
    await expect(page.getByTestId('sandbox-retry')).toBeVisible();
    await expect(page.getByTestId('sandbox-inside')).toHaveCount(0);
  });

  test('return to Native keeps the sandbox pane reachable (#3124 SC-04)', async ({ page }) => {
    await openWebSandbox(page, '&sandbox=inside');
    await expect(page.getByTestId('sandbox-inside')).toBeVisible();
    await page.getByTestId('sandbox-return-native').click();
    await expect(page.getByTestId('sandbox-composer')).toBeVisible();
    await expect(page.getByTestId('sandbox-existing-panes')).toBeVisible();
    await page.getByTestId('sandbox-focus-existing-%2').click();
    await expect(page.getByTestId('sandbox-inside')).toBeVisible();
  });

  test('Web Sandbox Overview, Images and Workspaces scroll via WorkspaceBoundedScrollport (#5831)', async ({ page }) => {
    await page.setViewportSize({ width: 1180, height: 500 });
    await openWebSandbox(page);
    const overviewScroll = page.getByTestId('sandbox-web-scroll');
    await expect(overviewScroll).toHaveAttribute('data-workspace-scrollport', 'bounded');
    const overviewMetrics = await overviewScroll.evaluate((el) => {
      el.scrollTop = el.scrollHeight;
      return {
        scrollHeight: el.scrollHeight,
        clientHeight: el.clientHeight,
        scrollTop: el.scrollTop,
      };
    });
    if (overviewMetrics.scrollHeight > overviewMetrics.clientHeight + 1) {
      expect(overviewMetrics.scrollTop).toBeGreaterThan(0);
    }

    await openSection(page, 'images');
    const imagesScroll = page.getByTestId('sandbox-images');
    await expect(imagesScroll).toHaveAttribute('data-workspace-scrollport', 'bounded');
    const imagesMetrics = await imagesScroll.evaluate((el) => {
      el.scrollTop = el.scrollHeight;
      return {
        scrollHeight: el.scrollHeight,
        clientHeight: el.clientHeight,
        scrollTop: el.scrollTop,
      };
    });
    if (imagesMetrics.scrollHeight > imagesMetrics.clientHeight + 1) {
      expect(imagesMetrics.scrollTop).toBeGreaterThan(0);
    }

    await openSection(page, 'workspaces');
    const workspacesScroll = page.getByTestId('sandbox-web-scroll');
    await expect(workspacesScroll).toHaveAttribute('data-workspace-scrollport', 'bounded');
    await expect(page.getByTestId('sandbox-workspaces')).toBeVisible();
  });
});

test.describe('Web 1024', () => {
  test.use({ viewport: { width: 1024, height: 768 } });

  test('tabs and the scrolling editor stay inside the pane (#3143 SC-02)', async ({ page }) => {
    await openWebSandbox(page);
    await selectTab(page, 'resource');
    await page.getByTestId('sandbox-resource-add').click();
    await expect(page.getByTestId('sandbox-resource-row-0')).toBeVisible();

    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth - window.innerWidth,
    );
    expect(overflow).toBeLessThanOrEqual(1);
    const input = await page.getByTestId('sandbox-resource-key-0').boundingBox();
    expect(input).not.toBeNull();
    expect(input!.x + input!.width).toBeLessThanOrEqual(1024);

    const tabs = await page.getByTestId('sandbox-tabs').boundingBox();
    const content = await page.getByTestId('sandbox-tab-content').boundingBox();
    expect(tabs).not.toBeNull();
    expect(content).not.toBeNull();
    expect(tabs!.x + tabs!.width).toBeLessThanOrEqual(content!.x + 1);
  });
});

test.describe('App 390', () => {
  test.use({ viewport: { width: 390, height: 844 } });

  test('horizontal peer tabs, one host Back and no depth per switch (#3143 SC-03)', async ({
    page,
  }) => {
    await openAppSandbox(page);
    const historyLength = await page.evaluate(() => window.history.length);
    await expect(page.getByTestId('app-page-back')).toHaveCount(1);
    await expect(page.getByTestId('app-page-back')).toHaveAccessibleName('Back to terminal');

    await openSection(page, 'policies');
    const tablist = page.getByTestId('sandbox-tabs');
    await expect(tablist).toHaveAttribute('data-orientation', 'horizontal');
    const filesystem = await page.getByTestId('sandbox-tab-filesystem').boundingBox();
    expect(filesystem).not.toBeNull();
    expect(filesystem!.height).toBeGreaterThanOrEqual(44);

    const content: Record<string, string> = {
      filesystem: 'sandbox-fs-read',
      network: 'sandbox-network-mode',
      process: 'sandbox-namespace-pid',
      resource: 'sandbox-resource-add',
      syscall: 'sandbox-syscall-profile',
    };
    for (const tab of Object.keys(content)) {
      await selectTab(page, tab);
      await expect(page.getByTestId(content[tab])).toBeVisible();
      await expect(page.getByTestId('app-page-back')).toHaveCount(1);
      await expect(page.getByTestId('app-page-back')).toHaveAccessibleName('Back to terminal');
    }

    // Keyboard arrows move along the horizontal strip.
    await selectTab(page, 'filesystem');
    await page.getByTestId('sandbox-tab-filesystem').focus();
    await page.keyboard.press('ArrowRight');
    await expect(page.getByTestId('sandbox-tab-network')).toHaveAttribute(
      'aria-selected',
      'true',
    );
    expect(await page.evaluate(() => window.history.length)).toBe(historyLength);

    // Confirmation is the only pushed depth; its Back restores the tab.
    await selectTab(page, 'overview');
    await page.getByTestId('sandbox-preflight').click();
    await expect(page.getByTestId('sandbox-preflight-ok')).toBeVisible();
    await page.getByTestId('sandbox-enter').click();
    await expect(page.getByTestId('sandbox-confirm')).toBeVisible();
    await expect(page.getByTestId('app-page-header')).toContainText('Enter Sandbox');
    await expect(page.getByTestId('app-page-back')).toHaveAccessibleName('Back to Sandbox');
    await page.getByTestId('app-page-back').click();
    await expect(page.getByTestId('sandbox-composer')).toBeVisible();
    await expect(page.getByTestId('sandbox-section-overview')).toHaveAttribute(
      'aria-current',
      'page',
    );
  });

  test('the tab strip stays above the single vertical scroller (#3143 SC-03)', async ({ page }) => {
    await openAppSandbox(page);
    await selectTab(page, 'resource');
    for (let index = 0; index < 8; index += 1) {
      await page.getByTestId('sandbox-resource-add').click();
    }
    await expect(page.getByTestId('sandbox-resource-row-7')).toBeVisible();

    // #4115: the App host owns the page scrollport; `sandbox-app-scroll` is
    // the capability's content wrapper, not a second scroll owner. The sticky
    // tab strip is pinned to the element that actually scrolls.
    const scroller = page.getByTestId('app-workspace-scrollport');
    await scroller.evaluate((element) => {
      element.scrollTop = 400;
    });
    const scatterBox = await scroller.boundingBox();
    const tabsBox = await page.getByTestId('sandbox-tabs').boundingBox();
    expect(scatterBox).not.toBeNull();
    expect(tabsBox).not.toBeNull();
    expect(tabsBox!.y).toBeGreaterThanOrEqual(scatterBox!.y - 1);
    expect(tabsBox!.y - scatterBox!.y).toBeLessThan(16);

    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth - window.innerWidth,
    );
    expect(overflow).toBeLessThanOrEqual(1);
    await expect(page.getByTestId('sandbox-app-scroll')).toBeVisible();
  });

  test('KV rows fit the phone pane (#3143 SC-03, #3124 SC-06)', async ({ page }) => {
    await openAppSandbox(page);
    await selectTab(page, 'resource');
    await page.getByTestId('sandbox-resource-add').click();
    await expect(page.getByTestId('sandbox-resource-row-0')).toBeVisible();
    const keyBox = await page.getByTestId('sandbox-resource-key-0').boundingBox();
    expect(keyBox).not.toBeNull();
    expect(keyBox!.x).toBeGreaterThanOrEqual(0);
    expect(keyBox!.x + keyBox!.width).toBeLessThanOrEqual(390);

    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth - window.innerWidth,
    );
    expect(overflow).toBeLessThanOrEqual(1);
    await expect(page.getByTestId('sandbox-app-scroll')).toBeVisible();
  });
});

test.describe('App 375', () => {
  test.use({ viewport: { width: 375, height: 812 } });

  test('inside tabs stay read-only without horizontal overflow (#3143 SC-06)', async ({
    page,
  }) => {
    await openAppSandbox(page, '?sandbox=inside');
    await expect(page.getByTestId('sandbox-inside')).toBeVisible();
    await expect(page.getByTestId('sandbox-scope-note')).toBeVisible();
    await selectTab(page, 'resource');
    await expect(page.getByTestId('sandbox-effective-resource-cpu.weight')).toBeVisible();
    await expect(page.getByTestId('sandbox-resource-add')).toHaveCount(0);
    await selectTab(page, 'syscall');
    await expect(page.getByTestId('sandbox-effective-syscall-seccomp.profile')).toBeVisible();
    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth - window.innerWidth,
    );
    expect(overflow).toBeLessThanOrEqual(1);
  });
});
