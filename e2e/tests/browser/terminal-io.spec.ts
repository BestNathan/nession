import { test, expect } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { openCapsuleCapability } from '../../helpers/capsule';
import { waitForShell } from '../../helpers/shell';
import { E2E_AGENT_PORT, E2E_TMUX_SOCKET, E2E_RUN_DIR, E2E_SERVER_PORT, E2E_SERVER_URL } from '../../runtime';
import {
  readTerminalBuffer,
  readBufferType,
  wheelOverTerminal,
  readScrollMode,
  readPane,
  readViewport,
  readGrid,
  waitForStableGrid,
  waitForTerminal,
  ensureSessionsList,
  createSession,
  attachToSession,
  waitForInteractiveShell,
  sendRawToTerminal,
  submitTerminalCommand,
  expectPtySize,
  countInBuffer,
  ptyProbeInstaller,
  startPtyProbe,
  stopPtyProbe,
  repaintFixtureInstaller,
  lastNonEmptyLine,
  tapCapsuleArrowUp
} from '../../helpers/terminalRegression';
import {
  cancelTerminalTouch,
  endTerminalTouch,
  moveTerminalTouch,
  startTerminalTouch,
} from '../../helpers/terminalTouch';
import {
  activateReference as activateFileReference,
  expectEditorAt as expectFileEditorAt,
  expectFilesSurface as expectFilesAt,
  markEditor as markFileEditor,
  openAppShell as openAppFileLinkShell,
  openShell as openFileLinkShell,
  printReference as printFileReference,
  readEditor as readFileEditor,
  referencePoint as fileReferencePoint,
  returnToTerminal as returnFromFiles,
  runLine as runFileLinkCommand,
  seedTerminalFiles,
} from '../../../e2e/acceptance/shared/terminal-file-links.cjs';

