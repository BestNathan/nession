import { expect, test, type Page } from '@playwright/test';
import { bottomGap } from '../../helpers/conversationAcceptance';

interface FixtureCounts {
  enter: number;
  exit: number;
  submit: number;
  cancel: number;
  permissionRespond: number;
  receipt: number;
  messages: number;
  changes: number;
}

interface FixtureHandle {
  emitStreamDelta: (sessionName: string, textDelta: string) => void;
  emitRunningTool: (sessionName: string, callRef: string, name: string, command: string) => void;
  emitTurnSettled: (sessionName: string) => void;
  emitPermission: (
    sessionName: string,
    actionDescription?: string,
    options?: {
      permissionRef?: string;
      actionKind?: string;
      parameters?: { key: string; value_preview: string; value_kind: string; truncated: boolean; redacted: boolean }[];
      readOnlyFallback?: boolean;
      nativeDetailSummary?: string;
      controlTransport?: string;
      syncAttention?: boolean;
      emitPairedRuntimeWait?: boolean;
    },
  ) => void;
  setWaitingStartupPrompt: (sessionName: string, reason?: 'startup_prompt' | 'auth') => void;
  revokeControl: (sessionName: string, reason?: string) => void;
  setOffline: (offline: boolean) => void;
  expireCursor: (sessionName: string) => void;
  failNextSubmitIndeterminate: (sessionName: string, acceptedOnLookup?: boolean) => void;
  failNextPermissionIndeterminate: (sessionName: string, resolvedOnLookup?: boolean) => void;
  getCallCounts: () => FixtureCounts;
}

interface FixtureWindow extends Window {
  fixtureCodingAgent?: FixtureHandle;
}

async function getCounts(page: Page): Promise<FixtureCounts> {
  return page.evaluate(() => {
    const ctl = (window as FixtureWindow).fixtureCodingAgent;
    if (!ctl) {
      throw new Error('window.fixtureCodingAgent not installed');
    }
    return ctl.getCallCounts();
  });
}

async function assertNoHorizontalOverflow(page: Page) {
  const overflow = await page.evaluate(() => ({
    scrollWidth: document.documentElement.scrollWidth,
    innerWidth: window.innerWidth,
  }));
  expect(overflow.scrollWidth, `overflow: ${JSON.stringify(overflow)}`).toBeLessThanOrEqual(
    overflow.innerWidth + 1,
  );
}

