'use strict';
// #4601 SC-09: the flat Session list keeps two equal-name Sessions distinct by
// their stable opaque id on desktop and mobile. Rows carry no server
// hierarchy, ids survive a refresh, and attaching each row types into exactly
// its own external server. An Agent outage preserves the rows.
const { test, expect } = require('@playwright/test');
const fs = require('node:fs');
const path = require('node:path');

const REPO = path.resolve(__dirname, '../../../../..');
const {
  allocateLoopbackPort,
  startFullStackRuntime,
} = require(path.join(REPO, 'e2e/runner/runtime/full-stack.js'));
const {
  createRunRoot,
  removeRunRoot,
} = require(path.join(REPO, 'e2e/runner/runtime/test-runtime.js'));
const {
  mkdtempRoot,
  startTmuxServer,
  tmuxQuery,
  capturePane,
  stopTmux,
  discoveryConfigLines,
} = require(path.join(REPO, 'e2e/acceptance/shared/tmux-discovery-cases.cjs'));

const SERVER_TOKEN = 'e2e-test-token';
const SESSION_NAME = 'same-name';

let world;
let runtime;
let run;
let socketA;
let socketB;

async function startStack() {
  world = mkdtempRoot('nession-mock-4601-sc09');
  socketA = path.join(world, 'a', 'tmux.sock');
  socketB = path.join(world, 'b', 'tmux.sock');
  startTmuxServer(socketA, SESSION_NAME, 'bash');
  startTmuxServer(socketB, SESSION_NAME, 'bash');

  const template = fs.readFileSync(
    path.join(REPO, 'e2e/fixtures/agent-config.e2e.toml'),
    'utf8',
  ) + discoveryConfigLines({
    scanStandardDirectories: false,
    extraSocketPaths: [socketA, socketB],
    allowSocketPaths: [socketA, socketB],
    admission: 'allowlist',
    scanIntervalSecs: 1,
  });
  const templatePath = path.join(world, 'agent-template.toml');
  fs.writeFileSync(templatePath, template);

  run = createRunRoot('nession-4601-sc09');
  const [serverPort, agentPort, stalledProbePort, webPort] = await Promise.all([
    allocateLoopbackPort(),
    allocateLoopbackPort(),
    allocateLoopbackPort(),
    allocateLoopbackPort(),
  ]);
  runtime = await startFullStackRuntime({
    repoRoot: REPO,
    targetSha: process.env.NESSION_ACCEPTANCE_TARGET_SHA,
    profile: 'full-stack-local',
    runRoot: run.root,
    home: path.join(run.root, 'home'),
    tmuxSocket: path.join(run.root, 'sockets', 'tmux.sock'),
    serverPort,
    agentPort,
    stalledProbePort,
    webPort,
    agentConfigTemplate: templatePath,
    cleanupHome: false,
    cleanupRoot: false,
  });
  // The evaluator's own runtime stays untouched; this Case needs a stack whose
  // Agent enrols two mock servers. The URL is absolute: the driver config's
  // baseURL belongs to the evaluator runtime this Case does not use.
  return `${runtime.base_url}/?token=${SERVER_TOKEN}&server_url=${encodeURIComponent(
    `ws://127.0.0.1:${serverPort}/ws`,
  )}`;
}

async function waitForShell(page) {
  await expect(page.locator('[data-testid="shell"]')).toBeVisible({ timeout: 90_000 });
}

async function waitForRows(page) {
  const rows = page.locator('[data-testid="session-item-row"]');
  await expect(rows).toHaveCount(2, { timeout: 60_000 });
  const ids = await rows.evaluateAll((elements) =>
    elements.map((element) => element.getAttribute('data-session-row')),
  );
  expect(new Set(ids).size).toBe(2);
  for (const id of ids) expect(id).toMatch(/^s1_/);
  const titles = await rows
    .locator('[data-testid="session-item-title"]')
    .allTextContents();
  expect(titles).toEqual([SESSION_NAME, SESSION_NAME]);
  const parents = await rows.evaluateAll((elements) =>
    elements.map((element) => element.parentElement),
  );
  expect(new Set(parents).size).toBe(1);
  return ids;
}

async function typeIntoTerminal(page, marker) {
  await expect(page.getByTestId('terminal-surface')).toBeVisible({ timeout: 30_000 });
  await expect(page.getByTestId('terminal-connecting')).toBeHidden({ timeout: 30_000 });
  await page.evaluate((text) => {
    const xterm = document.querySelector('.xterm');
    const term = xterm?.parentElement?.xtermInstance;
    if (!term) throw new Error('xterm is not mounted');
    term.input(`printf '${text}\\n'\n`, true);
  }, marker);
}

async function attachRow(page, id, confirmTestId, marker) {
  await page.getByTestId(`session-item-${id}`).click();
  const confirm = page.getByTestId(confirmTestId);
  await expect(confirm).toBeVisible({ timeout: 20_000 });
  const p2p = page.getByTestId('attach-mode-p2p');
  if (await p2p.count()) {
    await p2p.first().click();
  }
  await confirm.click();
  await expect(page.getByTestId(confirmTestId)).not.toBeVisible({ timeout: 10_000 });
  await typeIntoTerminal(page, marker);
}

async function markerPanes(marker) {
  const deadline = Date.now() + 20_000;
  while (Date.now() < deadline) {
    const inA = capturePane(socketA, SESSION_NAME).includes(marker);
    const inB = capturePane(socketB, SESSION_NAME).includes(marker);
    if (inA !== inB) return inA ? 'a' : 'b';
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
  throw new Error('the typed marker never appeared in exactly one external pane');
}

let stackPath;
test.beforeAll(async () => {
  stackPath = await startStack();
});

test.afterAll(async () => {
  if (runtime) await runtime.stop();
  if (run) removeRunRoot(run.root);
  if (socketA) stopTmux(socketA);
  if (socketB) stopTmux(socketB);
  if (world) fs.rmSync(world, { recursive: true, force: true });
});

test.describe('desktop Web', () => {
  test.use({ viewport: { width: 1366, height: 900 } });

  test('same-name rows keep stable ids and attach to their own server', async ({ page }) => {
    test.setTimeout(240_000);
    await page.goto(stackPath);
    await waitForShell(page);
    const ids = await waitForRows(page);

    // Attach the first row, type, and learn its physical server.
    const desktopMarker = `desktop-${Date.now()}`;
    await attachRow(page, ids[0], 'attach-confirm', desktopMarker);
    const firstPane = await markerPanes(desktopMarker);

    // Refresh: the list is rebuilt from the live inventory with the same ids.
    await page.reload();
    await waitForShell(page);
    const afterReload = await waitForRows(page);
    expect(afterReload).toEqual(ids);

    // Attach the second row and type; it must land on the other server.
    const secondMarker = `desktop-second-${Date.now()}`;
    await attachRow(page, ids[1], 'attach-confirm', secondMarker);
    const secondPane = await markerPanes(secondMarker);
    expect(secondPane).not.toBe(firstPane);
    expect(capturePane(firstPane === 'a' ? socketA : socketB, SESSION_NAME)).not.toContain(
      secondMarker,
    );
    expect(capturePane(firstPane === 'a' ? socketB : socketA, SESSION_NAME)).not.toContain(
      desktopMarker,
    );
  });
});

test.describe('mobile App', () => {
  test.use({ viewport: { width: 390, height: 844 } });

  test('flat list distinguishes the same rows and attaches on mobile', async ({ page }) => {
    test.setTimeout(240_000);
    await page.goto(stackPath + '&experience=app');
    await waitForShell(page);
    await page.getByTestId('app-home-browse-sessions').click();
    await expect(page.getByTestId('app-sessions-surface')).toBeVisible();
    const ids = await waitForRows(page);

    const mobileMarker = `mobile-${Date.now()}`;
    await attachRow(page, ids[0], 'app-attach-confirm', mobileMarker);
    const pane = await markerPanes(mobileMarker);
    expect(['a', 'b']).toContain(pane);

    // Re-enter the Sessions surface: the same ids remain, no server grouping.
    await page.goto(stackPath + '&experience=app');
    await waitForShell(page);
    await page.getByTestId('app-home-browse-sessions').click();
    const again = await waitForRows(page);
    expect(again).toEqual(ids);
  });
});

test.describe('agent outage', () => {
  test.use({ viewport: { width: 1366, height: 900 } });

  test('an unavailable Agent keeps the rows instead of clearing the list', async ({ page }) => {
    test.setTimeout(120_000);
    await page.goto(stackPath);
    await waitForShell(page);
    await waitForRows(page);

    process.kill(runtime.agent_pid, 'SIGTERM');
    await expect(page.locator('[data-testid="session-item-row"]')).toHaveCount(2, {
      timeout: 30_000,
    });
    // Still two rows after a refresh: the rows were preserved, not just a
    // stale render.
    await page.reload();
    await waitForShell(page);
    await expect(page.locator('[data-testid="session-item-row"]')).toHaveCount(2, {
      timeout: 30_000,
    });
  });
});