test.describe('Terminal I/O', () => {
  test.beforeEach(async ({ page }) => {
    // Use direct WS URL to bypass vite preview's flaky WS proxy.
    await page.goto('/?token=e2e-test-token&server_url=' + encodeURIComponent(E2E_SERVER_URL));
    await waitForShell(page);
  });

  test('relay mode: echo command and verify output', async ({ page }, testInfo) => {
    test.skip(!process.env.CI, 'local only — runs in CI workflow only');
    const SESSION_NAME = `e2e-terminal-relay-${testInfo.retry}`;
    await createSession(page, SESSION_NAME);
    await attachToSession(page, SESSION_NAME, 'Relay');

    await waitForInteractiveShell(page);
    await submitTerminalCommand(page, 'echo nession-e2e-ok');

    // Wait for the output to appear in the buffer
    await expect(async () => {
      const text = await readTerminalBuffer(page);
      expect(text).toContain('nession-e2e-ok');
    }).toPass({ timeout: 15_000 });
  });

  test('P2P mode: echo command and verify output', async ({ page }, testInfo) => {
    test.skip(!process.env.CI, 'local only — runs in CI workflow only');
    const SESSION_NAME = `e2e-terminal-p2p-${testInfo.retry}`;
    await createSession(page, SESSION_NAME);
    await attachToSession(page, SESSION_NAME, 'P2P');

    await waitForInteractiveShell(page);
    await submitTerminalCommand(page, 'echo nession-e2e-ok');

    // Wait for the output to appear in the buffer
    await expect(async () => {
      const text = await readTerminalBuffer(page);
      expect(text).toContain('nession-e2e-ok');
    }).toPass({ timeout: 15_000 });
  });

  test('foreground stale-open Server socket resumes without remounting Terminal (#1213 SC-08/15)', async ({ page }, testInfo) => {
    test.skip(!process.env.CI, 'real stack available in CI only');

    const sessionName = `e2e-foreground-1213-${testInfo.retry}-${Date.now()}`;
    await createSession(page, sessionName);
    await attachToSession(page, sessionName, 'Relay');
    await waitForInteractiveShell(page);

    // The Shell is already interactive. Mark the actual xterm DOM node: a
    // recreated Terminal can render the same text but cannot preserve this
    // node-local identity. The test must fail on any Shell/Terminal remount.
    await page.locator('.xterm').evaluate((node) => {
      node.setAttribute('data-e2e-1213-terminal-instance', 'original');
    });
    await submitTerminalCommand(page, "printf 'BEFORE-%s\\n' 1213");
    await expect.poll(async () => countInBuffer(page, 'BEFORE-1213')).toBe(1);

    // Create the half-open shape deterministically: WebSocket.readyState stays
    // OPEN, but the foreground server.info request is never delivered. This
    // deliberately exercises the *bounded probe* rather than depending on
    // whether Chrome happens to emit an onclose during network emulation.
    await page.evaluate(() => {
      const originalSend = WebSocket.prototype.send;
      WebSocket.prototype.send = function (data) {
        if (typeof data === 'string') {
          try {
            if ((JSON.parse(data) as { msg_type?: string }).msg_type === 'server.info') {
              return;
            }
          } catch {
            // Non-JSON frames still pass through unchanged.
          }
        }
        return originalSend.call(this, data);
      };
      Object.defineProperty(document, 'visibilityState', {
        configurable: true,
        get: () => 'hidden',
      });
      document.dispatchEvent(new Event('visibilitychange'));
    });

    // Register the observer BEFORE the foreground event so a reconnect cannot
    // race the test subscription. A new physical /ws socket is the witness:
    // simply seeing the old terminal remain visible would be a false pass.
    const newSocket = page.waitForEvent('websocket', {
      predicate: (ws) => ws.url().includes('/ws'),
      timeout: 15_000,
    });
    await page.evaluate(() => {
      Object.defineProperty(document, 'visibilityState', {
        configurable: true,
        get: () => 'visible',
      });
      document.dispatchEvent(new Event('visibilitychange'));
    });

    await expect(page.getByTestId('shell')).toBeVisible();
    await newSocket;
    await expect(page.getByTestId('shell')).toBeVisible();
    await expect(page.getByTestId('terminal-connecting')).toBeHidden({ timeout: 30_000 });
    await expect(page.locator('.xterm')).toHaveAttribute('data-e2e-1213-terminal-instance', 'original');

    // Same selected Session and same terminal must still accept PTY input.
    await submitTerminalCommand(page, "printf 'AFTER-%s\\n' 1213");
    await expect.poll(async () => countInBuffer(page, 'AFTER-1213'), { timeout: 20_000 }).toBe(1);
    expect(await countInBuffer(page, 'BEFORE-1213')).toBe(1);
    await testInfo.attach('foreground-resume-1213.json', {
      body: Buffer.from(JSON.stringify({
        scenario: 'foreground-stale-open-server',
        transport: 'relay',
        terminalMountPreserved: true,
        newPhysicalSocketObserved: true,
        outputAfterReconnect: 'AFTER-1213',
      })),
      contentType: 'application/json',
    });
  });

  test('desktop reconnect after real network loss preserves Terminal without visibility events (#1213 SC-15)', async ({ page, context }, testInfo) => {
    test.skip(!process.env.CI, 'real Server/Agent/tmux stack runs in CI only');

    // Install socket bookkeeping before the page starts, not after its initial
    // handshake. The second navigation is intentional: otherwise the first
    // live socket predates this observer, making the test a false positive.
    await page.addInitScript(() => {
      const NativeWebSocket = window.WebSocket;
      const tracked = window as typeof window & { __e2e1213Sockets?: WebSocket[] };
      tracked.__e2e1213Sockets = [];
      window.WebSocket = new Proxy(NativeWebSocket, {
        construct(Target, args) {
          const socket = Reflect.construct(Target, args) as WebSocket;
          tracked.__e2e1213Sockets?.push(socket);
          return socket;
        },
      });
    });
    await page.reload();
    await waitForShell(page);

    const sessionName = `e2e-desktop-1213-${testInfo.retry}-${Date.now()}`;
    await createSession(page, sessionName);
    await attachToSession(page, sessionName, 'Relay');
    await waitForInteractiveShell(page);
    await page.locator('.xterm').evaluate((node) => {
      node.setAttribute('data-e2e-1213-desktop-instance', 'original');
    });
    await submitTerminalCommand(page, "printf 'DESKTOP-BEFORE-%s\\n' 1213");
    await expect.poll(async () => countInBuffer(page, 'DESKTOP-BEFORE-1213')).toBe(1);

    const baselineSockets = await page.evaluate(() =>
      (window as typeof window & { __e2e1213Sockets?: WebSocket[] }).__e2e1213Sockets?.length ?? 0,
    );
    expect(baselineSockets).toBeGreaterThan(0);

    try {
      // No visibilitychange/pageshow dispatch occurs in this test. Forcing
      // loss of the actual socket (not a mocked service) with the network
      // offline reproduces ordinary desktop transport disconnection.
      await context.setOffline(true);
      await page.evaluate(() => {
        const sockets = (window as typeof window & { __e2e1213Sockets?: WebSocket[] }).__e2e1213Sockets ?? [];
        for (const ws of sockets) {
          if (ws.readyState === WebSocket.OPEN && ws.url.includes('/ws')) {
            ws.close(4000, 'desktop network disconnected');
          }
        }
      });
      await expect(page.getByTestId('shell')).toBeVisible();
      await expect(page.locator('.xterm')).toHaveAttribute('data-e2e-1213-desktop-instance', 'original');
      await page.waitForTimeout(1_500);
    } finally {
      await context.setOffline(false);
    }

    // Recovery is entirely automatic — there is no foreground hint, manual
    // Retry, page reload or fresh attach. Assert a new authenticated socket
    // and prove it can drive a real PTY command on the same mounted xterm.
    await expect.poll(async () => page.evaluate(() => {
      const sockets = (window as typeof window & { __e2e1213Sockets?: WebSocket[] }).__e2e1213Sockets ?? [];
      return sockets.filter(ws => ws.url.includes('/ws') && ws.readyState === WebSocket.OPEN).length;
    }), { timeout: 30_000 }).toBeGreaterThan(0);
    await expect(page.getByTestId('terminal-connecting')).toBeHidden({ timeout: 30_000 });
    await expect(page.locator('.xterm')).toHaveAttribute('data-e2e-1213-desktop-instance', 'original');
    await submitTerminalCommand(page, "printf 'DESKTOP-AFTER-%s\\n' 1213");
    await expect.poll(async () => countInBuffer(page, 'DESKTOP-AFTER-1213'), { timeout: 20_000 }).toBe(1);
    expect(await countInBuffer(page, 'DESKTOP-BEFORE-1213')).toBe(1);
  });

  test('a curses TUI renders and gives the shell back (#1096)', async ({ page }, testInfo) => {
    // Criterion 15's curses smoke. Nothing here is Nession-specific, and that
    // is the point: `less` reads keys in raw mode, paints its own screen from
    // terminfo, and exits on a keystroke. The fixtures in this file drive the
    // PTY with escapes the test itself wrote; this drives it with a program
    // that was written without Nession in mind.
    //
    // It deliberately does not assert on the alternate screen — `less` opens
    // one, and that it did so is the transport's business, not this test's.
    //
    // The reason this used to give was that the alternate screen "is not
    // observable from the browser: tmux owns its client's screen and mouse
    // mode, so `buffer.active.type` reads `'alternate'` for a plain shell too".
    // That was true under `AttachMode::plain` and stopped being true in #321
    // S3, which is exactly what the transport test above now asserts. (The
    // parenthetical naming `pty.rs` as the only option it sets was wrong even
    // then — `manager.rs` sets `mouse on` at session creation.)
    test.skip(!process.env.CI, 'local only — runs in CI workflow only');
    const SESSION_NAME = `e2e-curses-${testInfo.retry}`;
    await createSession(page, SESSION_NAME);
    await attachToSession(page, SESSION_NAME, 'Relay');
    await waitForInteractiveShell(page);

    await submitTerminalCommand(page, 'less /etc/hosts');
    // It painted. `localhost` is in /etc/hosts on every runner.
    await expect
      .poll(async () => readTerminalBuffer(page), { timeout: 15_000 })
      .toContain('localhost');

    // `q` reaches it in raw mode, and only then does tmux repaint the prompt.
    await sendRawToTerminal(page, 'q');
    await expect.poll(async () => lastNonEmptyLine(page), { timeout: 15_000 }).toMatch(/runner:\S*\$/);
  });

  test('a viewport resize reaches the PTY (#1187)', async ({ page }, testInfo) => {
    // The browser's grid and the application's tty size are two different
    // facts, and only the second one means the resize arrived. Both are
    // asserted: the grid changes, and then the Session reports the new size.
    // The first is also the guard — without it the second could pass on a
    // terminal that never noticed anything.
    //
    // What #1187 first recorded as "the PTY never follows on CI" was an
    // artifact of asking the question once, inside the 200 ms window where the
    // grid has already moved and the debounced PTY notification has not
    // (`expectPtySize` above carries the measurement). The assertion below is
    // therefore the same question asked until it is answered.
    test.skip(!process.env.CI, 'local only — runs in CI workflow only');
    await page.setViewportSize({ width: 1280, height: 600 });
    const SESSION_NAME = `e2e-resize-${testInfo.retry}`;
    await createSession(page, SESSION_NAME);
    await attachToSession(page, SESSION_NAME, 'Relay');
    await waitForInteractiveShell(page);
    await waitForStableGrid(page);

    const before = await readGrid(page);
    await expectPtySize(page, before.cols, before.rows);

    // Grow, holding the width. Below roughly 1280 the Web layout stops giving
    // the terminal fewer columns — the sidebar and the well's minimum hold the
    // grid's width and the page scrolls instead — so height is the dimension a
    // window change actually moves.
    await page.setViewportSize({ width: 1280, height: 900 });

    await expect
      .poll(async () => (await readGrid(page)).rows, { timeout: 15_000 })
      .toBeGreaterThan(before.rows);

    const after = await readGrid(page);
    await expectPtySize(page, after.cols, after.rows);
  });

  test('literal 0x04 on the programmatic input path still reaches the PTY (#1096 criterion 1, #4872 SC-03)', async ({ page }, testInfo) => {
    // The byte #1096 said the product must never steal. `sendRawToTerminal`
    // calls xterm's explicit input API — the programmatic/raw path — which the
    // interactive Ctrl+D policy deliberately does not filter (#4872). The
    // physical and capsule chords are covered by the #4872 tests below.
    //
    // The observation is EOF. `cat -v` reading a tty exits when it sees `^D`
    // with nothing pending — so if the byte arrives, the probe ends and the
    // shell prints a fresh prompt. A Nession that still hijacked it would
    // leave `cat` running and print no new prompt.
    //
    // Asserted on the LAST non-empty line, not on a regex over the whole
    // buffer: the scrollback already holds prompts from before the probe was
    // started, so `toMatch(/…$/)` would pass without anything happening. The
    // prompt after the exit is the one the cursor sits on.
    test.skip(!process.env.CI, 'local only — runs in CI workflow only');
    const SESSION_NAME = `e2e-ctrld-${testInfo.retry}`;
    await createSession(page, SESSION_NAME);
    await attachToSession(page, SESSION_NAME, 'Relay');
    await waitForInteractiveShell(page);
    await submitTerminalCommand(page, ptyProbeInstaller());

    await startPtyProbe(page, 'normal');
    await sendRawToTerminal(page, '\x04');
    await expect
      .poll(async () => lastNonEmptyLine(page), { timeout: 15_000 })
      .toMatch(/runner:\S*\$/);
  });

  /**
   * #4872 SC-01. The interactive chord is produced the way each client surface
   * produces it: a real keydown for Web desktop, the Terminal Keys capsule
   * chord for the App/mobile surface. Both must allocate no terminal input
   * frame and leave the same live Session incarnation attached.
   */
  type InteractiveCtrlDSurface = 'physical' | 'capsule';

  /** Record every string frame this page sends, across every WebSocket. */
  async function recordSentFrames(page: import('@playwright/test').Page): Promise<void> {
    await page.evaluate(() => {
      const holder = window as typeof window & { __e2e4872Sent?: string[] };
      holder.__e2e4872Sent = [];
      const originalSend = WebSocket.prototype.send;
      WebSocket.prototype.send = function (
        this: WebSocket,
        data: string | ArrayBufferLike | Blob | ArrayBufferView,
      ): void {
        if (typeof data === 'string') {
          holder.__e2e4872Sent!.push(data);
        }
        originalSend.call(this, data);
      };
    });
  }

  async function sentFrames(page: import('@playwright/test').Page): Promise<string[]> {
    return page.evaluate(() => (
      window as typeof window & { __e2e4872Sent?: string[] }
    ).__e2e4872Sent ?? []);
  }

  type RecordedKeydown = {
    key: string;
    ctrlKey: boolean;
    shiftKey: boolean;
    altKey: boolean;
    metaKey: boolean;
    defaultPrevented: boolean;
  };

  /**
   * Record keydown events after the page's own handlers have run. A forwarded
   * Ctrl+D is encoded by xterm, which calls `preventDefault`+`stopPropagation`
   * (xterm's `cancel`), so it never reaches this bubble listener at all. A
   * consumed Ctrl+D reaches it with `defaultPrevented === true`. This makes
   * delivery observable instead of inferring it from "no frame was sent".
   */
  async function recordKeydowns(page: import('@playwright/test').Page): Promise<void> {
    await page.evaluate(() => {
      const holder = window as typeof window & { __e2e4872Keydowns?: RecordedKeydown[] };
      holder.__e2e4872Keydowns = [];
      window.addEventListener('keydown', (event) => {
        holder.__e2e4872Keydowns!.push({
          key: event.key,
          ctrlKey: event.ctrlKey,
          shiftKey: event.shiftKey,
          altKey: event.altKey,
          metaKey: event.metaKey,
          defaultPrevented: event.defaultPrevented,
        });
      });
    });
  }

  async function recordedKeydowns(page: import('@playwright/test').Page): Promise<RecordedKeydown[]> {
    return page.evaluate(() => (
      window as typeof window & { __e2e4872Keydowns?: RecordedKeydown[] }
    ).__e2e4872Keydowns ?? []);
  }

  /** Decode every `agent.terminal.input` frame the page sent. */
  function terminalInputBytes(frames: readonly string[]): Buffer[] {
    const inputs: Buffer[] = [];
    for (const raw of frames) {
      let message: { msg_type?: unknown; payload?: { data?: unknown } };
      try {
        message = JSON.parse(raw);
      } catch {
        continue;
      }
      if (message.msg_type !== 'agent.terminal.input') {
        continue;
      }
      const data = message.payload?.data;
      if (typeof data === 'string') {
        inputs.push(Buffer.from(data, 'base64'));
      }
    }
    return inputs;
  }

  /** The tmux Session/pane the browser is attached to. */
  function sessionIdentity(sessionName: string): string {
    return execFileSync(
      'tmux',
      [
        '-S', E2E_TMUX_SOCKET,
        'display-message', '-p',
        '-t', `=${sessionName}:`,
        '#{session_id}:#{pane_pid}',
      ],
      { encoding: 'utf8' },
    ).trim();
  }

  async function expectInteractiveCtrlDConsumed(
    page: import('@playwright/test').Page,
    sessionName: string,
    surface: InteractiveCtrlDSurface,
  ): Promise<void> {
    await waitForInteractiveShell(page);
    await recordSentFrames(page);
    await recordKeydowns(page);
    const identityBefore = sessionIdentity(sessionName);

    if (surface === 'physical') {
      const textarea = page.locator('.xterm-helper-textarea');
      await textarea.focus();
      await expect(textarea).toBeFocused();
      for (let press = 0; press < 3; press += 1) {
        await page.keyboard.press('Control+d');
      }
      // The three physical Ctrl+D keydowns must reach this page and be
      // consumed. A pre-fix build lets xterm encode and cancel them, so the
      // bubble recorder would see none.
      const chordKeydowns = (await recordedKeydowns(page)).filter(
        (event) => event.key.toLowerCase() === 'd' && event.ctrlKey &&
          !event.altKey && !event.metaKey,
      );
      expect(chordKeydowns).toHaveLength(3);
      for (const keydown of chordKeydowns) {
        expect(keydown.defaultPrevented).toBe(true);
      }
    } else {
      await openCapsuleCapability(page, 'terminal-keys');
      // Positive control: a non-consumed chord from the same projection sends
      // its byte. Without this, a no-op click that never reached sendChord
      // would also produce "no Ctrl+D frame".
      await page.getByTestId('terminal-modifier-ctrl').click();
      await page.getByTestId('chord-letter-C').click();
      await expect
        .poll(async () => terminalInputBytes(await sentFrames(page))
          .some((bytes) => bytes.includes(0x03)), { timeout: 5_000 })
        .toBe(true);
      for (let press = 0; press < 3; press += 1) {
        await page.getByTestId('terminal-modifier-ctrl').click();
        await page.getByTestId('chord-letter-D').click();
      }
    }

    // A wrongly forwarded 0x04 ends the shell at its empty prompt, so give the
    // byte time to produce that observable outcome before asserting continuity.
    await page.waitForTimeout(1_000);
    expect(sessionIdentity(sessionName)).toBe(identityBefore);

    // The same incarnation is still attached and runs ordinary input. The
    // executed output is the exact marker; the echoed command is not.
    await submitTerminalCommand(page, "printf 'CTRLD-4872-%s\\n' OK");
    await expect
      .poll(async () => readTerminalBuffer(page), { timeout: 15_000 })
      .toContain('CTRLD-4872-OK');

    const inputs = terminalInputBytes(await sentFrames(page));
    // Positive control: the recorder observes this client's terminal input at
    // all, so an empty list cannot pass for "no Ctrl+D frame".
    expect(inputs.length).toBeGreaterThan(0);
    for (const frame of inputs) {
      expect(frame.includes(0x04)).toBe(false);
    }
  }

  for (const mode of ['Relay', 'P2P'] as const) {
    test(`desktop physical Ctrl+D is consumed on ${mode} (#4872 SC-01)`, async ({ page }, testInfo) => {
      test.skip(!process.env.CI, 'real Server/Agent/tmux stack runs in CI only');
      const sessionName = `e2e-ctrld-desktop-${mode.toLowerCase()}-${testInfo.retry}`;
      await createSession(page, sessionName);
      await attachToSession(page, sessionName, mode);
      await expectInteractiveCtrlDConsumed(page, sessionName, 'physical');
    });

    test(`capsule Ctrl+D repeats are consumed on ${mode} (#4872 SC-01)`, async ({ page }, testInfo) => {
      test.skip(!process.env.CI, 'real Server/Agent/tmux stack runs in CI only');
      const sessionName = `e2e-ctrld-capsule-${mode.toLowerCase()}-${testInfo.retry}`;
      await createSession(page, sessionName);
      await attachToSession(page, sessionName, mode);
      await expectInteractiveCtrlDConsumed(page, sessionName, 'capsule');
    });
  }

  test('committed non-ASCII text reaches the PTY (#1096 criterion 11)', async ({ page }, testInfo) => {
    // Criterion 11's second half. The first half — that composition sends only
    // *committed* text — is covered where composition happens
    // (`MobileImeInput`), which needs `ontouchstart` and so is not reachable
    // from here. What this proves is the other end: the bytes a commit produces
    // survive the whole path.
    //
    // `sendRawToTerminal` is not a stand-in for the encoder — it *is* it. IME
    // commit and this helper both end at `terminal.input(text, true)`, so the
    // string below travels the same wire the composer would. Everything after
    // it is real: relay, tmux, and the tty line discipline, none of which this
    // test stubs, and none of which is where a multi-byte character is
    // supposed to be lost.
    test.skip(!process.env.CI, 'local only — runs in CI workflow only');
    const SESSION_NAME = `e2e-cjk-${testInfo.retry}`;
    await createSession(page, SESSION_NAME);
    await attachToSession(page, SESSION_NAME, 'Relay');
    await waitForInteractiveShell(page);
    await submitTerminalCommand(page, ptyProbeInstaller());

    // `cat -v` escapes control characters, not non-ASCII, so what comes back in
    // the buffer is what the application received.
    await startPtyProbe(page, 'normal');
    await sendRawToTerminal(page, '中文输入\n');
    await expect
      .poll(async () => readTerminalBuffer(page), { timeout: 15_000 })
      .toContain('中文输入');
  });

  test('a reattached client still asks in the mode the PTY is in (#1096 criterion 13, case 10)', async ({ page }, testInfo) => {
    // "reconnect/reattach without losing the expected mode after
    // redraw/bootstrap." The mode belongs to the *application*: the pane stays
    // in application-cursor mode across the browser going away and coming back,
    // and the question is whether a freshly built xterm is told so. A client
    // that reattached with its own default would ask for `^[[A` while the
    // application waits for `^[OA` — the failure this case exists for.
    test.skip(!process.env.CI, 'local only — runs in CI workflow only');
    const SESSION_NAME = `e2e-reattach-${testInfo.retry}`;
    await createSession(page, SESSION_NAME);
    await attachToSession(page, SESSION_NAME, 'Relay');
    await waitForInteractiveShell(page);
    await submitTerminalCommand(page, ptyProbeInstaller());

    await startPtyProbe(page, 'appcursor');
    await tapCapsuleArrowUp(page);
    await expect(async () => {
      expect(await countInBuffer(page, '^[OA')).toBeGreaterThan(0);
    }).toPass({ timeout: 15_000 });

    // A genuinely fresh client: the document reloads and xterm is built from
    // nothing, while the probe keeps running in the pane.
    //
    // No `attachToSession` here, and that is the point rather than a shortcut.
    // The route still names the Session and the attach profile is persisted
    // (#1186), so a reload reattaches on the ordinary path — there is no second
    // confirmation to click, and waiting for one is what this test did first
    // and failed on. Waiting for the shell is waiting for the reattach.
    //
    // Counting `^[OA` before and after rather than asserting presence, because
    // the reattach re-bootstraps the scrollback and the earlier one comes back
    // with it.
    await page.reload();
    await waitForInteractiveShell(page);

    const before = await countInBuffer(page, '^[OA');
    await tapCapsuleArrowUp(page);
    await expect(async () => {
      expect(await countInBuffer(page, '^[OA')).toBeGreaterThan(before);
    }).toPass({ timeout: 15_000 });
  });

  // Both transports, because the size reaches the agent on two different wires
  // and the guard this fixes lives below both of them (#1490 SC-03).
  for (const mode of ['Relay', 'P2P'] as const) {
  test(`a reload re-observes the session without repainting history into it (${mode}, #1490)`, async ({ page }, testInfo) => {
    // The reported symptom, at the level it was reported: a page refresh must
    // re-observe the same Session and leave its history alone. What made it
    // grow was the client asking for a size the pane was never at — a grid
    // measured while the webfont was still loading — and then correcting it, so
    // an attach moved the shared window twice. An inline-drawing application
    // repaints on each SIGWINCH and its repaint scrolls into the history the
    // user reads.
    //
    // The fixture is that application, deterministically: it paints a numbered
    // block and repaints on resize, and prints nothing else. So **the pane is
    // byte-stable between resizes**, and any growth across the reloads below is
    // the client's doing rather than the application's.
    test.skip(!process.env.CI, 'local only — runs in CI workflow only');
    const SESSION_NAME = `e2e-history-${mode.toLowerCase()}-${testInfo.retry}`;
    await createSession(page, SESSION_NAME);
    await attachToSession(page, SESSION_NAME, mode);
    await waitForInteractiveShell(page);

    await submitTerminalCommand(page, repaintFixtureInstaller());
    await submitTerminalCommand(page, 'bash inline-repaint.sh');

    // The block is painted, and from here only a resize can add a line.
    await expect
      .poll(async () => readPane(SESSION_NAME).markers, { timeout: 20_000 })
      .toBeGreaterThanOrEqual(20);

    // The baseline is the *settled* pane rather than the count right after the
    // fixture started: the attach's own resize is legitimate, and only the
    // reloads below are under test. Two agreeing reads is that condition,
    // the same shape `waitForStableGrid` uses.
    let before = readPane(SESSION_NAME);
    await expect
      .poll(async () => {
        const now = readPane(SESSION_NAME);
        const settled = now.sha === before.sha && now.markers >= 20;
        before = now;
        return settled;
      }, { timeout: 20_000 })
      .toBe(true);

    for (let i = 0; i < 3; i += 1) {
      await page.reload();
      // The snapshot the reload asked for is the whole history — no prompt is
      // on screen for `waitForInteractiveShell` to find, so readiness is the
      // fixture's own last line arriving.
      await expect
        .poll(async () => readTerminalBuffer(page), { timeout: 30_000 })
        .toContain('REPAINT-initial-0020');
    }
    await page.waitForTimeout(1_000);

    // The invariant: with no producer and an unchanged viewport, tmux's history
    // is untouched. The hash is the whole capture, so it catches a change the
    // line count would not — a repaint that replaced lines rather than adding
    // them.
    const after = readPane(SESSION_NAME);
    expect(after.sha).toBe(before.sha);
    expect(after.markers).toBe(before.markers);

    // And the client holds exactly one copy of the history it was sent: not a
    // second copy appended by a re-attach, not a gap where the erase landed.
    const text = await readTerminalBuffer(page);
    expect(text.match(/REPAINT-initial-0020/g) ?? []).toHaveLength(1);
    expect(text.match(/REPAINT-initial-0001/g) ?? []).toHaveLength(1);
  });
  }

  test('reading history does not resize the session or repaint it into its own scrollback (#1503)', async ({ page }, testInfo) => {
    // The capsule reserves a band at the bottom of the well in `following` and
    // releases it in `history`, and that band used to be part of the geometry
    // the PTY was sized from — so scrolling into history moved the shared tmux
    // window (measured 32 ↔ 35 rows) and an inline TUI repainted into the very
    // history the user was reading.
    //
    // Reading is not a container resize, so nothing about the session may
    // change: the same fixture as the #1490 case makes that measurable — it
    // prints nothing but its block, so a repaint is the only way a line can
    // appear.
    test.skip(!process.env.CI, 'local only — runs in CI workflow only');
    const SESSION_NAME = `e2e-scroll-${testInfo.retry}`;
    await createSession(page, SESSION_NAME);
    await attachToSession(page, SESSION_NAME, 'Relay');
    await waitForInteractiveShell(page);

    await submitTerminalCommand(page, repaintFixtureInstaller());
    await submitTerminalCommand(page, 'bash inline-repaint.sh');

    await expect
      .poll(async () => readPane(SESSION_NAME).markers, { timeout: 20_000 })
      .toBeGreaterThanOrEqual(20);

    // Settle first: the attach's own resize is legitimate, and only the scroll
    // below is under test.
    let before = readPane(SESSION_NAME);
    await expect
      .poll(async () => {
        const now = readPane(SESSION_NAME);
        const settled = now.sha === before.sha && now.markers >= 20;
        before = now;
        return settled;
      }, { timeout: 20_000 })
      .toBe(true);
    const gridBefore = await readGrid(page);

    // Into history and back — the interaction the issue reports, performed the
    // way a user performs it.
    await wheelOverTerminal(page, -300);
    await expect
      .poll(async () => readScrollMode(page), { timeout: 10_000 })
      .toBe('history');
    const gridInHistory = await readGrid(page);
    await wheelOverTerminal(page, 3_000);
    await expect
      .poll(async () => readScrollMode(page), { timeout: 10_000 })
      .toBe('following');
    await page.waitForTimeout(1_000);

    // The session is untouched — same capture, same line count.
    const after = readPane(SESSION_NAME);
    expect(after.sha).toBe(before.sha);
    expect(after.markers).toBe(before.markers);

    // And the client's own grid did not move either: the band is a display
    // clearance, so the size the user types at is the size they browse at.
    // (Sizing to the well instead would draw rows the padding clips, so this
    // is also the assertion that the grid still fits the visible box.)
    expect(gridInHistory).toStrictEqual(gridBefore);
    expect(await readGrid(page)).toStrictEqual(gridBefore);
  });

  test('a restored session still takes input after the reload (#1429)', async ({ page }, testInfo) => {
    // #1429's reported flow: create, use, leave (reload), restore, type.
    //
    // It is a **regression test for the reported behavior, not for a
    // reproduced defect**: the identity work the issue produced — the browser
    // binding its stable id on the P2P socket (#1454), the Server presenting it
    // to the Agent on the relay — changed *who the Agent thinks is typing*, and
    // this flow was expected to pass on both sides of that change. The audit
    // that established that is on the issue; this case is here because the
    // report is what a user sees, and "the restored terminal shows output but
    // takes no input" is the shape worth failing on if it ever comes back.
    //
    // P2P, and only P2P, because it is the transport where the Web decides its
    // own control role and can therefore withhold input locally; on relay the
    // client sends and the Agent authorizes, with no client-side gate to get
    // wrong.
    test.skip(!process.env.CI, 'local only — runs in CI workflow only');
    const SESSION_NAME = `e2e-restore-input-${testInfo.retry}`;
    await createSession(page, SESSION_NAME);
    await attachToSession(page, SESSION_NAME, 'P2P');
    await waitForInteractiveShell(page);

    // Typing works before the reload, so what the assertion below measures is
    // the restore rather than a session that never carried input at all.
    await submitTerminalCommand(page, 'echo BEFORE-RESTORE-MARKER');
    await expect
      .poll(async () => readTerminalBuffer(page), { timeout: 15_000 })
      .toContain('BEFORE-RESTORE-MARKER');

    // A genuinely fresh client: the document reloads and the attach is rebuilt
    // from the persisted profile (#1186), so waiting for the shell is waiting
    // for the restore — there is no second confirmation to click.
    await page.reload();
    await waitForInteractiveShell(page);

    await submitTerminalCommand(page, 'echo AFTER-RESTORE-MARKER');
    await expect
      .poll(async () => readTerminalBuffer(page), { timeout: 15_000 })
      .toContain('AFTER-RESTORE-MARKER');
  });

  test('reading history does not get dragged to the bottom, and returning does (#321)', async ({ page }, testInfo) => {
    // #321's remaining two criteria, and they are only reachable at all under
    // the default transport: `shouldScrollLocally()` is dead code under Plain
    // (a tmux client owns the screen), so before S3 there was no mode to be in.
    //
    // **The reader must not type while the output arrives.** xterm's
    // `scrollOnUserInput` (default on) scrolls to the bottom on *input*, and
    // `sendRawToTerminal` passes `wasUserInput: true` — so a test that types the
    // command which produces the output is scrolling itself and measuring that.
    // Measured on CI: the first version of this test failed with the viewport at
    // `baseY` and the mode back to `following`, on a change that had not touched
    // the follow logic at all.
    //
    // So the producer is started *before* the wheel and left running: the
    // output arrives with this client sending nothing.
    //
    // Asserted on the product's own signal — `data-terminal-scroll-mode` on the
    // capsule host, written by `occlusionScroll`'s `setMode` — rather than on
    // `viewportY` alone: the mode is what the capsule's inset and every follow
    // decision are keyed on, and a terminal that scrolled locally while still
    // believing it was following would pass a viewport-only assertion.
    test.skip(!process.env.CI, 'local only — runs in CI workflow only');
    const SESSION_NAME = `e2e-follow-${testInfo.retry}`;
    await createSession(page, SESSION_NAME);
    await attachToSession(page, SESSION_NAME, 'Relay');
    await waitForInteractiveShell(page);

    // Enough output to have somewhere to scroll to, and a producer that keeps
    // going afterwards. Waited on `baseY` — the bottom of the scrollback —
    // rather than on the mode, because the mode is already `following` before
    // any of this output exists and a poll for it would pass without waiting.
    await submitTerminalCommand(page, 'seq 1 200');
    await submitTerminalCommand(
      page,
      'for i in $(seq 1 30); do printf "BROWSING-%02d\\n" $i; sleep 1; done &',
    );
    await expect
      .poll(async () => (await readViewport(page)).baseY, { timeout: 15_000 })
      .toBeGreaterThan(100);
    expect(await readScrollMode(page)).toBe('following');

    // #1482: assert the computed terminal grid clearance, not a CSS string.
    await expect.poll(async () => page.evaluate(() => {
      const viewport = document.querySelector('[data-terminal-viewport]');
      const shell = document.querySelector('[data-testid="capsule-shell"]');
      if (!(viewport instanceof HTMLElement) || !(shell instanceof HTMLElement)) return false;
      const inset = Number.parseFloat(getComputedStyle(viewport).paddingBottom);
      const contentBottom = viewport.getBoundingClientRect().bottom - inset;
      return inset > 0 && contentBottom <= shell.getBoundingClientRect().top + 1;
    }), { timeout: 10_000 }).toBe(true);

    // What the *command line* contributes to the count. `BROWSING-` appears
    // once in the echoed `printf` and never again — the output is
    // `BROWSING-01` — so any growth past this is output the session produced.
    // Counting rather than polling for a fixed index, because a fixed index
    // could already be on screen before the wheel and the wait would be vacuous.
    const echoed = await countInBuffer(page, 'BROWSING-');

    // Browse: a real wheel event, the same one a user produces.
    await wheelOverTerminal(page, -400);
    await expect
      .poll(async () => readScrollMode(page), { timeout: 5_000 })
      .toBe('history');
    await expect.poll(async () => page.locator('[data-terminal-viewport]').evaluate(el => Number.parseFloat(getComputedStyle(el).paddingBottom))).toBe(0);
    const parked = await readViewport(page);

    // Output arrives while the user is reading — from the session, with nothing
    // sent from here — and it must not drag the view down. The whole point of
    // local scrollback is that history stays where it was put.
    await expect
      .poll(async () => countInBuffer(page, 'BROWSING-'), { timeout: 20_000 })
      .toBeGreaterThan(echoed);
    // Only the view's own position — `baseY` is deliberately not compared.
    // The poll above waits for output to arrive, and *that event is a growth of
    // `baseY`*; requiring it unchanged alongside "output arrived" is the
    // contradiction that made this flake (#1261, whose recorded signature is
    // exactly this: `viewportY` fixed, `following: false`, `baseY` 170→171).
    // What the test is named for is that the *view* stays where it was put.
    const after = await readViewport(page);
    expect(
      after.viewportY,
      'the viewport moved under a reader: output while browsing must not scroll ' +
        'the view',
    ).toBe(parked.viewportY);
    // Compared rather than pinned to `false`, so the message reads as "unchanged
    // while output arrived" and not as a second, unrelated claim.
    expect(after.following, 'the view stopped being parked in history').toBe(
      parked.following,
    );
    expect(await readScrollMode(page)).toBe('history');

    // And the way back: at the real bottom the terminal follows again, and the
    // producer is still running so there is something to follow.
    await wheelOverTerminal(page, 4000);
    await expect
      .poll(async () => readScrollMode(page), { timeout: 5_000 })
      .toBe('following');
    await expect
      .poll(async () => (await readViewport(page)).following, { timeout: 15_000 })
      .toBe(true);
    await expect.poll(async () => page.locator('[data-terminal-viewport]').evaluate(el => Number.parseFloat(getComputedStyle(el).paddingBottom))).toBeGreaterThan(0);
  });

  test('the application, not tmux, owns the terminal the browser drives (#321 S3)', async ({ page }, testInfo) => {
    // Two claims with one cause. The attach transport decides what xterm
    // receives: tmux's own client rendering, or the pane's raw output. The
    // buffer type is the observable that separates them, and the wheel is what
    // the difference is *for* — #1096 criterion 7 and #321's scrollback goals
    // are both unreachable while tmux's client sits in between.
    //
    // Both assertions fail against `AttachMode::plain`, which is what makes
    // this a test about the transport rather than about the wheel: the shell
    // would be on the alternate screen, and the wheel would be consumed by tmux
    // instead of reaching the application.
    test.skip(!process.env.CI, 'local only — runs in CI workflow only');
    const SESSION_NAME = `e2e-transport-${testInfo.retry}`;
    await createSession(page, SESSION_NAME);
    await attachToSession(page, SESSION_NAME, 'Relay');
    await waitForInteractiveShell(page);

    // A shell asks for no alternate screen, so it is still on the normal
    // buffer — which is the buffer that has scrollback at all.
    expect(await readBufferType(page)).toBe('normal');

    await submitTerminalCommand(page, ptyProbeInstaller());
    await startPtyProbe(page, 'mouse-sgr');

    // The probe asked for mouse tracking, so `shouldScrollLocally()` must hand
    // the wheel to the application. What comes back is not `cat -v`'s doing:
    // the *tty driver* echoes the bytes it receives, rendering ESC as `^[`, so
    // an SGR report reads as `^[[<…`. No newline is needed — the same mechanism
    // the arrow-key test above relies on.
    await wheelOverTerminal(page, -120);
    await expect
      .poll(async () => countInBuffer(page, '^[[<'), { timeout: 15_000 })
      .toBeGreaterThan(0);
    await stopPtyProbe(page);
  });

  test('capsule arrow follows the cursor mode the PTY asked for (#1096)', async ({ page }, testInfo) => {
    // The requirement's end-to-end claim, and the one thing every gate above
    // this line can only approximate: the same tap produces different bytes
    // because the *terminal* changed mode, not because the test changed a stub.
    //
    // Nothing here is typed on a physical keyboard. The key goes through the
    // capsule's own control, which is the App/mobile interaction path — the
    // criterion asks for that path specifically, and no spec had ever pressed
    // one of those keys.
    test.skip(!process.env.CI, 'local only — runs in CI workflow only');
    const SESSION_NAME = `e2e-cursor-mode-${testInfo.retry}`;
    await createSession(page, SESSION_NAME);
    await attachToSession(page, SESSION_NAME, 'Relay');
    await waitForInteractiveShell(page);
    await submitTerminalCommand(page, ptyProbeInstaller());

    // Normal cursor mode first: `cat -v` renders ESC [ A as `^[[A`.
    await startPtyProbe(page, 'normal');
    await tapCapsuleArrowUp(page);
    await expect(async () => {
      expect(await countInBuffer(page, '^[[A')).toBeGreaterThan(0);
      // The mode is the variable, so the other encoding must not have appeared.
      expect(await countInBuffer(page, '^[OA')).toBe(0);
    }).toPass({ timeout: 15_000 });
    // Regression for Full #42970306164: an old prompt is still in the
    // scrollback while cat -v is active. Waiting for that historical prompt
    // caused the appcursor command to be sent before Ctrl-C completed.
    expect(await readTerminalBuffer(page)).toMatch(/runner:\S*\$/m);
    expect(await lastNonEmptyLine(page)).not.toMatch(/^runner:\S*\$/);
    await stopPtyProbe(page);

    // Same tap, application cursor mode: ESC O A, rendered `^[OA`. A constant
    // encoder passes the case above and fails this one.
    await startPtyProbe(page, 'appcursor');
    await tapCapsuleArrowUp(page);
    await expect(async () => {
      expect(await countInBuffer(page, '^[OA')).toBeGreaterThan(0);
    }).toPass({ timeout: 15_000 });
    await stopPtyProbe(page);
  });
});