test.describe('Native Coding Agent Workspace UI (#5711)', () => {
  test('SC-01: Claude, Codex, AGY share renderer and Terminal round-trip retains identity with zero auto-enter', async ({
    page,
  }) => {
    await page.setViewportSize({ width: 1180, height: 844 });
    await page.goto('/#/fixture?codingAgent=native&surface=workspace');

    const workspace = page.getByTestId('coding-agent-workspace');
    await expect(workspace).toBeVisible();
    await expect(page.getByTestId('conversation-transcript-scroll')).toBeVisible();
    await expect(page.getByTestId('coding-agent-identity-meta')).toContainText('claude-7f2');
    await expect(page.getByText(/PRIVATE_REASONING_NEVER_SHOWN/)).toHaveCount(0);

    // Terminal <-> Native round-trip retains identity with zero enter calls.
    await page.getByRole('button', { name: /Terminal/i }).first().click();
    await expect(workspace).toBeHidden();
    await page.getByRole('button', { name: /Workspace/i }).first().click();
    await expect(workspace).toBeVisible();
    await expect(page.getByTestId('coding-agent-identity-meta')).toContainText('claude-7f2');

    // Switch to Codex Session via sidebar.
    await page.getByText('codex-tests').first().click();
    await expect(page.getByTestId('coding-agent-identity-meta')).toContainText('thread-c18');
    await expect(page.getByTestId('coding-agent-identity-strip')).toContainText('Codex');

    // Switch to AGY Session via sidebar.
    await page.getByText('agy-protocol').first().click();
    await expect(page.getByTestId('coding-agent-identity-meta')).toContainText('agy-a32');
    await expect(page.getByTestId('coding-agent-identity-strip')).toContainText('Antigravity CLI');

    const counts = await getCounts(page);
    expect(counts.enter).toBe(0);
    await assertNoHorizontalOverflow(page);
  });

  test('SC-02: in-place streaming updates, tool disclosure, reader scroll override and older prepend', async ({
    page,
  }) => {
    await page.setViewportSize({ width: 1180, height: 844 });
    await page.goto('/#/fixture?codingAgent=native&surface=workspace');

    const transcript = page.getByTestId('conversation-transcript-scroll');
    await expect(transcript).toBeVisible();

    // Expand collapsed turn process (settled turns fold work by default), then ToolGroup and ToolActivity.
    const processToggle = page.getByTestId('conversation-turn-process').first();
    await expect(processToggle).toBeVisible();
    if ((await processToggle.getAttribute('aria-expanded')) === 'false') {
      await processToggle.click();
    }
    const toolGroup = page.getByTestId('conversation-tool-group').first();
    await expect(toolGroup).toBeVisible();
    const groupSummary = toolGroup.locator(':scope > summary');
    await groupSummary.click();
    const tool = toolGroup.getByTestId('conversation-tool').first();
    await tool.locator('summary').click();
    await expect(tool).toContainText('crates/nession-coding-agent/src/unified.rs');

    // Submit a prompt and stream deltas in place while preserving DOM identity.
    await page.getByTestId('coding-agent-composer-input').fill('Verify streaming anchor');
    await page.getByTestId('coding-agent-send-button').click();

    await expect(page.getByTestId('conversation-assistant-body').last()).toContainText('Working on it');
    const streamEl = page.getByTestId('conversation-assistant-body').last();
    await streamEl.evaluate((el) => {
      el.dataset.streamIdentity = 'stable-stream-node';
    });

    // Running tool stays running/unknown, never fabricated as success.
    await page.evaluate(() => {
      const ctl = (window as FixtureWindow).fixtureCodingAgent;
      ctl?.emitRunningTool('claude-refactor', 'live-tool-99', 'Bash', 'cargo test');
      ctl?.emitStreamDelta('claude-refactor', 'chunk-one ');
    });
    await expect(streamEl).toContainText('chunk-one', { timeout: 5000 });
    expect(await streamEl.evaluate((el) => el.dataset.streamIdentity)).toBe('stable-stream-node');
    const liveTool = page.locator('[data-testid="conversation-tool"]').filter({ hasText: 'cargo test' }).first();
    await expect(liveTool).not.toHaveAttribute('data-status', 'success');

    // Scroll up via real wheel gesture to override tail-follow, waiting for the
    // compositor scroll to settle before recording the reader's anchor position.
    await transcript.hover();
    await page.mouse.wheel(0, -400);
    await expect.poll(() => bottomGap(transcript), { timeout: 5000 }).toBeGreaterThan(150);
    const readerScrollTop = await transcript.evaluate(
      (el) =>
        new Promise<number>((resolve) => {
          let last = el.scrollTop;
          let stable = 0;
          const step = () => {
            if (el.scrollTop === last) {
              stable += 1;
              if (stable >= 3) {
                resolve(el.scrollTop);
                return;
              }
            } else {
              last = el.scrollTop;
              stable = 0;
            }
            requestAnimationFrame(step);
          };
          requestAnimationFrame(step);
        }),
    );

    await page.evaluate(() => {
      const ctl = (window as FixtureWindow).fixtureCodingAgent;
      ctl?.emitStreamDelta('claude-refactor', 'chunk-two-after-scroll');
      ctl?.emitTurnSettled('claude-refactor');
    });
    await expect(streamEl).toContainText('chunk-two-after-scroll', { timeout: 5000 });
    const afterStreamTop = await transcript.evaluate((el) => el.scrollTop);
    expect(Math.abs(afterStreamTop - readerScrollTop)).toBeLessThan(8);
    expect(await bottomGap(transcript)).toBeGreaterThan(150);

    // Load older history by scrolling to top and verify prepended rows appear.
    await transcript.evaluate((el) => {
      el.scrollTop = 0;
      el.dispatchEvent(new Event('scroll'));
    });
    await transcript.hover();
    await page.mouse.wheel(0, -300);
    await expect(page.getByText('Earlier history record 1 for Claude Code.')).toBeVisible({
      timeout: 5000,
    });
  });

  test('SC-03: permission allow/deny gating, observe-only reason, and Terminal return', async ({
    page,
  }) => {
    await page.setViewportSize({ width: 1024, height: 844 });
    await page.goto('/#/fixture?codingAgent=native&surface=workspace');
    await expect(page.getByTestId('coding-agent-workspace')).toBeVisible();

    // Dynamic capabilities popover shows attachments unsupported.
    await page.getByTestId('coding-agent-capabilities-trigger').click();
    await expect(page.getByTestId('coding-agent-capabilities-list')).toContainText('Blocked');
    await page.keyboard.press('Escape');

    // Emit first permission and approve once.
    await page.evaluate(() => {
      (window as FixtureWindow).fixtureCodingAgent?.emitPermission(
        'claude-refactor',
        'Run cargo check',
      );
    });
    const allowCard = page.getByTestId('native-permission-card').first();
    await expect(allowCard).toBeVisible({ timeout: 5000 });
    await expect(allowCard).toContainText('Run cargo check');

    await allowCard.getByTestId('native-permission-choice-allow_once').click();
    await expect(allowCard.getByTestId('native-permission-status')).toContainText('Resolved: Allow once');
    await expect(allowCard.getByTestId('native-permission-actions')).toHaveCount(0);

    // Emit second permission and deny it.
    await page.evaluate(() => {
      (window as FixtureWindow).fixtureCodingAgent?.emitPermission(
        'claude-refactor',
        'Delete temporary cache',
      );
    });
    const pendingDenyCard = page.locator('[data-testid="native-permission-card"][data-outcome="pending"]').first();
    await expect(pendingDenyCard).toBeVisible({ timeout: 5000 });
    await expect(pendingDenyCard).toContainText('Delete temporary cache');
    const denyRef = await pendingDenyCard.getAttribute('data-permission-ref');
    expect(denyRef).toBeTruthy();

    await pendingDenyCard.getByTestId('native-permission-choice-deny').click();
    const denyCard = page.locator(`[data-testid="native-permission-card"][data-permission-ref="${denyRef}"]`);
    await expect(denyCard.getByTestId('native-permission-status')).toContainText('Resolved: Deny');
    await expect(denyCard.getByTestId('native-permission-actions')).toHaveCount(0);

    const counts = await getCounts(page);
    expect(counts.permissionRespond).toBe(2);

    // Revoke native control -> observe-only reason + Return to Terminal.
    await page.evaluate(() => {
      (window as FixtureWindow).fixtureCodingAgent?.revokeControl('claude-refactor');
    });
    await expect(page.getByTestId('coding-agent-readonly-bar')).toContainText('observe-only', {
      timeout: 5000,
    });
    await expect(page.getByTestId('coding-agent-composer-input')).toHaveCount(0);

    await page.getByTestId('coding-agent-return-terminal').click();
    await expect(page.getByTestId('coding-agent-workspace')).toBeHidden();
    await assertNoHorizontalOverflow(page);
  });

  test('SC-04: Web 1180/1024 and App 390/375 single header owner, composer above capsule, zero clipping', async ({
    page,
  }) => {
    for (const width of [1180, 1024]) {
      await page.setViewportSize({ width, height: 844 });
      await page.goto('/#/fixture?codingAgent=native&surface=workspace');
      await expect(page.getByTestId('coding-agent-workspace')).toBeVisible();
      await expect(page.getByTestId('coding-agent-composer')).toBeVisible();
      await assertNoHorizontalOverflow(page);
    }

    for (const width of [390, 375]) {
      await page.setViewportSize({ width, height: 844 });
      await page.goto('/#/fixture/app?codingAgent=native&surface=workspace');
      await expect(page.getByTestId('coding-agent-workspace')).toBeVisible();

      // Single AppPageHeader owner.
      await expect(page.getByTestId('app-page-header')).toHaveCount(1);

      const composer = page.getByTestId('coding-agent-composer');
      const capsule = page.getByTestId('workspace-tool-bar');
      await expect(composer).toBeVisible();
      await expect(capsule).toBeVisible();

      const composerBox = await composer.boundingBox();
      const capsuleBox = await capsule.boundingBox();
      expect(composerBox).not.toBeNull();
      expect(capsuleBox).not.toBeNull();
      expect(composerBox!.y + composerBox!.height).toBeLessThanOrEqual(capsuleBox!.y + 2);

      // History push uses the same single AppPageHeader Back.
      await page.getByTestId('coding-agent-history-open').click();
      await expect(page.getByTestId('coding-agent-history-panel')).toBeVisible();
      await expect(page.getByTestId('app-page-header')).toHaveCount(1);
      await page.getByTestId('app-page-back').click();
      await expect(page.getByTestId('coding-agent-history-panel')).toHaveCount(0);

      await assertNoHorizontalOverflow(page);
    }
  });

  test('SC-05: offline retains read-only state, reconnect replays/resets, lost receipt never auto-resubmits', async ({
    page,
  }) => {
    await page.setViewportSize({ width: 1180, height: 844 });
    await page.goto('/#/fixture?codingAgent=native&surface=workspace');
    await expect(page.getByTestId('coding-agent-workspace')).toBeVisible();

    // Part A: valid-cursor replay after offline gap.
    await page.evaluate(() => {
      const ctl = (window as FixtureWindow).fixtureCodingAgent;
      ctl?.setOffline(true);
      ctl?.emitStreamDelta('claude-refactor', 'replayed-after-reconnect');
    });
    await expect(page.getByTestId('coding-agent-workspace')).toHaveAttribute('data-online', 'false', {
      timeout: 5000,
    });
    await expect(page.getByTestId('coding-agent-readonly-bar')).toContainText('Disconnected');
    await page.evaluate(() => {
      (window as FixtureWindow).fixtureCodingAgent?.setOffline(false);
    });
    await expect(page.getByTestId('coding-agent-workspace')).toHaveAttribute('data-online', 'true', {
      timeout: 5000,
    });
    await expect(page.getByText(/replayed-after-reconnect/)).toBeVisible({ timeout: 5000 });

    // Part B: indeterminate submit -> disconnect -> expired cursor snapshot reset + receipt lookup, zero auto-resubmit.
    await page.evaluate(() => {
      (window as FixtureWindow).fixtureCodingAgent?.failNextSubmitIndeterminate(
        'claude-refactor',
        true,
      );
    });
    await page.getByTestId('coding-agent-composer-input').fill('Once only prompt');
    await page.getByTestId('coding-agent-send-button').click();

    await expect(page.getByTestId('coding-agent-indeterminate-banner')).toBeVisible();
    await expect(page.getByTestId('coding-agent-workspace')).toHaveAttribute('data-online', 'false');

    await page.evaluate(() => {
      const ctl = (window as FixtureWindow).fixtureCodingAgent;
      ctl?.setOffline(true);
      ctl?.expireCursor('claude-refactor');
      ctl?.setOffline(false);
    });

    await expect(page.getByTestId('coding-agent-workspace')).toHaveAttribute('data-online', 'true', {
      timeout: 5000,
    });
    await expect.poll(async () => (await getCounts(page)).receipt).toBeGreaterThanOrEqual(1);
    const counts = await getCounts(page);
    expect(counts.submit).toBe(1);
    expect(counts.enter).toBe(0);
  });

  test('#5754 SC-05: AGY managed PTY default, explicit exit/switch to ACP (no fake terminal handoff), manual observe-only, and responsive round-trip', async ({
    page,
  }) => {
    await page.setViewportSize({ width: 1180, height: 844 });
    await page.goto('/#/fixture?codingAgent=native&surface=workspace');
    await page.getByText('agy-protocol').first().click();

    const workspace = page.getByTestId('coding-agent-workspace');
    await expect(workspace).toHaveAttribute('data-control-transport', 'managed_pty');
    await expect(page.getByTestId('coding-agent-transport-badge')).toContainText('Managed PTY');
    await expect(page.getByTestId('coding-agent-identity-meta')).toContainText('agy-a32');

    // Terminal <-> Native round-trip keeps exact runtime identity with zero auto-enter.
    const beforeGen = await workspace.getAttribute('data-runtime-generation');
    await page.getByRole('button', { name: /Terminal/i }).first().click();
    await expect(workspace).toBeHidden();
    await page.getByRole('button', { name: /Workspace/i }).first().click();
    await expect(workspace).toBeVisible();
    await expect(workspace).toHaveAttribute('data-control-transport', 'managed_pty');
    expect(await workspace.getAttribute('data-runtime-generation')).toBe(beforeGen);
    expect((await getCounts(page)).enter).toBe(0);

    // Explicit fallback permission on Managed PTY offers Return to Terminal.
    await page.evaluate(() => {
      (window as FixtureWindow).fixtureCodingAgent?.emitPermission('agy-protocol', 'Confirm edit', {
        readOnlyFallback: true,
      });
    });
    const ptyPerm = page.getByTestId('native-permission-card').first();
    await expect(ptyPerm).toBeVisible();
    await expect(ptyPerm.getByRole('button', { name: /Return to Terminal/i })).toBeVisible();

    // Explicit exit (preserve shell) -> explicit launch in Headless ACP.
    await page.getByTestId('coding-agent-capabilities-trigger').click();
    await page.getByTestId('coding-agent-exit-runtime').click();
    await expect(page.getByTestId('coding-agent-capabilities-list')).toBeHidden();
    await expect(page.getByTestId('coding-agent-enter-new')).toBeVisible();
    await expect(page.getByTestId('coding-agent-enter-new-acp')).toBeVisible();
    await page.getByTestId('coding-agent-enter-new-acp').click();

    await expect(workspace).toHaveAttribute('data-control-transport', 'native_acp');
    await expect(page.getByTestId('coding-agent-transport-badge')).toContainText('Headless ACP');
    // Headless ACP must NOT offer a fake Return to Terminal button on read-only permission fallback.
    await expect(ptyPerm.getByRole('button', { name: /Return to Terminal/i })).toHaveCount(0);

    // Assert call counts before navigating to /#/fixture/app (which resets the fixture store).
    const countsBeforeAppNav = await getCounts(page);
    expect(countsBeforeAppNav.exit).toBe(1);
    expect(countsBeforeAppNav.enter).toBe(1);

    // Check Web 1024 and App 390/375 single header + zero overflow.
    await page.setViewportSize({ width: 1024, height: 844 });
    await assertNoHorizontalOverflow(page);

    for (const width of [390, 375]) {
      await page.setViewportSize({ width, height: 844 });
      await page.goto('/#/fixture/app?codingAgent=native&surface=workspace');
      await expect(page.getByTestId('app-page-header')).toHaveCount(1);
      await assertNoHorizontalOverflow(page);
      expect((await getCounts(page)).enter).toBe(0);
    }
  });
});

