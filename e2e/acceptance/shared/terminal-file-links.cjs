'use strict';
// Shared browser machinery for #3187 Terminal file-reference Cases and E2E
// specs. The stack is the real full-stack runner: real Server, Agent, tmux and
// production Web build. Files are seeded in the Agent's file root (the runtime
// home), so relative references resolve through `file.cwd` exactly as a user's
// would.
const fs = require('node:fs');
const path = require('node:path');
const {
  createAndAttach,
  attachExisting,
  command,
  readBuffer,
  countInBuffer,
} = require('./foreground-resume-browser.cjs');

// The CI runner's bash prompt or a local host's zsh prompt.
const SHELL_READY = /[$#%]\s*$/m;

function writeLines(home, relative, lines) {
  const absolute = path.join(home, relative);
  fs.mkdirSync(path.dirname(absolute), { recursive: true });
  fs.writeFileSync(absolute, lines.join('\n') + '\n');
  return absolute;
}

/**
 * A small, deterministic tree inside the Agent's file root.
 *
 * `other/target.py` exists specifically to catch a basename scan: a resolver
 * that "found" it from the wrong CWD would open a file the reference never
 * named.
 */
function seedTerminalFiles(home) {
  writeLines(home, 'src/deep/target.py',
    Array.from({ length: 12 }, (_, index) => `target-line-${index + 1}`));
  writeLines(home, 'src/deep/sibling.py',
    Array.from({ length: 5 }, (_, index) => `sibling-line-${index + 1}`));
  writeLines(home, 'sub/child.py',
    Array.from({ length: 6 }, (_, index) => `child-line-${index + 1}`));
  writeLines(home, 'outside.py',
    Array.from({ length: 5 }, (_, index) => `outside-line-${index + 1}`));
  writeLines(home, 'other/target.py',
    Array.from({ length: 4 }, (_, index) => `other-target-line-${index + 1}`));
  writeLines(home, 'notes.md',
    Array.from({ length: 8 }, (_, index) => `notes-line-${index + 1}`));
  writeLines(home, 'plain.py',
    Array.from({ length: 20 }, (_, index) => `plain-line-${index + 1}`));
  fs.mkdirSync(path.join(home, 'folder.py'), { recursive: true });
  fs.writeFileSync(path.join(home, 'folder.py', 'inside.txt'), 'inside\n');
  fs.mkdirSync(path.join(home, '.claude'), { recursive: true });
  fs.writeFileSync(
    path.join(home, '.claude', 'settings.json'),
    JSON.stringify({ permissions: { allow: ['Read'] } }, null, 2) + '\n',
  );
}

async function terminalNotices(page) {
  return page.evaluate(() => {
    const el = document.querySelector('[data-terminal-notices]');
    return el ? (el.getAttribute('data-terminal-notices') || '') : '';
  });
}

async function terminalStreamState(page) {
  return page.evaluate(() => {
    const el = document.querySelector('[data-terminal-stream-state]');
    return el ? (el.getAttribute('data-terminal-stream-state') || '') : '';
  });
}

// #4303: a command typed into a P2P link that drops mid-send is lost — the product
// states this as an `input-drop` notice and deliberately does not replay input under
// a new generation (#1307 SC-09). A marker poll that only waits for output then spins
// to timeout on a command that never ran (run 45073609641, terminal-io #3414: the
// stream went synchronized → unavailable → degraded-live with `input-drop`, and the
// shell-ready marker never appeared). Wait for the marker OR the documented input-drop
// fact; on a drop, wait for the link to synchronize and re-issue the command sequence
// once. The recovery is conditioned on the observed input-drop, not a blind retry, and
// a command that genuinely produces no marker still fails the poll, so the negative
// path (and the downstream #3414 path assertions) are preserved.
async function expectMarkerWithRecovery(page, expect, check, resend, timeoutMs = 30_000) {
  const start = Date.now();
  let dropSeen = false;
  await expect.poll(async () => {
    if (await check()) return 'marker';
    if ((await terminalNotices(page)).split(/\s+/).includes('input-drop')) {
      dropSeen = true;
      return 'drop';
    }
    return 'pending';
  }, { timeout: timeoutMs, intervals: [100] }).not.toBe('pending');

  if (!dropSeen) return;

  // Wait for the link to be attached and usable again, not for full output-history
  // proof: a reconnect with a screen-only tmux capture settles at `degraded-live`
  // (live output flows, history unproven), and input is accepted once attached
  // regardless of that proof. `synchronized` may never arrive, so requiring it would
  // time out on a link that is actually ready to take the re-sent command.
  const remaining = Math.max(timeoutMs - (Date.now() - start), 5_000);
  await expect.poll(
    async () => (await terminalStreamState(page)) !== 'unavailable',
    { timeout: remaining },
  ).toBe(true);
  await waitForQuiet(page, expect);
  await resend();
  await expect.poll(check, { timeout: remaining }).toBe(true);
}

async function openShell(page, expect, runtime, prefix, mode = 'P2P') {
  // No prompt pattern: the local acceptance runner uses the host's shell, whose
  // prompt is not the CI runner's. Quiet-before-input lets zsh finish its
  // startup redraw; sending typeahead into that redraw corrupts the buffer
  // text the product is supposed to parse.
  const { name } = await createAndAttach(page, expect, runtime, prefix, mode, null);
  await waitForQuiet(page, expect);
  // The local runner's zsh sets a title with the SCO `ESC k` string, which
  // xterm.js does not consume — its payload (the command's first word) would
  // appear as text and corrupt the references this Case parses. CI's bash has
  // no such setting; `|| true` keeps the command harmless there.
  await command(page, 'unsetopt SET_TITLE 2>/dev/null || true');
  await waitForQuiet(page, expect);
  await command(page, "printf '%s\\n' '__3187_SHELL_READY__'");
  await expect.poll(
    async () => (await readBuffer(page)).includes('__3187_SHELL_READY__'),
    { timeout: 30_000 },
  ).toBe(true);
  await waitForQuiet(page, expect);
  return name;
}

/**
 * The App experience's own session flow (#3089): the Sessions layer is a depth
 * over the Terminal, and its create page leads into the attach sheet.
 */
async function openAppShell(page, expect, runtime, prefix) {
  const wsUrl = 'ws://127.0.0.1:' + runtime.server_port + '/ws';
  await page.goto(
    '/?token=e2e-test-token&server_url=' + encodeURIComponent(wsUrl) + '&experience=app',
  );
  await expect(page.getByTestId('shell')).toBeVisible({ timeout: 25_000 });
  const browse = page.getByTestId('app-home-browse-sessions');
  if (await browse.isVisible().catch(() => false)) {
    await browse.click();
  }
  await expect(page.getByTestId('app-sessions-surface')).toBeVisible();
  await page.getByTestId('create-session').click();
  const createPage = page.getByTestId('app-create-session-page');
  await expect(createPage).toBeVisible();
  const name = prefix + '-' + Date.now();
  await createPage.locator('#name').fill(name);
  await createPage.getByTestId('create-session-submit').click();
  const sheet = page.getByTestId('app-attach-sheet');
  await expect(sheet).toBeVisible({ timeout: 20_000 });
  // Files needs the direct Agent transport; select P2P explicitly instead of
  // relying on the saved/auto preference.
  await page.getByTestId('app-attach-settings-entry').click();
  const settings = page.getByTestId('app-attach-settings-page');
  await expect(settings).toBeVisible();
  await settings.getByRole('button', { name: /^P2P\b/ }).click();
  await page.getByTestId('app-attach-settings-submit').click();
  await expect(sheet).toBeVisible();
  const confirm = page.getByTestId('app-attach-confirm');
  await expect(confirm).toBeEnabled({ timeout: 30_000 });
  await confirm.click();
  await expect(sheet).not.toBeVisible({ timeout: 10_000 });
  await expect(page.getByTestId('terminal-surface')).toBeVisible({ timeout: 30_000 });
  await expect(page.getByTestId('terminal-connecting')).toBeHidden({ timeout: 30_000 });
  await waitForQuiet(page, expect);
  await command(page, 'unsetopt SET_TITLE 2>/dev/null || true');
  await waitForQuiet(page, expect);
  await command(page, "printf '%s\\n' '__3187_SHELL_READY__'");
  await expectMarkerWithRecovery(
    page, expect,
    async () => (await readBuffer(page)).includes('__3187_SHELL_READY__'),
    async () => {
      await command(page, 'unsetopt SET_TITLE 2>/dev/null || true');
      await waitForQuiet(page, expect);
      await command(page, "printf '%s\\n' '__3187_SHELL_READY__'");
    },
  );
  await waitForQuiet(page, expect);
  return name;
}

let commandCounter = 0;

/**
 * Wait until the terminal has stopped changing.
 *
 * The local runner's zsh repaints its prompt and line editor asynchronously.
 * Sending the next command into that repaint makes zLE merge the typed line
 * with command output in the visible buffer — the product would then parse a
 * token the user never produced. Waiting for quiet before each write keeps the
 * screen (and therefore the parser's input) honest.
 */
async function waitForQuiet(page, expect, quietMs = 500, timeoutMs = 20_000) {
  let last = null;
  let since = Date.now();
  await expect.poll(async () => {
    const state = await readTerminalState(page);
    const text = state.text ?? '';
    // An empty buffer is not a settled shell: on attach there is a window
    // before zsh paints its first prompt in which "quiet" would be a lie.
    if (text.trim() === '') {
      return false;
    }
    if (text !== last) {
      last = text;
      since = Date.now();
      return false;
    }
    return Date.now() - since >= quietMs;
  }, { timeout: timeoutMs, intervals: [100] }).toBe(true);
}

/**
 * Run a shell command and wait for a fresh completion line.
 *
 * Waiting on the command text itself would pass on the tty echo; a unique
 * marker must appear twice (typed command echo + produced output).
 */
async function runLine(page, expect, text) {
  await waitForQuiet(page, expect);
  commandCounter += 1;
  const marker = '__3187_DONE_' + commandCounter + '__';
  await command(page, text);
  await command(page, "printf '%s\\n' '" + marker + "'");
  await expectMarkerWithRecovery(
    page, expect,
    async () => (await countInBuffer(page, marker)) >= 2,
    async () => {
      await command(page, text);
      await command(page, "printf '%s\\n' '" + marker + "'");
    },
  );
  await waitForQuiet(page, expect);
}

/** Print a reference and wait until its output line exists (not just echo). */
async function printReference(page, expect, reference) {
  await waitForQuiet(page, expect);
  commandCounter += 1;
  const marker = '__3187_REF_' + commandCounter + '__';
  // The leading space is deliberate: a shell that emits an SCO `ESC k` title
  // leaks its payload as visible text, and without a separator the command's
  // first word would fuse with the reference (e.g. `printftarget.py`). The
  // product's matcher already accepts a whitespace boundary.
  //
  // Completion is proven by a short marker command, not by counting the
  // reference: a long absolute path makes the typed echo wrap, so only the
  // produced output line contains the token contiguously.
  await command(page, "printf ' %s\\n' '" + reference + "'");
  await command(page, "printf '%s\\n' '" + marker + "'");
  await expectMarkerWithRecovery(
    page, expect,
    async () => (await countInBuffer(page, marker)) >= 2,
    async () => {
      await command(page, "printf ' %s\\n' '" + reference + "'");
      await command(page, "printf '%s\\n' '" + marker + "'");
    },
  );
  await waitForQuiet(page, expect);
}

/**
 * The screen coordinates of the newest visible occurrence of `needle`.
 *
 * Coordinates come from xterm's own cell box, so wide characters, padding and
 * the Experience inset cannot shift the click off the drawn text.
 */
async function referencePoint(page, needle) {
  return page.evaluate((text) => {
    const xterms = Array.from(document.querySelectorAll('.xterm')).filter((element) => {
      const rect = element.getBoundingClientRect();
      return rect.width > 0 && rect.height > 0;
    });
    if (xterms.length !== 1) {
      throw new Error('expected exactly one visible xterm, found ' + xterms.length);
    }
    const xterm = xterms[0];
    const term = xterm.parentElement.xtermInstance;
    if (!term) {
      throw new Error('xterm instance missing');
    }
    const buffer = term.buffer.active;
    // The matcher reads *logical* lines (wrapped continuations joined), so a
    // long path can be underlined across several physical rows. Find it in the
    // same joined text, then map the start back to its physical cell.
    const logical = [];
    for (let start = 0; start < buffer.length;) {
      let end = start;
      while (
        end + 1 < buffer.length &&
        buffer.getLine(end + 1)?.isWrapped === true
      ) {
        end += 1;
      }
      const parts = [];
      for (let index = start; index <= end; index += 1) {
        parts.push(buffer.getLine(index)?.translateToString() ?? '');
      }
      logical.push({ start, end, text: parts.join('') });
      start = end + 1;
    }
    for (let index = logical.length - 1; index >= 0; index -= 1) {
      const entry = logical[index];
      const found = entry.text.lastIndexOf(text);
      if (found < 0) continue;
      let remaining = found;
      for (let physical = entry.start; physical <= entry.end; physical += 1) {
        const lineText = buffer.getLine(physical)?.translateToString() ?? '';
        if (remaining >= lineText.length) {
          remaining -= lineText.length;
          continue;
        }
        const row = physical - buffer.viewportY;
        if (row < 0 || row >= term.rows) break;
        const screen = xterm.querySelector('.xterm-screen') || xterm;
        const rect = screen.getBoundingClientRect();
        const cellWidth = rect.width / term.cols;
        const cellHeight = rect.height / term.rows;
        return {
          x: rect.left + (remaining + 0.5) * cellWidth,
          y: rect.top + (row + 0.5) * cellHeight,
          left: rect.left,
          cellWidth,
          text: entry.text,
        };
      }
    }
    throw new Error('reference not found in the visible terminal: ' + text);
  }, needle);
}

// #4796: a P2P transport loss between the click and the handoff's file read
// surfaces through the product's own reason strings. These are the reasons
// that mean "the Files source could not be reached", not "the reference is
// missing, ambiguous or a directory"; only the former may be re-issued once
// after the link is back. The negative #3187/#3414 expectations keep their
// exact failure contract.
const TRANSIENT_SOURCE_LOSS_REASONS = [
  'Files source may be unavailable',
  'Could not determine the Session',
  'connection to the agent was interrupted',
];

function isTransientSourceLoss(reason) {
  const text = String(reason ?? '');
  return TRANSIENT_SOURCE_LOSS_REASONS.some((fragment) => text.includes(fragment));
}

/** What the Files handoff currently shows for one Experience. */
async function filesHandoffState(page, experience) {
  return page.evaluate((kind) => {
    const testId = kind === 'app' ? 'files-app-handoff-error' : 'files-web-handoff-error';
    const error = document.querySelector('[data-testid="' + testId + '"]');
    const refError = document.querySelector('[data-testid="reference-files-error"]');
    const editors = Array.from(document.querySelectorAll('.cm-editor')).filter((element) => {
      const rect = element.getBoundingClientRect();
      return rect.width > 0 && rect.height > 0;
    });
    const handoffText = error ? (error.textContent || '') : null;
    const refErrorVisible = Boolean(refError && (
      typeof refError.checkVisibility === 'function'
        ? refError.checkVisibility()
        : refError.getBoundingClientRect().height > 0
    ));
    const refErrorText = refErrorVisible ? (refError.textContent || '') : null;
    return {
      // Visible editors are the positive result; the total is used only to
      // reject a recovery that would inherit an older selection.
      editors: editors.length,
      allEditors: document.querySelectorAll('.cm-editor').length,
      error: handoffText || refErrorText || null,
    };
  }, experience);
}

/**
 * Wait for the handoff a positive activation can settle as: the visible editor
 * or a visible failure. A deliberately injected loss can also establish
 * that Workspace briefly showed its unavailable view. Pending alone never
 * qualifies for a retry.
 */
async function waitForFilesHandoff(page, expect, experience, timeoutMs, observedInjectedSourceLoss) {
  let outcome = 'pending';
  let reason = null;
  await expect.poll(async () => {
    const state = await filesHandoffState(page, experience);
    reason = state.error;
    if (state.editors > 0) {
      outcome = 'editor';
    } else if (state.error) {
      outcome = 'error';
    } else if (await observedInjectedSourceLoss?.()) {
      outcome = 'source-loss';
    } else {
      outcome = 'pending';
    }
    return outcome;
  }, { timeout: timeoutMs, intervals: [100] }).not.toBe('pending');
  return { outcome, reason };
}

/**
 * Recover one activation that was refused because the Agent transport dropped
 * before its file read. The observation is the product's source-unavailable
 * reason; a missing/directory/ambiguous reference is never retried. After the
 * link is usable again the reference is printed on the recovered transport and
 * the same real click is issued exactly once.
 *
 * A previous handoff message can outlive the surface it belonged to (the Files
 * pane stays mounted behind the Terminal), so the second result is only
 * awaited as the editor. The activation itself must have started clean — see
 * `activateReference`.
 */
async function recoverTransientSourceLoss(page, expect, needle, options) {
  const experience = options.experience ?? 'web';
  const surfaceTimeoutMs = options.surfaceTimeoutMs ?? 5_000;
  const first = await waitForFilesHandoff(
    page, expect, experience, surfaceTimeoutMs, options.observedInjectedSourceLoss,
  );
  if (first.outcome === 'editor') return false;
  if (first.outcome === 'error' && !isTransientSourceLoss(first.reason)) {
    throw new Error('file reference failed for a non-transport reason: ' + first.reason);
  }

  await returnToTerminal(page, expect, experience);
  await expect.poll(async () => {
    const visible = await page.getByTestId('terminal-surface').isVisible().catch(() => false);
    if (!visible) return false;
    // '' means the attribute is not mounted yet; it is not a ready link.
    const state = await terminalStreamState(page);
    return state === 'synchronized' || state === 'degraded-live';
  }, { timeout: 30_000, intervals: [100] }).toBe(true);
  await waitForQuiet(page, expect);
  // A recovered transport may not replay unproven history, so the reference is
  // printed again instead of assumed to still be in the buffer.
  await printReference(page, expect, needle);
  await activateReference(page, needle, { touch: options.touch === true, experience, expect });
  try {
    await expect.poll(async () => {
      const state = await filesHandoffState(page, experience);
      return state.editors > 0;
    }, { timeout: surfaceTimeoutMs, intervals: [100] }).toBe(true);
  } catch {
    const state = await filesHandoffState(page, experience);
    throw new Error('file reference did not recover after the transport loss: '
      + (state.error ?? 'no editor appeared'));
  }
  return true;
}

async function resolveExperience(page, explicit) {
  if (explicit) return explicit;
  const isApp = await page.evaluate(() => {
    if (window.location.href.includes('experience=app')) return true;
    return Boolean(document.querySelector('[data-experience="app"]'));
  }).catch(() => false);
  return isApp ? 'app' : 'web';
}

async function settleReferenceOpenOrLoss(page, expect, openBtn, options) {
  if (options.recoverSourceLoss && typeof expect?.poll === 'function') {
    let outcome = 'pending';
    await expect.poll(async () => {
      if (await openBtn.isEnabled().catch(() => false)) {
        outcome = 'enabled';
        return outcome;
      }
      const refError = page.getByTestId('reference-files-error');
      if (await refError.isVisible().catch(() => false)) {
        outcome = 'error';
        return outcome;
      }
      if (await options.observedInjectedSourceLoss?.()) {
        outcome = 'source-loss';
        return outcome;
      }
      return 'pending';
    }, { timeout: 10_000, intervals: [100] }).not.toBe('pending');
    if (outcome === 'enabled') {
      await openBtn.click();
    }
    return;
  }
  if (expect) {
    await expect(openBtn).toBeEnabled({ timeout: 10_000 });
  }
  await openBtn.click();
}

async function tapPoint(page, point) {
  await page.evaluate(({ x, y }) => {
    const target = document.elementFromPoint(x, y);
    if (!(target instanceof Element)) {
      throw new Error('no element at ' + x + ',' + y);
    }
    const touch = new Touch({ identifier: 1, target, clientX: x, clientY: y });
    target.dispatchEvent(new TouchEvent('touchstart', {
      touches: [touch],
      targetTouches: [touch],
      changedTouches: [touch],
      bubbles: true,
      cancelable: true,
    }));
    target.dispatchEvent(new TouchEvent('touchend', {
      touches: [],
      targetTouches: [],
      changedTouches: [touch],
      bubbles: true,
      cancelable: true,
    }));
  }, { x: point.x, y: point.y });
}

async function activateReference(page, needle, options = {}) {
  const experience = await resolveExperience(page, options.experience);
  const expect = options.expect;
  // Recovery attributes its observation to *this* activation, so it requires a
  // clean Files state: no pending handoff failure and no editor left from an
  // earlier selection. The terminal-io cases that opt in start from a fresh
  // Session; a caller with a prior selection would otherwise misread it.
  const baseline = options.recoverSourceLoss
    ? await filesHandoffState(page, experience)
    : null;
  if (baseline && (baseline.error || baseline.allEditors > 0)) {
    throw new Error(
      'recoverSourceLoss requires a clean Files handoff state; found: '
      + (baseline.error ?? baseline.allEditors + ' existing editor(s)'),
    );
  }
  const point = await referencePoint(page, needle);
  if (options.touch || experience === 'app') {
    // #4877 SC-06: App uses Capsule + -> References -> reference -> Picker -> Files -> Open in Files.
    // Direct tap on Terminal text must never navigate.
    await tapPoint(page, point);
    await page.waitForTimeout(200);
    await page.getByTestId('capsule-capability-more').click();
    const row = page
      .getByTestId('capsule-capability-picker-references')
      .or(page.getByTestId('capsule-context-item-references'));
    await row.first().waitFor({ state: 'visible', timeout: 10_000 });
    await row.first().click();
    const peek = page.getByTestId('terminal-references-peek');
    await peek.waitFor({ state: 'visible', timeout: 10_000 });
    await peek.getByRole('button').filter({ hasText: needle.split(':')[0] }).first().click();
    await peek.getByTestId('terminal-reference-option-files').click();
    const openBtn = peek.getByTestId('reference-files-open');
    await openBtn.waitFor({ state: 'visible', timeout: 10_000 });
    if (options.expectBlocked) {
      return point;
    }
    await settleReferenceOpenOrLoss(page, expect, openBtn, options);
  } else {
    // #4877 SC-04: Web direct click never navigates; hover opens Nession Picker -> Files -> Open in Files.
    await page.mouse.move(point.x - 1, point.y);
    await page.mouse.move(point.x, point.y);
    await page.waitForTimeout(420);
    const popover = page.getByTestId('terminal-reference-popover');
    await popover.waitFor({ state: 'visible', timeout: 10_000 });
    await popover.getByTestId('terminal-reference-option-files').click();
    const openBtn = popover.getByTestId('reference-files-open');
    await openBtn.waitFor({ state: 'visible', timeout: 10_000 });
    if (options.expectBlocked) {
      return point;
    }
    await settleReferenceOpenOrLoss(page, expect, openBtn, options);
  }
  if (options.recoverSourceLoss) {
    if (typeof expect?.poll !== 'function') {
      throw new Error('recoverSourceLoss requires the Playwright expect object');
    }
    await recoverTransientSourceLoss(page, expect, needle, { ...options, experience });
  }
  return point;
}

async function readEditor(page) {
  return page.evaluate(() => {
    const editors = Array.from(document.querySelectorAll('.cm-editor')).filter((element) => {
      const rect = element.getBoundingClientRect();
      return rect.width > 0 && rect.height > 0;
    });
    if (editors.length === 0) {
      return { count: 0 };
    }
    if (editors.length > 1) {
      return { count: editors.length };
    }
    const editor = editors[0];
    const content = editor.querySelector('.cm-content');
    const active = editor.querySelector('.cm-activeLine');
    return {
      count: 1,
      line: Number(editor.getAttribute('data-selection-line')),
      column: Number(editor.getAttribute('data-selection-column')),
      activeLineText: active ? active.textContent : null,
      text: content ? content.textContent : '',
      marker: editor.getAttribute('data-3187-editor-instance'),
    };
  });
}

function expectEditorAt(page, expect, expected) {
  return expect.poll(async () => readEditor(page), { timeout: 20_000 }).toMatchObject(expected);
}

async function markEditor(page) {
  await page.evaluate(() => {
    const editor = Array.from(document.querySelectorAll('.cm-editor')).find((element) => {
      const rect = element.getBoundingClientRect();
      return rect.width > 0 && rect.height > 0;
    });
    if (!editor) throw new Error('visible editor missing');
    editor.setAttribute('data-3187-editor-instance', 'original');
  });
}

async function expectFilesSurface(page, expect, experience) {
  if (experience === 'app') {
    await expect(page.getByTestId('app-page-header')).toBeVisible();
    await expect(page.getByTestId('app-page-back')).toBeVisible();
  } else {
    await expect(page.getByTestId('file-workspace')).toBeVisible();
    await expect(page.getByTestId('files-web-layout')).toBeVisible();
  }
  await expect(page.locator('.cm-editor')).toBeVisible();
}

/** Return from Files to the still-mounted Terminal. */
async function returnToTerminal(page, expect, experience) {
  const appBack = page.getByTestId('app-page-back');
  const openTerminal = page.getByTestId('surface-action-open-terminal');
  const popoverClose = page.getByTestId('terminal-reference-close');
  const peekDismiss = page.getByTestId('capsule-capability-dismiss');

  if (experience === 'app' && await appBack.isVisible().catch(() => false)) {
    for (let attempt = 0; attempt < 4; attempt += 1) {
      if (!(await appBack.isVisible().catch(() => false))) break;
      await appBack.click();
      await page.waitForTimeout(300);
    }
    await expect(page.getByTestId('app-page-header')).toHaveCount(0);
  } else if (experience !== 'app' && await openTerminal.isVisible().catch(() => false)) {
    await openTerminal.click();
  } else if (await popoverClose.isVisible().catch(() => false)) {
    await popoverClose.click();
  } else if (await peekDismiss.isVisible().catch(() => false)) {
    await peekDismiss.click();
  }
  await expect(page.getByTestId('terminal-surface')).toBeVisible();
}

async function readTerminalState(page) {
  return page.evaluate(() => {
    const visible = Array.from(document.querySelectorAll('.xterm')).filter((element) => {
      const rect = element.getBoundingClientRect();
      return rect.width > 0 && rect.height > 0;
    });
    if (visible.length !== 1) return { xtermCount: visible.length, text: null };
    const xterm = visible[0];
    const term = xterm.parentElement.xtermInstance;
    if (!term) return { xtermCount: 1, text: null };
    const buffer = term.buffer.active;
    const lines = [];
    for (let index = 0; index < buffer.length; index += 1) {
      const line = buffer.getLine(index);
      if (line) lines.push(line.translateToString());
    }
    return {
      xtermCount: document.querySelectorAll('.xterm').length,
      instanceMarker: xterm.getAttribute('data-3187-terminal-instance'),
      text: lines.join('\n'),
      viewportY: buffer.viewportY,
      scrollTop: xterm.querySelector('.xterm-viewport')?.scrollTop ?? 0,
    };
  });
}

async function markTerminal(page) {
  await page.evaluate(() => {
    const xterm = Array.from(document.querySelectorAll('.xterm')).find((element) => {
      const rect = element.getBoundingClientRect();
      return rect.width > 0 && rect.height > 0;
    });
    if (!xterm) throw new Error('visible xterm missing');
    xterm.setAttribute('data-3187-terminal-instance', 'original');
  });
}

async function terminalScreenCenter(page) {
  return page.evaluate(() => {
    const xterm = Array.from(document.querySelectorAll('.xterm')).find((element) => {
      const rect = element.getBoundingClientRect();
      return rect.width > 0 && rect.height > 0;
    });
    if (!xterm) throw new Error('visible xterm missing');
    const screen = xterm.querySelector('.xterm-screen') || xterm;
    const rect = screen.getBoundingClientRect();
    return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
  });
}

async function scrollTerminal(page, deltaY) {
  const point = await terminalScreenCenter(page);
  await page.mouse.move(point.x, point.y);
  await page.mouse.wheel(0, deltaY);
}

module.exports = {
  SHELL_READY,
  attachExisting,
  activateReference,
  expectEditorAt,
  expectFilesSurface,
  expectMarkerWithRecovery,
  markEditor,
  markTerminal,
  openAppShell,
  openShell,
  printReference,
  readEditor,
  readTerminalState,
  referencePoint,
  returnToTerminal,
  runLine,
  scrollTerminal,
  seedTerminalFiles,
  waitForQuiet,
};