/**
 * Clipboard protocols (#2598).
 *
 * `/fixture/clipboard` mounts the production `TerminalController`, ordered
 * writer, xterm parser and OSC 52/5522 protocol over a harness transport, so
 * bytes injected here take the same path live output does. The browser
 * clipboard is real: these tests grant the permissions and read the value back.
 */
test.describe('Mode-aware upper-panel clearance (#3492)', () => {
  test.beforeEach(async ({ page }) => {
    await page.goto('/?token=e2e-test-token&server_url=' + encodeURIComponent(E2E_SERVER_URL));
    await waitForShell(page);
  });

  const paneSize = (sessionName: string): { cols: number; rows: number } => {
    const out = execFileSync(
      'tmux',
      [
        '-S', E2E_TMUX_SOCKET, 'display-message', '-p',
        '-t', `=${sessionName}:`, '#{pane_width}x#{pane_height}',
      ],
      { encoding: 'utf8' },
    ).trim();
    const [cols, rows] = out.split('x').map(Number);
    return { cols, rows };
  };

  const openKeys = async (page: import('@playwright/test').Page): Promise<void> => {
    await openCapsuleCapability(page, 'terminal-keys');
    await expect(page.getByTestId('capsule-capability-projection')).toBeVisible();
  };

  const closeKeys = async (page: import('@playwright/test').Page): Promise<void> => {
    await page.getByTestId('capsule-capability-dismiss').click();
    await expect(page.getByTestId('capsule-capability-projection')).toHaveCount(0);
  };

  const screenTransform = (page: import('@playwright/test').Page): Promise<string> =>
    page.locator('.xterm-screen').evaluate((node) => getComputedStyle(node).transform);

  test('normal shell keeps scroll clearance and its exact rows (#3492 SC-01)', async ({ page }, testInfo) => {
    test.skip(!process.env.CI, 'real stack available in CI only');
    const sessionName = `e2e-clearance-normal-${testInfo.retry}-${Date.now()}`;
    await page.setViewportSize({ width: 1280, height: 900 });
    await createSession(page, sessionName);
    await attachToSession(page, sessionName, 'Relay');
    await waitForInteractiveShell(page);
    await waitForStableGrid(page);
    const before = await readGrid(page);
    const paneBefore = paneSize(sessionName);

    await openKeys(page);
    // #2710's contract is unchanged for the normal buffer: no row/PTY change.
    await page.waitForTimeout(400);
    expect(await readGrid(page)).toEqual(before);
    expect(paneSize(sessionName).rows).toBe(paneBefore.rows);
    expect(['following', 'history']).toContain(await readScrollMode(page));
    // The reversible visual pan is still what reveals the live bottom.
    await wheelOverTerminal(page, -400);
    await expect.poll(async () => readScrollMode(page), { timeout: 10_000 })
      .toBe('history');
    await wheelOverTerminal(page, 1200);
    await expect.poll(async () => readScrollMode(page), { timeout: 10_000 })
      .toBe('following');

    await closeKeys(page);
    expect(await readGrid(page)).toEqual(before);
    expect(paneSize(sessionName).rows).toBe(paneBefore.rows);
  });

  test('alternate-screen TUI reserves visible and authoritative rows (#3492 SC-02)', async ({ page }, testInfo) => {
    test.skip(!process.env.CI, 'real stack available in CI only');
    test.setTimeout(120_000);
    const sessionName = `e2e-clearance-alt-${testInfo.retry}-${Date.now()}`;
    await page.setViewportSize({ width: 1280, height: 900 });
    await createSession(page, sessionName);
    await attachToSession(page, sessionName, 'Relay');
    await waitForInteractiveShell(page);
    await submitTerminalCommand(page, ptyProbeInstaller());
    await startPtyProbe(page, 'altscreen');
    await expect.poll(async () => readBufferType(page), { timeout: 15_000 }).toBe('alternate');
    await waitForStableGrid(page);
    const before = await readGrid(page);
    expect(paneSize(sessionName).rows).toBe(before.rows);

    await openKeys(page);
    await expect.poll(async () => (await readGrid(page)).rows, { timeout: 15_000 })
      .toBeLessThan(before.rows);
    const during = await readGrid(page);
    expect(during.cols).toBe(before.cols);
    // The authoritative tmux pane follows the reserved rows.
    await expect.poll(async () => paneSize(sessionName).rows, { timeout: 15_000 })
      .toBe(during.rows);
    // The grid was reserved, not translated.
    expect(['none', '']).toContain(await screenTransform(page));
    const panel = await page.getByTestId('capsule-capability-projection').boundingBox();
    const grid = await page.locator('.xterm-screen').boundingBox();
    expect(grid).not.toBeNull();
    expect(panel).not.toBeNull();
    expect(grid!.y + grid!.height).toBeLessThanOrEqual(panel!.y + 20);

    await closeKeys(page);
    // Restoring is derived from current geometry, not a remembered size.
    await expect.poll(async () => (await readGrid(page)).rows, { timeout: 15_000 })
      .toBe(before.rows);
    await expect.poll(async () => paneSize(sessionName).rows, { timeout: 15_000 })
      .toBe(before.rows);
    await stopPtyProbe(page);
  });

  test('mouse-owning TUI keeps wheel ownership and reserves rows (#3492 SC-03)', async ({ page }, testInfo) => {
    test.skip(!process.env.CI, 'real stack available in CI only');
    test.setTimeout(120_000);
    const sessionName = `e2e-clearance-mouse-${testInfo.retry}-${Date.now()}`;
    await page.setViewportSize({ width: 1280, height: 900 });
    await createSession(page, sessionName);
    await attachToSession(page, sessionName, 'Relay');
    await waitForInteractiveShell(page);
    await submitTerminalCommand(page, ptyProbeInstaller());
    await startPtyProbe(page, 'mouse-sgr');
    expect(await readBufferType(page)).toBe('normal');
    await waitForStableGrid(page);
    const before = await readGrid(page);
    const wheelReportsBefore = await countInBuffer(page, '^[[<');

    await openKeys(page);
    await expect.poll(async () => (await readGrid(page)).rows, { timeout: 15_000 })
      .toBeLessThan(before.rows);
    expect(['none', '']).toContain(await screenTransform(page));
    // The application still receives the wheel: no local history takeover.
    // Target the visible upper part of the grid: the Peek overlays the lower
    // rows, and wheel ownership is the application's wherever it is visible.
    const grid = await page.locator('.xterm-screen').boundingBox();
    expect(grid).not.toBeNull();
    await page.mouse.move(grid!.x + grid!.width / 2, grid!.y + grid!.height * 0.2);
    await page.mouse.wheel(0, 240);
    await expect.poll(async () => countInBuffer(page, '^[[<'), { timeout: 15_000 })
      .toBeGreaterThan(wheelReportsBefore);

    await closeKeys(page);
    await expect.poll(async () => (await readGrid(page)).rows, { timeout: 15_000 })
      .toBe(before.rows);
    await stopPtyProbe(page);
  });

  test('short viewport offers an explicit compact escape (#3492 SC-05)', async ({ page }, testInfo) => {
    test.skip(!process.env.CI, 'real stack available in CI only');
    test.setTimeout(120_000);
    const sessionName = `e2e-clearance-short-${testInfo.retry}-${Date.now()}`;
    // Keep the App experience through rotation. Switching from Web to App
    // after attach replaces the terminal and starts a new Relay handshake.
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto('/?token=e2e-test-token&server_url=' + encodeURIComponent(E2E_SERVER_URL) + '&experience=app');
    await waitForShell(page);
    await page.getByTestId('app-home-browse-sessions').click();
    await page.getByTestId('create-session').click();
    const createPage = page.getByTestId('app-create-session-page');
    await createPage.locator('#name').fill(sessionName);
    await createPage.getByTestId('create-session-submit').click();
    const attachSheet = page.getByTestId('app-attach-sheet');
    await attachSheet.getByTestId('app-attach-settings-entry').click();
    const attachSettings = page.getByTestId('app-attach-settings-page');
    await attachSettings.getByTestId('attach-mode-relay').click();
    await attachSettings.getByTestId('app-attach-settings-submit').click();
    await attachSheet.getByTestId('app-attach-confirm').click();
    await expect(attachSheet).toBeHidden();

    await page.setViewportSize({ width: 390, height: 480 });
    await waitForInteractiveShell(page);
    await submitTerminalCommand(page, `${ptyProbeInstaller()} && printf 'PTY-PROBE %s\\n' INSTALLED`);
    await expect.poll(() => readTerminalBuffer(page), { timeout: 15_000 }).toContain('PTY-PROBE INSTALLED');
    await startPtyProbe(page, 'altscreen');
    await expect.poll(async () => readBufferType(page), { timeout: 15_000 }).toBe('alternate');

    await openKeys(page);
    await waitForStableGrid(page);
    const portrait = await readGrid(page);
    await expect.poll(async () => paneSize(sessionName).rows, { timeout: 15_000 })
      .toBe(portrait.rows);

    // Rotation while open settles on one geometry, not an oscillation.
    await page.setViewportSize({ width: 844, height: 390 });
    await waitForStableGrid(page);
    const settled = await readGrid(page);
    await page.waitForTimeout(400);
    expect(await readGrid(page)).toEqual(settled);
    await expect.poll(async () => paneSize(sessionName).rows, { timeout: 15_000 })
      .toBe(settled.rows);

    // Closing derives rows from the current (landscape) viewport and leaves no
    // stale reserve or panel behind. Wait for the panel's animation to settle
    // before clicking its dismissal control.
    let previousHeight = -1;
    await expect.poll(async () => {
      const box = await page.getByTestId('capsule-capability-projection').boundingBox();
      const height = box?.height ?? -1;
      const stable = height === previousHeight;
      previousHeight = height;
      return stable;
    }, { timeout: 10_000, intervals: [200] }).toBe(true);
    await closeKeys(page);
    await waitForStableGrid(page);
    const closed = await readGrid(page);
    await expect.poll(async () => paneSize(sessionName).rows, { timeout: 15_000 })
      .toBe(closed.rows);
    await stopPtyProbe(page);
  });
});