test.describe('Unified Coding Agent Permission Workflow (#5755)', () => {
  test('SC-04: Needs attention dedupes paired signals, routes to exact card, acknowledges without resolving, handles lost-ACK reconcile and headless unavailable', async ({
    page,
  }) => {
    await page.setViewportSize({ width: 1180, height: 844 });
    await page.goto('/#/fixture?codingAgent=native&surface=terminal');

    // Emit canonical AGY permission plus a paired generic runtime wait notice.
    await page.evaluate(() => {
      (window as FixtureWindow).fixtureCodingAgent?.emitPermission(
        'agy-protocol',
        'Write migration file',
        {
          permissionRef: 'perm-agy-5755-1',
          actionKind: 'write_file',
          controlTransport: 'native_acp',
          syncAttention: true,
          emitPairedRuntimeWait: true,
        },
      );
    });

    // Deduped to ONE session row and ONE request count in Needs attention.
    const countBadge = page.getByTestId('needs-attention-count');
    await expect(countBadge).toBeVisible();
    await expect(countBadge).toHaveAttribute('data-request-count', '1');
    const attnRow = page.getByTestId('attention-session-row').first();
    await expect(attnRow).toBeVisible();

    // Clicking Needs attention routes directly to exact NativePermissionCard with zero enter calls.
    await attnRow.click();
    const card = page.locator('[data-permission-ref="perm-agy-5755-1"]');
    await expect(card).toBeVisible({ timeout: 5000 });
    await expect(card).toContainText('Write migration file');

    // Disconnect disables approval choices while retaining pending card read-only.
    await page.evaluate(() => {
      (window as FixtureWindow).fixtureCodingAgent?.setOffline(true);
    });
    await expect(card.getByTestId('native-permission-actions')).toHaveCount(0);
    await expect(card.getByTestId('native-permission-readonly-note')).toContainText('Disconnected');
    await page.evaluate(() => {
      (window as FixtureWindow).fixtureCodingAgent?.setOffline(false);
    });
    await expect(card.getByTestId('native-permission-actions')).toBeVisible({ timeout: 5000 });

    // Lost ACK -> Outcome unknown -> Reconcile converges without a second respond call.
    await page.evaluate(() => {
      (window as FixtureWindow).fixtureCodingAgent?.failNextPermissionIndeterminate(
        'agy-protocol',
        true,
      );
    });
    await card.getByTestId('native-permission-choice-allow_once').click();
    await expect(card.getByTestId('native-permission-status')).toContainText('Outcome unknown');
    await expect(card.getByTestId('native-permission-actions')).toHaveCount(0);

    await card.getByTestId('native-permission-reconcile').click();
    await expect(card.getByTestId('native-permission-status')).toContainText('Resolved: Allow once');
    await expect(page.getByTestId('attention-session-row')).toHaveCount(0);

    const counts = await getCounts(page);
    expect(counts.permissionRespond).toBe(1);
    expect(counts.receipt).toBeGreaterThanOrEqual(1);
    expect(counts.enter).toBe(0);

    // Headless ACP fallback without structured choices never shows a fake Return to Terminal button.
    await page.evaluate(() => {
      (window as FixtureWindow).fixtureCodingAgent?.emitPermission(
        'agy-protocol',
        'Unmapped ACP permission request',
        {
          permissionRef: 'perm-agy-5755-fb',
          actionKind: 'headless_permission_unavailable',
          readOnlyFallback: true,
          controlTransport: 'native_acp',
          nativeDetailSummary: 'No interactive terminal attached.',
        },
      );
    });
    const fbCard = page.locator('[data-permission-ref="perm-agy-5755-fb"]');
    await expect(fbCard).toBeVisible({ timeout: 5000 });
    await expect(fbCard.getByTestId('native-permission-return-terminal')).toHaveCount(0);
    await expect(fbCard.getByTestId('native-permission-readonly-note')).toContainText('No interactive terminal');
    await assertNoHorizontalOverflow(page);
  });

  test('SC-05: Web 1180/1024 and App 390/375 wrap long paths, preserve single Back header, and avoid clipping', async ({
    page,
  }) => {
    const longPath =
      '/Users/developer/workspaces/monorepo/packages/very-long-service-name/src/nested/directory/implementation/permission_handler_with_long_filename.rs';

    for (const width of [1180, 1024]) {
      await page.setViewportSize({ width, height: 844 });
      await page.goto('/#/fixture?codingAgent=native&surface=workspace');
      await page.evaluate((pathValue) => {
        (window as FixtureWindow).fixtureCodingAgent?.emitPermission(
          'claude-refactor',
          'Update source file',
          {
            permissionRef: 'perm-long-web',
            parameters: [
              { key: 'path', value_preview: pathValue, value_kind: 'path', truncated: false, redacted: false },
            ],
          },
        );
      }, longPath);
      const card = page.locator('[data-permission-ref="perm-long-web"]');
      await expect(card).toBeVisible({ timeout: 5000 });
      await expect(card).toContainText('permission_handler_with_long_filename.rs');
      await assertNoHorizontalOverflow(page);
    }

    for (const width of [390, 375]) {
      await page.setViewportSize({ width, height: 844 });
      await page.goto('/#/fixture/app?codingAgent=native&surface=workspace');
      await page.evaluate((pathValue) => {
        (window as FixtureWindow).fixtureCodingAgent?.emitPermission(
          'claude-refactor',
          'Update source file on mobile',
          {
            permissionRef: 'perm-long-app',
            parameters: [
              { key: 'path', value_preview: pathValue, value_kind: 'path', truncated: false, redacted: false },
            ],
          },
        );
      }, longPath);
      const card = page.locator('[data-permission-ref="perm-long-app"]');
      await expect(card).toBeVisible({ timeout: 5000 });
      await expect(page.getByTestId('app-page-header')).toHaveCount(1);
      await assertNoHorizontalOverflow(page);
    }
  });
});
