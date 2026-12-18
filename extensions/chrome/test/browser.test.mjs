import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import { cp, mkdir, mkdtemp, readFile, readdir, realpath, rm, symlink, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { isAbsolute, join, resolve } from "node:path";
import { test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import { promisify } from "node:util";
import { chromium } from "playwright";

const exec = promisify(execFile);
const identityFile = new URL("../../../crates/nession-chrome-bridge/assets/identities.json", import.meta.url);
const { release } = JSON.parse(await readFile(identityFile, "utf8"));
const quiet = { timeout: 12_000 };

async function until(assertion) {
  const deadline = Date.now() + quiet.timeout;
  for (;;) {
    try {
      return await assertion();
    } catch (error) {
      if (Date.now() >= deadline) throw error;
      await sleep(50);
    }
  }
}

test("real Agent and installed host pair two disposable Chrome profiles and revoke debugger access", { timeout: 100_000 }, async (t) => {
  const executablePath = process.env.NESSION_CHROME_FIXTURE_EXECUTABLE;
  if (executablePath !== undefined) {
    assert.ok(isAbsolute(executablePath), "Chrome fixture executable must be an absolute path");
  }
  const root = await mkdtemp(join(await realpath(tmpdir()), "nx-"));
  const cli = resolve(process.env.NESSION_CHROME_TEST_CLI ?? "../../target/debug/nession");
  const agent = resolve(process.env.NESSION_CHROME_TEST_AGENT ?? "../../target/debug/nession-agent");
  const tmux = (await exec("/usr/bin/which", ["tmux"])).stdout.trim();
  const runtime = join(root, "r");
  const home = join(root, "n");
  const executableDir = join(root, "bin");
  const tmuxSocket = join(runtime, "tmux.sock");
  await Promise.all([mkdir(home, { mode: 0o700 }), mkdir(runtime, { mode: 0o700 }), mkdir(executableDir)]);
  await symlink(tmux, join(executableDir, "tmux"));
  const config = join(root, "agent.toml");
  const fixtureToken = randomUUID();
  await writeFile(config, [
    'agent_id = "chrome-fixture"',
    'display_name = "Disposable Chrome Agent"',
    'server_url = ""',
    'auth_token = ""',
    'listen_address = "127.0.0.1:0"',
    "disable_address_autodetect = true",
    `agent_token = ${JSON.stringify(fixtureToken)}`,
    `default_working_dir = ${JSON.stringify(root)}`,
    `tmux_socket_path = ${JSON.stringify(tmuxSocket)}`,
    'attach_mode = "plain"',
    "",
  ].join("\n"), { mode: 0o600 });
  const env = {
    PATH: `${executableDir}:/usr/bin:/bin`,
    LANG: "C",
    NESSION_HOME: home,
    NESSION_RUNTIME_DIR: runtime,
    NESSION_NO_UPDATE_CHECK: "1",
  };
  const command = (...args) => exec(cli, ["chrome", ...args], { cwd: root, env, timeout: 5_000 });
  const contexts = [];
  let daemon;
  let http;
  async function stopAgent() {
    if (!daemon || daemon.exitCode !== null || daemon.signalCode !== null) return;
    const exit = once(daemon, "exit");
    daemon.kill("SIGTERM");
    const force = setTimeout(() => daemon.kill("SIGKILL"), 5_000);
    try {
      await exit;
    } finally {
      clearTimeout(force);
    }
  }
  t.after(async () => {
    try {
      for (const context of contexts) await context.close();
      await stopAgent();
      if (http) await new Promise((done) => http.close(done));
      await exec(tmux, ["-S", tmuxSocket, "kill-server"], { cwd: root, env }).catch(() => {});
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });
  async function startAgent() {
    daemon = spawn(agent, [config], { cwd: root, env, stdio: ["ignore", "ignore", "pipe"] });
    let errors = "";
    daemon.stderr.setEncoding("utf8");
    daemon.stderr.on("data", (chunk) => { errors = (errors + chunk).slice(-3000); });
    let spawnError;
    daemon.once("error", (error) => { spawnError = error; });
    await until(async () => {
      assert.equal(spawnError, undefined);
      assert.equal(daemon.exitCode, null, errors.replaceAll(fixtureToken, "[fixture-token]") || "disposable Agent exited before its native endpoint was ready");
      assert.match((await command("status", "--chrome-data-dir", join(root, "unused"))).stdout, /Local Agent Disposable Chrome Agent/);
    });
  }

  const extension = join(root, "ext");
  await cp("dist", extension, { recursive: true });
  const manifest = JSON.parse(await readFile(join(extension, "manifest.json")));
  assert.deepEqual(manifest.permissions, ["activeTab", "debugger", "nativeMessaging", "storage"]);
  assert.equal(manifest.host_permissions, undefined);
  assert.equal(manifest.key, release.public_key);

  await startAgent();
  http = createServer((_request, response) => response.end("Disposable Chrome fixture"));
  http.listen(0, "127.0.0.1");
  await once(http, "listening");
  const url = `http://127.0.0.1:${http.address().port}`;

  async function triggerToolbar(context, page) {
    await page.bringToFront();
    const browser = await context.browser().newBrowserCDPSession();
    try {
      const { targetInfos } = await browser.send("Target.getTargets", {
        filter: [{ type: "tab" }, { exclude: true }],
      });
      const target = targetInfos.find((entry) => entry.url === page.url());
      assert.ok(target, "no disposable Chrome tab target");
      await browser.send("Extensions.triggerAction", { id: release.id, targetId: target.targetId });
    } finally {
      await browser.detach();
    }
  }

  async function profile(name) {
    const data = join(root, name);
    const installArgs = ["install", "--chrome-data-dir", data, "--extension-dir", extension];
    const installed = await command(...installArgs);
    assert.match(installed.stdout, new RegExp(release.id));
    assert.equal((await command(...installArgs)).stdout, installed.stdout);
    const registration = JSON.parse(await readFile(join(data, "NativeMessagingHosts", release.host + ".json")));
    assert.deepEqual(registration.allowed_origins, [`chrome-extension://${release.id}/`]);
    const context = await chromium.launchPersistentContext(data, {
      channel: "chromium", executablePath, headless: true, chromiumSandbox: true,
      args: ["--enable-unsafe-extension-debugging", `--disable-extensions-except=${extension}`, `--load-extension=${extension}`],
    });
    contexts.push(context);
    context.setDefaultTimeout(quiet.timeout);
    context.setDefaultNavigationTimeout(quiet.timeout);
    const page = context.pages()[0] ?? await context.newPage();
    await page.goto(url);
    await triggerToolbar(context, page);
    const popup = await context.newPage();
    await popup.goto(`chrome-extension://${release.id}/popup.html`);
    await page.bringToFront();
    return { context, page, popup, data };
  }

  async function pair(popup, alias, nonce) {
    await popup.getByLabel("Profile alias").fill(alias);
    await popup.getByLabel("Code approved on the local Agent").fill(nonce);
    await popup.getByRole("button", { name: "Pair profile" }).click();
  }

  async function debuggerAttached(popup, targetUrl, expected) {
    await until(async () => {
      const result = await popup.evaluate(async (pageUrl) => {
        const tab = (await chrome.debugger.getTargets()).find((target) => target.url === pageUrl);
        if (tab?.tabId === undefined) return false;
        try {
          // getTargets().attached also counts Playwright's own debugger. This
          // fixed, fixture-only read requires the extension's attachment.
          await chrome.debugger.sendCommand({ tabId: tab.tabId }, "Page.getFrameTree");
          return true;
        } catch {
          return false;
        }
      }, targetUrl);
      assert.equal(result, expected);
    });
  }

  let a = await profile("profile-a");
  const b = await profile("profile-b");
  await a.popup.getByText("This profile is ready to pair.").waitFor(quiet);
  await pair(a.popup, "Profile A", "incorrect_fixture_approval_code_000");
  await a.popup.getByText("The local Agent denied permission.", { exact: false }).waitFor(quiet);
  const code = (await command("pair")).stdout.trim();
  await pair(a.popup, "Profile A", code);
  await a.popup.getByText("Profile paired.").waitFor(quiet);

  await b.popup.getByText("This profile is ready to pair.").waitFor(quiet);
  await pair(b.popup, "Profile B", code);
  await b.popup.getByText("The local Agent denied permission.", { exact: false }).waitFor(quiet);
  await pair(b.popup, "Profile B", (await command("pair")).stdout.trim());
  await b.popup.getByText("Profile paired.").waitFor(quiet);

  const instances = join(home, "agent", "plugins", "chrome", "instances");
  const records = await Promise.all((await readdir(instances)).map(async (dir) =>
    JSON.parse(await readFile(join(instances, dir, "instance.json")))));
  assert.equal(records.length, 2);
  assert.equal(new Set(records.map((record) => record.source.profile_id)).size, 2);
  assert.equal(new Set(records.map((record) => record.id)).size, 2);

  let mode = a.popup.getByLabel("Tab access");
  await debuggerAttached(a.popup, url + "/", false);
  await mode.selectOption("read_only", quiet);
  await debuggerAttached(a.popup, url + "/", true);
  await debuggerAttached(b.popup, url + "/", false);
  await mode.selectOption("interactive", quiet);
  await until(async () => assert.equal(await mode.inputValue(), "interactive"));
  await a.popup.getByRole("button", { name: "Revoke all" }).click(quiet);
  await debuggerAttached(a.popup, url + "/", false);

  await mode.selectOption("interactive", quiet);
  await debuggerAttached(a.popup, url + "/", true);
  const nextUrl = url + "/new-document";
  await a.page.goto(nextUrl);
  await until(async () => assert.equal(await mode.inputValue(), "not_shared"));
  await debuggerAttached(a.popup, nextUrl, false);
  await mode.selectOption("read_only", quiet);
  await debuggerAttached(a.popup, nextUrl, true);

  await stopAgent();
  await a.popup.getByText("Local Agent offline.", { exact: false }).waitFor(quiet);
  await debuggerAttached(a.popup, nextUrl, false);
  await startAgent();
  await a.popup.getByText("Profile paired.").waitFor(quiet);
  await b.popup.getByText("Profile paired.").waitFor(quiet);
  await until(async () => assert.equal(await mode.inputValue(), "not_shared"));

  await mode.selectOption("read_only", quiet);
  await debuggerAttached(a.popup, nextUrl, true);
  const chromeExtensions = await a.context.newPage();
  await chromeExtensions.goto("chrome://extensions");
  await chromeExtensions.locator("#devMode").click(quiet);
  const popupClosed = a.popup.waitForEvent("close", quiet);
  await chromeExtensions.locator(`extensions-item[id="${release.id}"]`)
    .locator("#dev-reload-button").click(quiet);
  await popupClosed;
  await chromeExtensions.close();
  a.popup = await a.context.newPage();
  await until(() => a.popup.goto(`chrome-extension://${release.id}/popup.html`, { timeout: 2_000 }));
  await triggerToolbar(a.context, a.page);
  mode = a.popup.getByLabel("Tab access");
  await a.popup.getByText("Profile paired.").waitFor(quiet);
  await debuggerAttached(a.popup, nextUrl, false);
  await until(async () => assert.equal(await mode.inputValue(), "not_shared"));
  await mode.selectOption("read_only", quiet);
  await debuggerAttached(a.popup, nextUrl, true);

  assert.equal(await a.page.textContent("body"), "Disposable Chrome fixture");
  await a.context.close();
  a = await profile("profile-a");
  mode = a.popup.getByLabel("Tab access");
  await a.popup.getByText("Profile paired.").waitFor(quiet);
  await debuggerAttached(a.popup, url + "/", false);
  await until(async () => assert.equal(await mode.inputValue(), "not_shared"));

  await a.popup.getByRole("button", { name: "Unpair profile" }).click(quiet);
  await a.popup.getByText("This profile is ready to pair.").waitFor(quiet);
  assert.equal(await a.page.textContent("body"), "Disposable Chrome fixture");

  await b.page.goto("chrome://version");
  await b.popup.getByText("This page cannot be shared.").waitFor(quiet);
  assert.equal(await b.popup.getByLabel("Tab access").isDisabled(), true);
  await command("uninstall", "--chrome-data-dir", a.data);
  assert.match((await command("status", "--chrome-data-dir", a.data)).stdout, /native host is not installed/);
  assert.match((await command("status", "--chrome-data-dir", b.data)).stdout, new RegExp(release.id));
});