test.describe('Terminal clipboard protocols', () => {
  test.use({ permissions: ['clipboard-read', 'clipboard-write'] });

  interface Harness {
    emit(text: string, options?: { bootstrap?: { requestedLines: number; truncated: boolean } }): void;
    setObserver(readOnly: boolean): void;
    sent: string[];
  }

  test.beforeEach(async ({ page }) => {
    await page.goto('about:blank');
    await page.goto('/#/fixture/clipboard');
    await page.getByTestId('fixture-clipboard').waitFor();
    await page.waitForFunction(() => Boolean(
      (window as unknown as { clipboardHarness?: unknown }).clipboardHarness,
    ));
    await page.waitForFunction(() => Boolean(
      document.querySelector('[data-testid="fixture-clipboard-host"] .xterm-screen'),
    ));
  });

  test('OSC 52 writes the real clipboard exactly once', async ({ page }) => {
    const result = await page.evaluate(async () => {
      const harness = (window as unknown as { clipboardHarness: Harness }).clipboardHarness;
      const clipboard = navigator.clipboard;
      const writes: string[] = [];
      const original = clipboard.writeText.bind(clipboard);
      clipboard.writeText = async (text: string) => {
        writes.push(text);
        return original(text);
      };
      harness.emit('\x1b]52;c;' + btoa('OSC 52 payload') + '\x1b\\');
      await new Promise((resolve) => { setTimeout(resolve, 250); });
      const read = await clipboard.readText();
      return { writes, read };
    });
    expect(result.writes).toEqual(['OSC 52 payload']);
    expect(result.read).toBe('OSC 52 payload');
  });

  /**
   * #2614/#2656: an automatic OSC 52 write attempts the shared library even
   * without `navigator.clipboard`; when the browser refuses its legacy command,
   * the truthful notice's user-click path completes through that same library
   * inside the click. The API is removed in-page to reproduce the capability
   * state (the acceptance Case runs on a real insecure origin); the real
   * clipboard object is kept only to verify the result afterwards.
   */
  test('an insecure-origin copy completes through the DOM copy command (#2614)', async ({ page }) => {
    await page.evaluate(() => {
      const host = window as unknown as {
        __realClipboard: Clipboard;
        __realExecCommand: typeof document.execCommand;
        __copyProbe: { selected: string[]; executed: boolean | null; commands: number };
      };
      host.__realClipboard = navigator.clipboard;
      host.__realExecCommand = document.execCommand.bind(document);
      host.__copyProbe = { selected: [], executed: null, commands: 0 };
      Object.defineProperty(navigator, 'clipboard', { configurable: true, value: undefined });
      // Refuse the automatic attempt so the notice path is deterministic; the
      // gesture phase below restores the real command.
      document.execCommand = (command, showUI, value) => {
        if (command !== 'copy') {
          return host.__realExecCommand(command, showUI, value);
        }
        return false;
      };
      const harness = (window as unknown as { clipboardHarness: Harness }).clipboardHarness;
      harness.emit('\x1b]52;c;' + btoa('http copy payload') + '\x1b\\');
    });
    // #2658: clipboard details are opt-in; the Terminal mounts no notice.
    await page.getByTestId('terminal-notices-trigger').click();
    const notice = page.getByTestId('terminal-clipboard-notice');
    await expect(notice).toHaveAttribute('data-clipboard-notice', 'copy-required');

    await page.evaluate(() => {
      const host = window as unknown as {
        __realExecCommand: typeof document.execCommand;
        __copyProbe: { selected: string[]; executed: boolean | null; commands: number };
      };
      document.execCommand = (command, showUI, value) => {
        if (command !== 'copy') {
          return host.__realExecCommand(command, showUI, value);
        }
        host.__copyProbe.commands += 1;
        // copy-to-clipboard selects a hidden span and lets the browser's
        // default copy action carry it; capture that selection (the old
        // scoped-listener path set clipboardData explicitly instead).
        const snoop = () => {
          host.__copyProbe.selected.push(document.getSelection()?.toString() ?? '');
        };
        document.addEventListener('copy', snoop, true);
        try {
          const result = host.__realExecCommand(command, showUI, value);
          host.__copyProbe.executed = result;
          return result;
        } finally {
          document.removeEventListener('copy', snoop, true);
        }
      };
    });
    await notice.getByRole('button', { name: 'Copy' }).click();
    const result = await page.evaluate(async () => {
      const host = window as unknown as {
        __realClipboard: Clipboard;
        __copyProbe: { selected: string[]; executed: boolean | null; commands: number };
      };
      const read = await host.__realClipboard.readText();
      return {
        probe: host.__copyProbe,
        read,
        dismissed: document.querySelector('[data-testid="terminal-clipboard-notice"]') === null,
      };
    });
    expect(result.probe.selected).toEqual(['http copy payload']);
    expect(result.probe.executed).toBe(true);
    expect(result.probe.commands).toBe(1);
    expect(result.read).toBe('http copy payload');
    expect(result.dismissed).toBe(true);
  });

  test('a bootstrap replay cannot touch the clipboard', async ({ page }) => {
    const writes = await page.evaluate(async () => {
      const harness = (window as unknown as { clipboardHarness: Harness }).clipboardHarness;
      const clipboard = navigator.clipboard;
      const seen: string[] = [];
      const original = clipboard.writeText.bind(clipboard);
      clipboard.writeText = async (text: string) => {
        seen.push(text);
        return original(text);
      };
      harness.emit('\x1b]52;c;' + btoa('historic output') + '\x1b\\', {
        bootstrap: { requestedLines: 10, truncated: false },
      });
      await new Promise((resolve) => { setTimeout(resolve, 300); });
      return seen;
    });
    expect(writes).toEqual([]);
  });

  test('an observer neither writes the clipboard nor replies to the pane', async ({ page }) => {
    const result = await page.evaluate(async () => {
      const harness = (window as unknown as { clipboardHarness: Harness }).clipboardHarness;
      const clipboard = navigator.clipboard;
      const writes: string[] = [];
      const original = clipboard.writeText.bind(clipboard);
      clipboard.writeText = async (text: string) => {
        writes.push(text);
        return original(text);
      };
      harness.setObserver(true);
      harness.sent.length = 0;
      harness.emit('\x1b]52;c;' + btoa('observer text') + '\x1b\\\x1b[?5522$p');
      await new Promise((resolve) => { setTimeout(resolve, 300); });
      const observer = { writes: [...writes], sent: [...harness.sent] };
      harness.setObserver(false);
      harness.sent.length = 0;
      harness.emit('\x1b]52;c;' + btoa('controller text') + '\x1b\\');
      await new Promise((resolve) => { setTimeout(resolve, 300); });
      return { observer, controller: { writes: [...writes] } };
    });
    expect(result.observer).toEqual({ writes: [], sent: [] });
    expect(result.controller.writes).toEqual(['controller text']);
  });

  test('text paste keeps bracketed-paste semantics', async ({ page }) => {
    const sent = await page.evaluate(async () => {
      const harness = (window as unknown as { clipboardHarness: Harness }).clipboardHarness;
      harness.sent.length = 0;
      harness.emit('\x1b[?2004h');
      await new Promise((resolve) => { setTimeout(resolve, 150); });
      const target = document.querySelector('.xterm-helper-textarea')!;
      (target as HTMLElement).focus();
      const data = new DataTransfer();
      data.setData('text/plain', 'pasted text');
      target.dispatchEvent(new ClipboardEvent('paste', {
        clipboardData: data, bubbles: true, cancelable: true,
      }));
      await new Promise((resolve) => { setTimeout(resolve, 250); });
      return harness.sent.slice();
    });
    expect(sent).toEqual(['\x1b[200~pasted text\x1b[201~']);
  });

  test('image-only paste reaches a negotiated TUI byte-identically and creates no file', async ({ page }) => {
    const requests: string[] = [];
    page.on('request', (request) => {
      if (request.method() !== 'GET') { requests.push(request.method() + ' ' + request.url()); }
    });
    const result = await page.evaluate(async () => {
      const harness = (window as unknown as { clipboardHarness: Harness }).clipboardHarness;
      const bytes = Uint8Array.from({ length: 5000 }, (_, index) => (index * 31) % 256);
      harness.emit('\x1b[?5522h');
      await new Promise((resolve) => { setTimeout(resolve, 150); });
      harness.sent.length = 0;
      const data = new DataTransfer();
      data.items.add(new File([bytes], 'clipboard.png', { type: 'image/png' }));
      const target = document.querySelector('.xterm-helper-textarea')!;
      const event = new ClipboardEvent('paste', {
        clipboardData: data, bubbles: true, cancelable: true,
      });
      const delivered = !target.dispatchEvent(event);
      await new Promise((resolve) => { setTimeout(resolve, 300); });
      const announcement = harness.sent.find((frame) => frame.includes('pw=')) ?? '';
      const match = /pw=([^:;]+)/.exec(announcement);
      if (!match) { return { delivered, announcement: false, sha: '' }; }
      harness.sent.length = 0;
      harness.emit('\x1b]5522;type=read:pw=' + match[1] + ';' + btoa('image/png') + '\x1b\\');
      await new Promise((resolve) => { setTimeout(resolve, 300); });
      const received: number[] = [];
      for (const frame of harness.sent) {
        if (!frame.includes('status=DATA')) { continue; }
        const payload = frame.slice(frame.lastIndexOf(';') + 1, -2);
        const binary = atob(payload);
        for (const char of binary) { received.push(char.charCodeAt(0)); }
      }
      const digest = await crypto.subtle.digest('SHA-256', Uint8Array.from(received));
      const sha = Array.from(new Uint8Array(digest))
        .map((byte) => byte.toString(16).padStart(2, '0')).join('');
      const expected = await crypto.subtle.digest('SHA-256', bytes);
      const expectedSha = Array.from(new Uint8Array(expected))
        .map((byte) => byte.toString(16).padStart(2, '0')).join('');
      return { delivered, announcement: true, sha, expectedSha, received: received.length };
    });
    expect(result.delivered).toBe(true);
    expect(result.announcement).toBe(true);
    expect(result.received).toBe(5000);
    expect(result.sha).toBe(result.expectedSha);
    expect(requests).toEqual([]);
  });

  test('unnegotiated image-only paste is not sent and says so', async ({ page }) => {
    const result = await page.evaluate(async () => {
      const harness = (window as unknown as { clipboardHarness: Harness }).clipboardHarness;
      harness.emit('\x1b[?5522l');
      await new Promise((resolve) => { setTimeout(resolve, 150); });
      harness.sent.length = 0;
      const data = new DataTransfer();
      data.items.add(new File([Uint8Array.from([1, 2, 3])], 'x.png', { type: 'image/png' }));
      const target = document.querySelector('.xterm-helper-textarea')!;
      const event = new ClipboardEvent('paste', {
        clipboardData: data, bubbles: true, cancelable: true,
      });
      const delivered = !target.dispatchEvent(event);
      await new Promise((resolve) => { setTimeout(resolve, 300); });
      return {
        delivered,
        sent: harness.sent.slice(),
        // #2658: no notice content is mounted until the user opens it.
        noticeMounted: document.querySelector('[data-testid="terminal-clipboard-notice"]') !== null,
      };
    });
    expect(result.delivered).toBe(true);
    expect(result.sent).toEqual([]);
    expect(result.noticeMounted).toBe(false);

    await page.getByTestId('terminal-notices-trigger').click();
    await expect(page.getByTestId('terminal-clipboard-notice'))
      .toHaveAttribute('data-clipboard-notice', 'unsupported-image-paste');
    await expect(page.getByTestId('terminal-clipboard-notice'))
      .toContainText('Image clipboard protocol not supported by this TUI');
  });

  test('a blocked OSC 52 write completes through an explicit Copy click', async ({ page }) => {
    await page.evaluate(async () => {
      const harness = (window as unknown as { clipboardHarness: Harness }).clipboardHarness;
      const clipboard = navigator.clipboard;
      const original = clipboard.writeText.bind(clipboard);
      (window as unknown as { restoreWriteText: () => void }).restoreWriteText = () => {
        clipboard.writeText = original;
      };
      clipboard.writeText = async () => {
        throw new DOMException('denied', 'NotAllowedError');
      };
      harness.emit('\x1b]52;c;' + btoa('gesture payload') + '\x1b\\');
      await new Promise((resolve) => { setTimeout(resolve, 300); });
    });
    // #2658: the trigger carries the availability; the detail is mounted only
    // after this explicit gesture.
    await page.getByTestId('terminal-notices-trigger').click();
    await expect(page.getByTestId('terminal-clipboard-notice'))
      .toHaveAttribute('data-clipboard-notice', 'copy-required');

    // Restore the real API: the click is the user gesture the blocked remote
    // write did not have.
    await page.evaluate(() => {
      (window as unknown as { restoreWriteText: () => void }).restoreWriteText();
    });
    await page.getByRole('button', { name: 'Copy' }).click();
    await expect(page.getByTestId('terminal-clipboard-notice')).toHaveCount(0);
    const read = await page.evaluate(() => navigator.clipboard.readText());
    expect(read).toBe('gesture payload');
  });
});

/**
 * The terminal grid's centre, high enough to stay clear of the capsule.
 *
 * The gesture is touch-only, but the coordinates are ordinary client pixels:
 * the synthetic `Touch` objects below are dispatched on the real element at
 * this point, so the App edge band and the capsule's work-surface handoff see
 * the same geometry a finger would.
 */
async function terminalGridCenter(
  page: import('@playwright/test').Page,
): Promise<{ x: number; y: number }> {
  const box = await page.locator('.xterm-screen').boundingBox();
  if (!box) {
    throw new Error('the terminal grid has no box');
  }
  return { x: box.x + box.width / 2, y: box.y + box.height * 0.4 };
}

test.describe('Terminal touch direction pad (#2657)', () => {
  test.beforeEach(async ({ page }) => {
    // The describe is outside `Terminal I/O`, so it does not inherit that
    // block's navigation. Mount the same shell before creating a Session.
    await page.goto('/?token=e2e-test-token&server_url=' + encodeURIComponent(E2E_SERVER_URL));
    await waitForShell(page);
  });

  test('a stationary long-press arms, sends one arrow, repeats and releases', async ({ page }, testInfo) => {
    test.skip(!process.env.CI, 'local only — runs in CI workflow only');
    const sessionName = `e2e-direction-${testInfo.retry}-${Date.now()}`;
    await createSession(page, sessionName);
    await attachToSession(page, sessionName, 'Relay');
    await waitForInteractiveShell(page);
    await submitTerminalCommand(page, ptyProbeInstaller());
    await startPtyProbe(page, 'normal');

    const center = await terminalGridCenter(page);
    const before = await readViewport(page);
    await startTerminalTouch(page, center);
    await page.waitForTimeout(450);

    const pad = page.getByTestId('terminal-direction-pad');
    await expect(pad).toHaveAttribute('data-phase', 'armed');
    await expect(pad).toHaveAttribute('data-direction', 'none');
    expect(await countInBuffer(page, '^[[A')).toBe(0);

    // Inside the centre dead zone the dial appears but no key is sent.
    await moveTerminalTouch(page, { x: center.x, y: center.y - 12 });
    await expect(pad).toHaveAttribute('data-direction', 'none');
    expect(await countInBuffer(page, '^[[A')).toBe(0);

    await moveTerminalTouch(page, { x: center.x, y: center.y - 40 });
    await expect(pad).toHaveAttribute('data-direction', 'up');
    await expect.poll(async () => countInBuffer(page, '^[[A'), { timeout: 5_000 })
      .toBeGreaterThanOrEqual(1);
    const afterOne = await countInBuffer(page, '^[[A');

    // Holding still in the chosen direction repeats on the pad's own clock.
    await page.waitForTimeout(1_300);
    await expect.poll(async () => countInBuffer(page, '^[[A'), { timeout: 5_000 })
      .toBeGreaterThan(afterOne);

    // The owned drag never scrolled the terminal: an upward leak would have
    // entered history and moved the viewport back.
    expect((await readViewport(page)).viewportY).toBeGreaterThanOrEqual(before.viewportY);
    expect(await readScrollMode(page)).toBe('following');

    await endTerminalTouch(page, { x: center.x, y: center.y - 40 });
    await expect(pad).toHaveCount(0);
    await stopPtyProbe(page);
  });

  test('a quick swipe still scrolls and never sends an arrow', async ({ page }, testInfo) => {
    test.skip(!process.env.CI, 'local only — runs in CI workflow only');
    const sessionName = `e2e-direction-swipe-${testInfo.retry}-${Date.now()}`;
    await createSession(page, sessionName);
    await attachToSession(page, sessionName, 'Relay');
    await waitForInteractiveShell(page);
    await submitTerminalCommand(page, 'seq 1 80');
    await submitTerminalCommand(page, ptyProbeInstaller());
    await startPtyProbe(page, 'normal');

    const center = await terminalGridCenter(page);
    const before = await readViewport(page);
    await startTerminalTouch(page, center);
    // No hold: the pending touch is surrendered as soon as it travels.
    await moveTerminalTouch(page, { x: center.x, y: center.y + 70 });
    await endTerminalTouch(page, { x: center.x, y: center.y + 70 });

    await expect(page.getByTestId('terminal-direction-pad')).toHaveCount(0);
    expect(await countInBuffer(page, '^[[A')).toBe(0);
    await expect.poll(async () => (await readViewport(page)).viewportY, { timeout: 5_000 })
      .toBeLessThan(before.viewportY);
    await stopPtyProbe(page);
  });

  test('touchcancel ends the gesture without further keys', async ({ page }, testInfo) => {
    test.skip(!process.env.CI, 'local only — runs in CI workflow only');
    const sessionName = `e2e-direction-cancel-${testInfo.retry}-${Date.now()}`;
    await createSession(page, sessionName);
    await attachToSession(page, sessionName, 'Relay');
    await waitForInteractiveShell(page);
    await submitTerminalCommand(page, ptyProbeInstaller());
    await startPtyProbe(page, 'normal');

    const center = await terminalGridCenter(page);
    await startTerminalTouch(page, center);
    await page.waitForTimeout(450);
    await moveTerminalTouch(page, { x: center.x, y: center.y - 40 });
    await expect.poll(async () => countInBuffer(page, '^[[A'), { timeout: 5_000 })
      .toBeGreaterThanOrEqual(1);
    const beforeCancel = await countInBuffer(page, '^[[A');

    await cancelTerminalTouch(page, { x: center.x, y: center.y - 40 });
    await expect(page.getByTestId('terminal-direction-pad')).toHaveCount(0);
    await page.waitForTimeout(1_300);
    expect(await countInBuffer(page, '^[[A')).toBe(beforeCancel);

    await stopPtyProbe(page);
  });

  test('the pad honours application cursor-key mode (DECCKM)', async ({ page }, testInfo) => {
    test.skip(!process.env.CI, 'local only — runs in CI workflow only');
    const sessionName = `e2e-direction-appcursor-${testInfo.retry}-${Date.now()}`;
    await createSession(page, sessionName);
    await attachToSession(page, sessionName, 'Relay');
    await waitForInteractiveShell(page);
    await submitTerminalCommand(page, ptyProbeInstaller());
    await startPtyProbe(page, 'appcursor');

    const center = await terminalGridCenter(page);
    await startTerminalTouch(page, center);
    await page.waitForTimeout(450);
    await moveTerminalTouch(page, { x: center.x, y: center.y - 40 });

    await expect.poll(async () => countInBuffer(page, '^[OA'), { timeout: 5_000 })
      .toBeGreaterThanOrEqual(1);
    expect(await countInBuffer(page, '^[[A')).toBe(0);

    await endTerminalTouch(page, { x: center.x, y: center.y - 40 });
    await stopPtyProbe(page);
  });

  test('a transport disconnect cancels the armed pad and stops its clock', async ({ page, context }, testInfo) => {
    test.skip(!process.env.CI, 'local only — runs in CI workflow only');
    // Track the real socket so the disconnect is deterministic rather than
    // dependent on whether the browser tears an existing WebSocket down when
    // the context goes offline.
    await page.addInitScript(() => {
      const Target = window.WebSocket;
      const tracked: WebSocket[] = [];
      (window as typeof window & { __e2eDirectionSockets?: WebSocket[] })
        .__e2eDirectionSockets = tracked;
      window.WebSocket = new Proxy(Target, {
        construct(TargetClass, args) {
          const socket = Reflect.construct(TargetClass, args) as WebSocket;
          tracked.push(socket);
          return socket;
        },
      });
    });
    await page.reload();
    await waitForShell(page);

    const sessionName = `e2e-direction-offline-${testInfo.retry}-${Date.now()}`;
    await createSession(page, sessionName);
    await attachToSession(page, sessionName, 'Relay');
    await waitForInteractiveShell(page);
    await submitTerminalCommand(page, ptyProbeInstaller());
    await startPtyProbe(page, 'normal');

    const center = await terminalGridCenter(page);
    await startTerminalTouch(page, center);
    await page.waitForTimeout(450);
    await moveTerminalTouch(page, { x: center.x, y: center.y - 40 });
    await expect.poll(async () => countInBuffer(page, '^[[A'), { timeout: 5_000 })
      .toBeGreaterThanOrEqual(1);
    const beforeDrop = await countInBuffer(page, '^[[A');

    // Close while online so the browser can complete the WebSocket closing
    // handshake. Calling close() after context.setOffline(true) can strand
    // readyState in CLOSING without ever reaching CLOSED (#3200 recurrence).
    const targetCount = await page.evaluate(() => {
      const tracked = (window as typeof window & { __e2eDirectionSockets?: WebSocket[] })
        .__e2eDirectionSockets ?? [];
      const targets = tracked.filter((socket) =>
        socket.readyState === WebSocket.OPEN && socket.url.includes('/ws'),
      );
      (window as typeof window & { __e2eDirectionDroppedSockets?: WebSocket[] })
        .__e2eDirectionDroppedSockets = targets;
      for (const socket of targets) {
        socket.close(4000, 'direction-pad disconnect');
      }
      return targets.length;
    });
    // Verify a genuine live transport was interrupted. The connecting
    // banner may be skipped or too transient to paint during reconnect;
    // closed physical sockets, not a particular UI frame, are the source
    // of truth for the #3200 disconnect/gesture-cancellation regression.
    expect(targetCount).toBeGreaterThan(0);
    await expect.poll(async () => page.evaluate(() => {
      const targets = (window as typeof window & { __e2eDirectionDroppedSockets?: WebSocket[] })
        .__e2eDirectionDroppedSockets ?? [];
      return targets.length > 0 &&
        targets.every((socket) => socket.readyState === WebSocket.CLOSED);
    }), { timeout: 10_000 }).toBe(true);
    // Keep the browser offline while asserting gesture cancellation and no
    // new input, so reconnect cannot make the observed disconnect ambiguous.
    try {
      await context.setOffline(true);
      await expect(page.getByTestId('terminal-direction-pad')).toHaveCount(0);

      // The finger is still down, but a disconnected pad must not keep
      // repeating into a transport that is no longer there.
      await page.waitForTimeout(1_300);
      expect(await countInBuffer(page, '^[[A')).toBe(beforeDrop);
    } finally {
      await context.setOffline(false);
    }

    await expect(page.getByTestId('terminal-connecting')).toBeHidden({ timeout: 30_000 });
    await endTerminalTouch(page, { x: center.x, y: center.y - 40 });
    await stopPtyProbe(page);
  });
});

// #3187: a file reference printed by the live shell opens the same Session's
// Files capability at the referenced source position.
test.describe('Terminal file references', () => {
  test('Web: clicking path:line:column opens Files at that position', async ({ page }) => {
    test.skip(!process.env.CI, 'real stack available in CI only');
    const runtime = { server_port: E2E_SERVER_PORT, home: E2E_RUN_DIR };
    seedTerminalFiles(runtime.home);
    await openFileLinkShell(page, expect, runtime, 'e2e-3187-web');
    await runFileLinkCommand(page, expect, 'cd src/deep');
    await printFileReference(page, expect, 'target.py:7:3');
    await activateFileReference(page, 'target.py:7:3', {
      expect,
      experience: 'web',
      recoverSourceLoss: true,
    });
    await expectFilesAt(page, expect, 'web');
    await expectFileEditorAt(page, expect, {
      count: 1, line: 7, column: 3, activeLineText: 'target-line-7',
    });
    await returnFromFiles(page, expect, 'web');
    await expect(page.getByTestId('terminal-surface')).toBeVisible();
  });

  // #4796: the Full lane shares one Agent between two spec files. A sibling
  // spec's real Agent restart can close this Session's P2P transport exactly
  // while a reference is being resolved (Full v1.2.0 run 46297875871 failed
  // here with `agent.file.list` rejected and the Files source unavailable).
  // The handoff must state that condition, and this activation must recover
  // once the link is back — without weakening the same-Session position,
  // content and return-to-Terminal assertions.
  test('Web: a reference activated across an agent transport loss recovers', async ({ page, context }) => {
    test.setTimeout(90_000);
    test.skip(!process.env.CI, 'real stack available in CI only');
    const runtime = { server_port: E2E_SERVER_PORT, home: E2E_RUN_DIR };
    seedTerminalFiles(runtime.home);
    let armed = false;
    let dropped = false;
    // The real P2P Agent socket, with only the one handoff read refused: the
    // browser sees a transport loss at the exact boundary the v1.2.0 run hit.
    await context.routeWebSocket(
      new RegExp(`^ws://127\\.0\\.0\\.1:${E2E_AGENT_PORT}/ws(?:[?#].*)?$`),
      (route) => {
        const server = route.connectToServer();
        route.onMessage((raw) => {
          if (armed && !dropped && typeof raw === 'string') {
            let message: { msg_type?: string; payload?: { path?: string } } | null = null;
            try {
              message = JSON.parse(raw) as { msg_type?: string; payload?: { path?: string } };
            } catch {
              message = null;
            }
            if (message?.msg_type === 'agent.file.list' && message.payload?.path === 'src/deep') {
              dropped = true;
              void route.close({ code: 1011, reason: 'e2e transport loss' });
              void server.close({ code: 1011, reason: 'e2e transport loss' });
              return;
            }
          }
          server.send(raw);
        });
      },
    );
    await openFileLinkShell(page, expect, runtime, 'e2e-4796-loss');
    await runFileLinkCommand(page, expect, 'cd src/deep');
    await printFileReference(page, expect, 'target.py:7:3');
    // Auto can replace the socket before the next Playwright poll. Observe
    // the visible Workspace fallback before the click and pair it with the
    // actual intercepted file read before allowing recovery.
    const unavailable = await page.evaluateHandle(() => {
      let shown = false;
      const lossReasons = [
        'Files source may be unavailable',
        'Could not determine the Session',
        'connection to the agent was interrupted',
      ];
      const check = () => {
        const view = document.querySelector('[data-testid="workspace-capability-unavailable"]');
        if (view?.querySelector('p')?.textContent === 'Files is not available here'
          && view.checkVisibility()) {
          shown = true;
        }
        const refErr = document.querySelector('[data-testid="reference-files-error"]');
        const refText = refErr?.textContent ?? '';
        if (refErr && refErr.checkVisibility() && lossReasons.some((part) => refText.includes(part))) {
          shown = true;
        }
      };
      const observer = new MutationObserver(check);
      observer.observe(document.body, { childList: true, subtree: true, characterData: true });
      check();
      return { wasShown: () => shown, disconnect: () => observer.disconnect() };
    });
    armed = true;
    try {
      await activateFileReference(page, 'target.py:7:3', {
        expect,
        experience: 'web',
        recoverSourceLoss: true,
        observedInjectedSourceLoss: async () => dropped && await unavailable.evaluate((state) => state.wasShown()),
      });
    } finally {
      await unavailable.evaluate((state) => state.disconnect());
      await unavailable.dispose();
    }
    await expect.poll(() => dropped, { timeout: 10_000 }).toBe(true);
    await expectFilesAt(page, expect, 'web');
    await expectFileEditorAt(page, expect, {
      count: 1, line: 7, column: 3, activeLineText: 'target-line-7',
    });
    await returnFromFiles(page, expect, 'web');
    await expect(page.getByTestId('terminal-surface')).toBeVisible();
  });

  // #3187 SC-04: a second reference to the already-open file at another
  // location is a view move, not a same-file no-op. The mounted editor must
  // reposition without being replaced (the Files Web switch guard owns this
  // boundary; it regressed when #3171 added the selection dedupe).
  test('Web: re-activating the same file at another location repositions the mounted editor', async ({ page }) => {
    test.setTimeout(90_000);
    test.skip(!process.env.CI, 'real stack available in CI only');
    const runtime = { server_port: E2E_SERVER_PORT, home: E2E_RUN_DIR };
    seedTerminalFiles(runtime.home);
    await openFileLinkShell(page, expect, runtime, 'e2e-3187-reposition');
    await runFileLinkCommand(page, expect, 'cd src/deep');
    await printFileReference(page, expect, 'target.py:7:3');
    await activateFileReference(page, 'target.py:7:3');
    await expectFilesAt(page, expect, 'web');
    await expectFileEditorAt(page, expect, {
      count: 1, line: 7, column: 3, activeLineText: 'target-line-7',
    });
    await markFileEditor(page);
    await returnFromFiles(page, expect, 'web');

    await printFileReference(page, expect, 'target.py:3:2');
    await activateFileReference(page, 'target.py:3:2');
    await expectFileEditorAt(page, expect, {
      count: 1, line: 3, column: 2, activeLineText: 'target-line-3', marker: 'original',
    });
    await returnFromFiles(page, expect, 'web');
    await expect(page.getByTestId('terminal-surface')).toBeVisible();
  });

  // #3414 / #5828 SC-02: from filesystem root `/`, a relative reference that
  // only exists in the source root must never confirm/highlight/open the lookalike.
  test('Web: a relative reference from the filesystem root never falls back into the source root', async ({ page }) => {
    test.skip(!process.env.CI, 'real stack available in CI only');
    const runtime = { server_port: E2E_SERVER_PORT, home: E2E_RUN_DIR };
    seedTerminalFiles(runtime.home);
    await openFileLinkShell(page, expect, runtime, 'e2e-3414-web');
    await runFileLinkCommand(page, expect, 'cd /');
    await printFileReference(page, expect, 'src/deep/target.py:3');
    const point = await fileReferencePoint(page, 'src/deep/target.py:3');
    await page.mouse.move(point.x + 2, point.y);
    await page.waitForTimeout(500);
    await expect(page.getByTestId('terminal-reference-highlight-overlay')).toHaveCount(0);
    await expect(page.getByTestId('terminal-reference-popover')).toHaveCount(0);
    const editor = await readFileEditor(page);
    expect(editor.count).toBe(0);
    expect(String(editor.text ?? '')).not.toContain('target-line-');
    await expect(page.getByTestId('terminal-surface')).toBeVisible();
  });

  // #4877 SC-04/SC-05: Web direct click never navigates; Hover Picker shows
  // both peer capabilities (Files and Claude Code) for ~/.claude/settings.json
  // and keeps single-match references inside Picker.
  test('Web: hover Picker lists peer capabilities and direct click never navigates (#4877)', async ({ page }) => {
    test.skip(!process.env.CI, 'real stack available in CI only');
    const runtime = { server_port: E2E_SERVER_PORT, home: E2E_RUN_DIR };
    seedTerminalFiles(runtime.home);
    await openFileLinkShell(page, expect, runtime, 'e2e-4877-hover');
    await printFileReference(page, expect, '~/.claude/settings.json');
    const point = await fileReferencePoint(page, '~/.claude/settings.json');

    // Direct click must never navigate away from Terminal.
    await page.mouse.click(point.x, point.y);
    await expect(page.getByTestId('terminal-surface')).toBeVisible();
    await expect(page.getByTestId('file-workspace')).toBeHidden();
    expect((await readFileEditor(page)).count).toBe(0);

    // Passive hover opens Picker showing both Files and Claude Code.
    await page.mouse.move(point.x + 2, point.y);
    const popover = page.getByTestId('terminal-reference-popover');
    await expect(popover).toBeVisible({ timeout: 10_000 });
    await expect(popover.getByTestId('terminal-reference-picker')).toBeVisible();
    await expect(popover.getByTestId('terminal-reference-option-files')).toBeVisible();
    await expect(popover.getByTestId('terminal-reference-option-claude-code')).toBeVisible();

    await popover.getByTestId('terminal-reference-option-claude-code').click();
    await expect(popover.getByTestId('reference-view-claude-code')).toBeVisible();
    await popover.getByTestId('terminal-reference-back').click();
    await expect(popover.getByTestId('terminal-reference-picker')).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(popover).toHaveCount(0);
  });

  // #4877 SC-06: App viewport accesses the same Session Reference Store via
  // Capsule + -> References Peek without tap/long-press takeover on Terminal.
  test('App: Capsule References Peek lists references, opens Picker/View, and stays on Terminal (#4877)', async ({ page }) => {
    test.skip(!process.env.CI, 'real stack available in CI only');
    await page.setViewportSize({ width: 390, height: 844 });
    const runtime = { server_port: E2E_SERVER_PORT, home: E2E_RUN_DIR };
    seedTerminalFiles(runtime.home);
    await openAppFileLinkShell(page, expect, runtime, 'e2e-4877-app');
    await printFileReference(page, expect, 'src/deep/target.py:7:3');
    const point = await fileReferencePoint(page, 'src/deep/target.py:7:3');

    // Direct tap must never navigate away from Terminal on App.
    await startTerminalTouch(page, point);
    await endTerminalTouch(page, point);
    await expect(page.getByTestId('terminal-surface')).toBeVisible();
    await expect(page.getByTestId('app-page-header')).toHaveCount(0);

    await openCapsuleCapability(page, 'references');
    const peek = page.getByTestId('terminal-references-peek');
    await expect(peek).toBeVisible();
    await peek.getByRole('button').filter({ hasText: 'src/deep/target.py' }).first().click();
    await expect(peek.getByTestId('terminal-reference-picker')).toBeVisible();
    await peek.getByTestId('terminal-reference-option-files').click();
    await expect(peek.getByTestId('reference-view-files')).toBeVisible();
    await expect(page.getByTestId('terminal-surface')).toBeVisible();
    await peek.getByTestId('terminal-reference-back').click();
    await expect(peek.getByTestId('terminal-reference-picker')).toBeVisible();
  });

  // #4877 SC-07: Real PTY mouse reporting across none/x10/vt200/drag/any in
  // normal and alternate buffers stays intact; popover interactions emit 0 PTY bytes.
  test('Web: PTY mouse reporting stays intact and popover clicks emit zero mouse bytes (#4877)', async ({ page }) => {
    test.skip(!process.env.CI, 'real stack available in CI only');
    test.setTimeout(180_000);
    const runtime = { server_port: E2E_SERVER_PORT, home: E2E_RUN_DIR };
    seedTerminalFiles(runtime.home);
    await openFileLinkShell(page, expect, runtime, 'e2e-4877-pty');
    await submitTerminalCommand(page, ptyProbeInstaller());

    const readTerminalModes = () => page.evaluate(() => {
      const xterm = document.querySelector('.xterm');
      const term = (xterm?.parentElement as
        | { xtermInstance?: { buffer?: { active?: { type?: string } }; modes?: { mouseTrackingMode?: string } } }
        | null)?.xtermInstance;
      return {
        bufferType: term?.buffer?.active?.type ?? null,
        mouseMode: term?.modes?.mouseTrackingMode ?? null,
      };
    });

    const resetMouseAndAlt = async () => {
      await runFileLinkCommand(
        page,
        expect,
        "printf '\\033[?9l\\033[?1000l\\033[?1002l\\033[?1003l\\033[?1006l\\033[?1049l'",
      );
      await expect.poll(readTerminalModes, { timeout: 10_000 }).toEqual({
        bufferType: 'normal',
        mouseMode: 'none',
      });
    };

    const countSinceProbeReady = async (probe: string, marker: string): Promise<number> => {
      const buffer = await readTerminalBuffer(page);
      const readyLine = `PTY-PROBE READY ${probe}`;
      const idx = buffer.lastIndexOf(readyLine);
      if (idx < 0) {
        return 0;
      }
      return buffer.slice(idx + readyLine.length).split(marker).length - 1;
    };

    const matrix: ReadonlyArray<{
      probe: string;
      bufferType: 'normal' | 'alternate';
      mouseMode: 'none' | 'x10' | 'vt200' | 'drag' | 'any';
      action: 'none' | 'click' | 'drag' | 'move';
      marker: '^[[<' | '^[[M' | null;
    }> = [
      { probe: 'normal', bufferType: 'normal', mouseMode: 'none', action: 'none', marker: null },
      { probe: 'mouse-x10', bufferType: 'normal', mouseMode: 'x10', action: 'click', marker: '^[[<' },
      { probe: 'mouse-sgr', bufferType: 'normal', mouseMode: 'vt200', action: 'click', marker: '^[[<' },
      { probe: 'mouse-drag', bufferType: 'normal', mouseMode: 'drag', action: 'drag', marker: '^[[<' },
      { probe: 'mouse-any', bufferType: 'normal', mouseMode: 'any', action: 'move', marker: '^[[<' },
      { probe: 'alt-none', bufferType: 'alternate', mouseMode: 'none', action: 'none', marker: null },
      { probe: 'alt-mouse-x10', bufferType: 'alternate', mouseMode: 'x10', action: 'click', marker: '^[[<' },
      { probe: 'alt-mouse-vt200', bufferType: 'alternate', mouseMode: 'vt200', action: 'click', marker: '^[[<' },
      { probe: 'alt-mouse-drag', bufferType: 'alternate', mouseMode: 'drag', action: 'drag', marker: '^[[<' },
      { probe: 'alt-mouse-any', bufferType: 'alternate', mouseMode: 'any', action: 'move', marker: '^[[<' },
    ];

    for (const cell of matrix) {
      await resetMouseAndAlt();
      await startPtyProbe(page, cell.probe);
      await expect.poll(readTerminalModes, { timeout: 10_000 }).toEqual({
        bufferType: cell.bufferType,
        mouseMode: cell.mouseMode,
      });

      const grid = await page.locator('.xterm-screen').boundingBox();
      expect(grid).not.toBeNull();
      const x = grid!.x + grid!.width * 0.5;
      const y = grid!.y + grid!.height * 0.25;

      const beforeSgr = await countSinceProbeReady(cell.probe, '^[[<');
      const beforeX10 = await countSinceProbeReady(cell.probe, '^[[M');

      if (cell.action === 'none') {
        await page.mouse.click(x, y);
        await page.mouse.wheel(0, 120);
        await page.waitForTimeout(200);
        expect(await countSinceProbeReady(cell.probe, '^[[<')).toBe(beforeSgr);
        expect(await countSinceProbeReady(cell.probe, '^[[M')).toBe(beforeX10);
      } else if (cell.action === 'click') {
        await page.mouse.click(x, y);
      } else if (cell.action === 'drag') {
        await page.mouse.move(x, y);
        await page.mouse.down();
        await page.mouse.move(x + 24, y + 12);
        await page.mouse.up();
      } else {
        await page.mouse.move(x, y);
        await page.mouse.move(x + 24, y + 12);
      }

      if (cell.marker === '^[[<') {
        await expect.poll(async () => countSinceProbeReady(cell.probe, '^[[<'), { timeout: 10_000 })
          .toBeGreaterThan(beforeSgr);
      } else if (cell.marker === '^[[M') {
        await expect.poll(async () => countSinceProbeReady(cell.probe, '^[[M'), { timeout: 10_000 })
          .toBeGreaterThan(beforeX10);
      }

      await stopPtyProbe(page);
    }

    await resetMouseAndAlt();
    // Clear leftover base64 installer rows restored after alt-screen exit so
    // the printed reference is not fused with trailing characters on the row.
    await runFileLinkCommand(page, expect, "printf '\\033[2J\\033[H'");
    await printFileReference(page, expect, '~/.claude/settings.json');
    const refPt = await fileReferencePoint(page, '~/.claude/settings.json');
    await startPtyProbe(page, 'mouse-sgr');
    const grid = await page.locator('.xterm-screen').boundingBox();
    expect(grid).not.toBeNull();

    // Baseline real wheel mouse report arrives on the PTY in mouse-sgr mode.
    const beforeWheel = await countInBuffer(page, '^[[<');
    await page.mouse.move(grid!.x + grid!.width / 2, grid!.y + grid!.height * 0.25);
    await page.mouse.wheel(0, 120);
    await expect.poll(async () => countInBuffer(page, '^[[<'), { timeout: 15_000 })
      .toBeGreaterThan(beforeWheel);

    // Open Hover Picker over the printed reference and click/wheel inside it:
    // zero additional mouse bytes may leak to the PTY.
    await page.mouse.move(refPt.x, refPt.y);
    const popover = page.getByTestId('terminal-reference-popover');
    await expect(popover).toBeVisible({ timeout: 10_000 });
    const beforePopover = await countInBuffer(page, '^[[<');
    const popBox = await popover.boundingBox();
    expect(popBox).not.toBeNull();
    await page.mouse.click(popBox!.x + popBox!.width / 2, popBox!.y + 12);
    await page.mouse.wheel(0, 120);
    await page.waitForTimeout(300);
    expect(await countInBuffer(page, '^[[<')).toBe(beforePopover);
    await page.keyboard.press('Escape');
    await expect(popover).toHaveCount(0);

    // Focus and mouse reporting continue working after dismissing the popover.
    await page.mouse.move(grid!.x + grid!.width / 2, grid!.y + grid!.height * 0.25);
    await page.mouse.wheel(0, 120);
    await expect.poll(async () => countInBuffer(page, '^[[<'), { timeout: 15_000 })
      .toBeGreaterThan(beforePopover);

    await stopPtyProbe(page);
    await resetMouseAndAlt();
    await expect(page.getByTestId('terminal-surface')).toBeVisible();
  });

  // #5793 SC-02/SC-05: Web hover over a soft- or TUI hard-wrapped URL renders
  // immediate multi-row pointer-events-none highlight segments, resolves the
  // full stitched URL (not a truncated prefix), and clears cleanly on Escape.
  test('Web: wrapped URL hover highlights all physical rows and resolves complete URL (#5793)', async ({ page }) => {
    test.skip(!process.env.CI, 'real stack available in CI only');
    const runtime = { server_port: E2E_SERVER_PORT, home: E2E_RUN_DIR };
    seedTerminalFiles(runtime.home);
    await openFileLinkShell(page, expect, runtime, 'e2e-5793-wrap');

    const part1 = 'https://docs.example.org/architecture/terminal-reference/';
    const part2 = 'wrap-stitching/details-section-5793';
    const fullUrl = part1 + part2;
    await runFileLinkCommand(
      page,
      expect,
      `printf '│ ${part1} │\\n│ ${part2.padEnd(part1.length, ' ')} │\\n'`,
    );

    // Resting surface has zero highlight overlay chrome.
    await expect(page.getByTestId('terminal-reference-highlight-overlay')).toHaveCount(0);

    const point = await fileReferencePoint(page, part1);
    await page.mouse.move(point.x + 2, point.y);

    // Highlight overlay appears immediately (ahead of the 300ms Picker) across both rows.
    const overlay = page.getByTestId('terminal-reference-highlight-overlay');
    await expect(overlay).toBeVisible({ timeout: 2_000 });
    await expect(overlay).toHaveCSS('pointer-events', 'none');
    const segments = page.getByTestId('terminal-reference-highlight-segment');
    await expect(segments).toHaveCount(2);

    // Hover Picker resolves the complete stitched URL, not the truncated first row.
    const popover = page.getByTestId('terminal-reference-popover');
    await expect(popover).toBeVisible({ timeout: 10_000 });

    // #5828 SC-05: popover never occludes wrapped highlight segments and clears bottom Capsule inset.
    const geometry = await page.evaluate(() => {
      const pop = document.querySelector('[data-testid="terminal-reference-popover"]')?.getBoundingClientRect();
      const segs = Array.from(document.querySelectorAll('[data-testid="terminal-reference-highlight-segment"]'))
        .map((el) => el.getBoundingClientRect());
      const viewport = document.querySelector('[data-terminal-viewport]');
      const vpRect = viewport?.getBoundingClientRect();
      const bottomInset = viewport ? Number.parseFloat(getComputedStyle(viewport).paddingBottom) || 0 : 0;
      if (!pop || segs.length === 0 || !vpRect) {
        return null;
      }
      const overlapsSegment = segs.some(
        (s) => pop.left < s.right && pop.right > s.left && pop.top < s.bottom && pop.bottom > s.top,
      );
      return {
        overlapsSegment,
        popBottom: pop.bottom,
        safeBottom: vpRect.bottom - bottomInset,
      };
    });
    expect(geometry).not.toBeNull();
    expect(geometry!.overlapsSegment).toBe(false);
    expect(geometry!.popBottom).toBeLessThanOrEqual(geometry!.safeBottom);

    await popover.getByTestId('terminal-reference-option-url').click();
    await expect(popover.getByTestId('reference-view-url')).toContainText(fullUrl);
    await expect(segments).toHaveCount(2);

    // Escape closes Picker and clears highlight overlay.
    await page.keyboard.press('Escape');
    await expect(popover).toHaveCount(0);
    await expect(page.getByTestId('terminal-reference-highlight-overlay')).toHaveCount(0);
  });
});
