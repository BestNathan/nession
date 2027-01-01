import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import { cp, mkdir, mkdtemp, readFile, readdir, realpath, rm, symlink, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import { createServer as createNetServer } from "node:net";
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

test("real Agent and installed host pair two disposable Chrome profiles and revoke debugger access", { timeout: 170_000 }, async (t) => {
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

  const releaseFixture = process.env.NESSION_CHROME_TEST_RELEASES
    ? JSON.parse(await readFile(process.env.NESSION_CHROME_TEST_RELEASES, "utf8")) : undefined;
  function releaseArgs(record) {
    assert.ok(isAbsolute(record.directory));
    assert.match(record.metadata_sha256, /^[0-9a-f]{64}$/);
    return ["--bundle-dir", record.directory, "--metadata-sha256", record.metadata_sha256];
  }

  async function profile(name) {
    const data = join(root, name);
    const managed = releaseFixture && name === "profile-a";
    const installArgs = ["install", "--chrome-data-dir", data, ...(managed
      ? releaseArgs(releaseFixture.initial) : ["--extension-dir", extension])];
    const installed = await command(...installArgs);
    assert.match(installed.stdout, new RegExp(release.id));
    assert.equal((await command(...installArgs)).stdout, installed.stdout);
    const registration = JSON.parse(await readFile(join(data, "NativeMessagingHosts", release.host + ".json")));
    assert.deepEqual(registration.allowed_origins, [`chrome-extension://${release.id}/`]);
    const loadPath = managed ? installed.stdout.match(/^Load unpacked: (.+)$/m)?.[1] : extension;
    assert.ok(loadPath && isAbsolute(loadPath), "expected absolute unpacked extension path");
    const context = await chromium.launchPersistentContext(data, {
      channel: "chromium", executablePath, headless: true, chromiumSandbox: true,
      args: ["--enable-unsafe-extension-debugging", `--disable-extensions-except=${loadPath}`, `--load-extension=${loadPath}`],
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

  // Remote background access opt-in defaults OFF (#5712/#5767) and allowlist toggles cleanly
  const remoteOptIn = a.popup.getByLabel("Allow AI to use this browser remotely");
  const defaultProfile = a.popup.getByLabel("Default profile for browser tasks");
  const allowlistToggle = a.popup.getByLabel("Restrict to allowed domains");
  assert.equal(await remoteOptIn.isChecked(), false);
  assert.equal(await defaultProfile.isChecked(), false);
  assert.equal(await defaultProfile.isDisabled(), true);
  assert.equal(await allowlistToggle.isChecked(), false);
  assert.equal(await allowlistToggle.isDisabled(), true);
  await a.popup.getByText("Manual sharing only. Remote background tabs disabled.").waitFor(quiet);
  await remoteOptIn.check(quiet);
  await until(async () => assert.equal(await remoteOptIn.isChecked(), true));
  await until(async () => assert.equal(await defaultProfile.isDisabled(), false));
  await until(async () => assert.equal(await allowlistToggle.isDisabled(), false));
  await a.popup.getByText("Remote background access enabled · Owned tabs: 0 · All http/https domains allowed").waitFor(quiet);
  await defaultProfile.check(quiet);
  await until(async () => assert.equal(await defaultProfile.isChecked(), true));
  await allowlistToggle.check(quiet);
  await until(async () => assert.equal(await allowlistToggle.isChecked(), true));
  await a.popup.getByPlaceholder("github.com").fill("GitHub.com");
  await a.popup.getByRole("button", { name: "Add" }).click(quiet);
  await a.popup.getByText("github.com", { exact: true }).waitFor(quiet);
  await a.popup.getByText("Remote background access enabled · Owned tabs: 0 · Allowed domains: 1").waitFor(quiet);
  await a.popup.getByRole("button", { name: "Remove github.com" }).click(quiet);
  await a.popup.getByText("No allowed domains yet.", { exact: false }).waitFor(quiet);
  await allowlistToggle.uncheck(quiet);
  await until(async () => assert.equal(await allowlistToggle.isChecked(), false));
  await remoteOptIn.uncheck(quiet);
  await until(async () => assert.equal(await remoteOptIn.isChecked(), false));
  await until(async () => assert.equal(await defaultProfile.isChecked(), false));
  await until(async () => assert.equal(await defaultProfile.isDisabled(), true));
  await a.popup.getByText("Manual sharing only. Remote background tabs disabled.").waitFor(quiet);
  // Turning off remote access must not break or detach existing manual tab sharing.
  await debuggerAttached(a.popup, url + "/", true);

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
  async function reloadAndRead(enableDeveloperMode) {
    const chromeExtensions = await a.context.newPage();
    await chromeExtensions.goto("chrome://extensions");
    if (enableDeveloperMode) await chromeExtensions.locator("#devMode").click(quiet);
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
  }
  if (releaseFixture) {
    const upgrade = await command("upgrade", "--no-reload", "--chrome-data-dir", a.data, ...releaseArgs(releaseFixture.upgrade));
    assert.match(upgrade.stdout, /Reload the extension/);
  }
  await reloadAndRead(true);
  if (releaseFixture) {
    const rollback = await command("rollback", "--no-reload", "--chrome-data-dir", a.data);
    assert.match(rollback.stdout, /Reload the extension/);
    await reloadAndRead(false);
    const status = (await command("status", "--chrome-data-dir", a.data)).stdout;
    const connected = status.match(/^Agent ([0-9.]+), connected Chrome profiles: ([1-9][0-9]*)$/m);
    assert.ok(connected);
    assert.match(status, new RegExp(release.id));
    console.log(JSON.stringify({ agent_version: connected[1], connected_profiles: Number(connected[2]),
      registered_extension_id: release.id, paired_after_rollback: true, read_after_reload: true }));
  }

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

  await verifyPairedExtensionBoundsAndClick5522({ cli, agent, tmux, executablePath });
  await verifyRemoteAuthOwnedTabFlow5712({ cli, agent, tmux, executablePath });
  await verifyHotReloadUpgradeRollback5872({ cli, agent, tmux, executablePath });
  await verifySelectOptionClearableTypeAndKeyboardParity5883({ cli, agent, tmux, executablePath });
});

async function reserveLocalPort() {
  const srv = createNetServer();
  srv.listen(0, "127.0.0.1");
  await once(srv, "listening");
  const { port } = srv.address();
  await new Promise((done) => srv.close(done));
  return port;
}

function parseMcpBody(text) {
  const trimmed = text.trim();
  if (trimmed.startsWith("{")) return JSON.parse(trimmed);
  for (const line of trimmed.split(/\r?\n/)) {
    if (line.startsWith("data:")) {
      const payload = line.slice(5).trim();
      if (payload.startsWith("{")) return JSON.parse(payload);
    }
  }
  throw new Error(`Unexpected MCP response: ${text.slice(0, 300)}`);
}

async function verifyPairedExtensionBoundsAndClick5522({ cli, agent, tmux, executablePath }) {
  const root = await mkdtemp(join(await realpath(tmpdir()), "nx5522-"));
  const runtime = join(root, "r");
  const home = join(root, "n");
  const executableDir = join(root, "bin");
  const tmuxSocket = join(runtime, "tmux.sock");
  await Promise.all([mkdir(home, { mode: 0o700 }), mkdir(runtime, { mode: 0o700 }), mkdir(executableDir)]);
  await symlink(tmux, join(executableDir, "tmux"));
  const agentPort = await reserveLocalPort();
  const config = join(root, "agent.toml");
  const fixtureToken = randomUUID();
  await writeFile(config, [
    'agent_id = "chrome-5522"',
    'display_name = "Paired Bounds Fixture Agent"',
    'server_url = ""',
    'auth_token = ""',
    `listen_address = "127.0.0.1:${agentPort}"`,
    "disable_address_autodetect = true",
    `agent_token = ${JSON.stringify(fixtureToken)}`,
    `default_working_dir = ${JSON.stringify(root)}`,
    `tmux_socket_path = ${JSON.stringify(tmuxSocket)}`,
    'attach_mode = "plain"',
    "",
    "[mcp]",
    "enabled = true",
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
  let context;
  let daemon;
  let http;
  const step = (label) => process.stderr.write(`[sc03-5712] ${label}\n`);
  try {
    const extension = join(root, "ext");
    await cp("dist", extension, { recursive: true });

    daemon = spawn(agent, [config], { cwd: root, env, stdio: ["ignore", "ignore", "pipe"] });
    let errors = "";
    daemon.stderr.setEncoding("utf8");
    daemon.stderr.on("data", (chunk) => { errors = (errors + chunk).slice(-3000); });
    await until(async () => {
      assert.equal(daemon.exitCode, null, errors.replaceAll(fixtureToken, "[fixture-token]") || "Agent exited early");
      assert.match((await command("status", "--chrome-data-dir", join(root, "unused"))).stdout, /Paired Bounds Fixture Agent/);
    });

    const semantics = await readFile(new URL("../../../crates/nession-chrome/tests/fixtures/semantic-page.html", import.meta.url), "utf8");
    const html = `<!doctype html>
<html>
<head><meta charset="utf-8"><title>Paired Bounds Page</title>
<style>
  body { margin: 0; height: 2200px; font-family: sans-serif; }
  #top-btn { position: absolute; left: 40px; top: 40px; width: 140px; height: 40px; }
  #pwd { position: absolute; left: 40px; top: 100px; width: 160px; height: 30px; }
  #vanish-btn { position: absolute; left: 220px; top: 40px; width: 120px; height: 40px; }
  #disabled-btn { position: absolute; left: 360px; top: 40px; width: 120px; height: 40px; }
  #frame { position: absolute; left: 40px; top: 180px; width: 320px; height: 140px; border: 1px solid #ccc; }
  #low-btn { position: absolute; left: 60px; top: 1500px; width: 160px; height: 44px; }
</style></head>
<body>
  <div id="top-count">0</div>
  <div id="iframe-count">0</div>
  <div id="low-count">0</div>
  <button id="top-btn" onclick="document.getElementById('top-count').textContent = String(Number(document.getElementById('top-count').textContent)+1)">Top Action</button>
  <input id="pwd" type="password" value="s3cr3t-pin-5522" aria-label="PIN" />
  <button id="vanish-btn" onclick="window.__vanishClicked=1">Vanish Action</button>
  <button id="disabled-btn" disabled>Disabled Action</button>
  <iframe id="frame" src="/frame"></iframe>
  <button id="low-btn" onclick="document.getElementById('low-count').textContent = String(Number(document.getElementById('low-count').textContent)+1)">Low Action</button>
${semantics}</body></html>`;
    const frameHtml = `<!doctype html>
<html><head><style>body{margin:0}#iframe-btn{position:absolute;left:24px;top:32px;width:140px;height:36px;}</style></head>
<body><button id="iframe-btn" onclick="parent.document.getElementById('iframe-count').textContent = String(Number(parent.document.getElementById('iframe-count').textContent)+1)">Iframe Action</button></body></html>`;

    http = createServer((req, res) => {
      res.setHeader("content-type", "text/html; charset=utf-8");
      res.end(req.url === "/frame" ? frameHtml : html);
    });
    http.listen(0, "127.0.0.1");
    await once(http, "listening");
    const baseUrl = `http://127.0.0.1:${http.address().port}`;

    const data = join(root, "profile-5522");
    await command("install", "--chrome-data-dir", data, "--extension-dir", extension);
    context = await chromium.launchPersistentContext(data, {
      channel: "chromium", executablePath, headless: true, chromiumSandbox: true,
      viewport: { width: 800, height: 600 },
      args: ["--enable-unsafe-extension-debugging", `--disable-extensions-except=${extension}`, `--load-extension=${extension}`],
    });
    context.setDefaultTimeout(quiet.timeout);
    const page = context.pages()[0] ?? await context.newPage();
    await page.goto(baseUrl + "/");
    await page.bringToFront();
    const browserCdp = await context.browser().newBrowserCDPSession();
    try {
      const { targetInfos } = await browserCdp.send("Target.getTargets", {
        filter: [{ type: "tab" }, { exclude: true }],
      });
      const target = targetInfos.find((entry) => entry.url === page.url());
      assert.ok(target, "no disposable Chrome tab target");
      await browserCdp.send("Extensions.triggerAction", { id: release.id, targetId: target.targetId });
    } finally {
      await browserCdp.detach();
    }
    const popup = await context.newPage();
    await popup.goto(`chrome-extension://${release.id}/popup.html`);
    await page.bringToFront();
    await popup.getByText("This profile is ready to pair.").waitFor(quiet);
    const code = (await command("pair")).stdout.trim();
    await popup.getByLabel("Profile alias").fill("Paired 5522");
    await popup.getByLabel("Code approved on the local Agent").fill(code);
    await popup.getByRole("button", { name: "Pair profile" }).click();
    await popup.getByText("Profile paired.").waitFor(quiet);
    const mode = popup.getByLabel("Tab access");
    await mode.selectOption("interactive", quiet);
    await until(async () => assert.equal(await mode.inputValue(), "interactive"));

    const mcpUrl = `http://127.0.0.1:${agentPort}/mcp`;
    const initRes = await fetch(mcpUrl, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        accept: "application/json, text/event-stream",
        authorization: `Bearer ${fixtureToken}`,
      },
      body: JSON.stringify({
        jsonrpc: "2.0",
        id: 1,
        method: "initialize",
        params: { protocolVersion: "2025-03-26", capabilities: {}, clientInfo: { name: "browser-test-5522", version: "1.0.0" } },
      }),
    });
    assert.equal(initRes.status, 200);
    const mcpSessionId = initRes.headers.get("mcp-session-id");
    assert.ok(mcpSessionId, "expected mcp-session-id header");

    let rpcId = 2;
    async function mcpCall(name, args, raw = false) {
      const res = await fetch(mcpUrl, {
        method: "POST",
        headers: {
          "content-type": "application/json",
          accept: "application/json, text/event-stream",
          authorization: `Bearer ${fixtureToken}`,
          "mcp-session-id": mcpSessionId,
        },
        body: JSON.stringify({ jsonrpc: "2.0", id: rpcId++, method: "tools/call", params: { name, arguments: args } }),
      });
      assert.equal(res.status, 200);
      const body = parseMcpBody(await res.text());
      assert.ok(!body.error, `MCP RPC error for ${name}: ${JSON.stringify(body.error)}`);
      if (raw) return body.result;
      const textContent = body.result.content.find((c) => c.type === "text")?.text;
      assert.ok(textContent, `Missing text content in ${name} reply`);
      return JSON.parse(textContent);
    }

    let chromeId;
    let instanceId;
    let tabId;
    await until(async () => {
      const listed = await mcpCall("nession_chrome_list", { agent_id: "chrome-5522" });
      assert.equal(listed.outcome, "ok");
      const inst = listed.instances.find((i) => i.shared_tabs?.length > 0);
      assert.ok(inst, "expected paired instance with shared tab");
      chromeId = inst.chrome_id;
      instanceId = inst.instance_id;
      tabId = inst.shared_tabs[0].handle.tab_id;
    });

    const screenshot = await mcpCall("nession_chrome_screenshot", {
      agent_id: "chrome-5522", chrome_id: chromeId, expected_instance_id: instanceId, tab_id: tabId,
    }, true);
    assert.equal(screenshot.isError, false);
    const pixels = screenshot.content.find(block => block.type === "image");
    assert.equal(pixels?.mimeType, "image/png");
    const image = Buffer.from(pixels.data, "base64");
    assert.equal(image.length, screenshot.structuredContent.byte_length);
    assert.equal(image.readUInt32BE(16), screenshot.structuredContent.width_px);
    assert.equal(image.readUInt32BE(20), screenshot.structuredContent.height_px);
    assert.ok(!JSON.stringify(screenshot.structuredContent).includes(pixels.data));

    await page.evaluate(() => { document.documentElement.hidden = true; });
    const empty = await mcpCall("nession_chrome_snapshot", {
      agent_id: "chrome-5522", chrome_id: chromeId, expected_instance_id: instanceId, tab_id: tabId,
    });
    assert.equal(empty.snapshot.readable_text, "");
    assert.equal(empty.snapshot.truncated, false);
    await page.evaluate(() => { document.documentElement.hidden = false; });
    const limited = await mcpCall("nession_chrome_snapshot", {
      agent_id: "chrome-5522", chrome_id: chromeId, expected_instance_id: instanceId,
      tab_id: tabId, max_elements: 2, max_text_bytes: 64,
    });
    assert.equal(limited.snapshot.effective_max_elements, 2);
    assert.equal(limited.snapshot.effective_max_text_bytes, 64);
    assert.ok(limited.snapshot.truncated && limited.snapshot.truncation_reason);
    assert.ok(Buffer.byteLength(limited.snapshot.readable_text) <= 64);
    const snapRes = await mcpCall("nession_chrome_snapshot", {
      agent_id: "chrome-5522",
      chrome_id: chromeId,
      expected_instance_id: instanceId,
      tab_id: tabId,
    });
    assert.equal(snapRes.outcome, "ok", JSON.stringify(snapRes));
    assert.ok(!JSON.stringify(snapRes).includes("s3cr3t-pin-5522"), "password value leaked into snapshot");
    const snap = snapRes.snapshot;
    assert.match(snap.readable_text, /^Fixture conversation[\s\S]*Preserve Unicode 世界[\s\S]*Read visible rows 🧭/u);
    assert.ok(!snap.readable_text.includes("hidden-fixture-marker"));
    assert.ok(!snap.readable_text.includes("unavailable-fixture-marker"));
    assert.equal(snap.readable_text.split("Preserve Unicode 世界").length, 2);
    assert.ok(snap.viewport && snap.viewport.width > 0 && snap.viewport.height > 0);
    console.log(JSON.stringify({
      chrome_snapshot_evidence: {
        spa_heading_verified: true,
        unicode_rows_verified: true,
        password_redacted: true,
        empty_hidden_verified: true,
        bounded_truncation_verified: true,
        snapshot_text_bytes: Buffer.byteLength(snap.readable_text),
        snapshot_text_sha256: createHash("sha256").update(snap.readable_text).digest("hex"),
        no_private_user_data: true,
      },
    }));

    const topBtn = snap.elements.find((e) => e.role === "button" && e.name === "Top Action");
    const iframeBtn = snap.elements.find((e) => e.role === "button" && e.name === "Iframe Action");
    const lowBtn = snap.elements.find((e) => e.role === "button" && e.name === "Low Action");
    const vanishBtn = snap.elements.find((e) => e.role === "button" && e.name === "Vanish Action");
    const disabledBtn = snap.elements.find((e) => e.role === "button" && e.name === "Disabled Action");
    const pwdInput = snap.elements.find((e) => e.role === "textbox" && e.redacted === true);

    assert.ok(topBtn?.bounds && topBtn.bounds.width > 0 && topBtn.bounds.height > 0, `topBtn bounds missing: ${JSON.stringify(topBtn)}`);
    assert.ok(iframeBtn?.bounds && iframeBtn.bounds.width > 0 && iframeBtn.bounds.height > 0, `iframeBtn bounds missing: ${JSON.stringify(iframeBtn)}`);
    assert.ok(iframeBtn.frame_id, `iframeBtn frame_id missing: ${JSON.stringify(iframeBtn)}`);
    assert.ok(lowBtn?.bounds && lowBtn.bounds.width > 0 && lowBtn.bounds.height > 0, `lowBtn bounds missing: ${JSON.stringify(lowBtn)}`);
    assert.ok(vanishBtn?.bounds, `vanishBtn bounds missing: ${JSON.stringify(vanishBtn)}`);
    assert.ok(disabledBtn?.disabled === true, `disabledBtn not marked disabled: ${JSON.stringify(disabledBtn)}`);
    assert.ok(pwdInput && pwdInput.name === "[REDACTED]", `password input not redacted: ${JSON.stringify(snap.elements)}`);

    const leaseRes = await mcpCall("nession_chrome_lease_acquire", {
      agent_id: "chrome-5522",
      chrome_id: chromeId,
      expected_instance_id: instanceId,
      tab_id: tabId,
      holder_kind: "agent",
      holder_id: "browser-test-5522",
    });
    assert.equal(leaseRes.outcome, "ok");
    const leaseId = leaseRes.lease.lease_id;
    const leaseGen = leaseRes.lease.lease_generation;

    // 1. Real element_ref click on top button mutates live DOM
    const clickTop = await mcpCall("nession_chrome_click", {
      agent_id: "chrome-5522",
      chrome_id: chromeId,
      expected_instance_id: instanceId,
      tab_id: tabId,
      expected_document_epoch: snap.document_epoch,
      lease_id: leaseId,
      lease_generation: leaseGen,
      target: { snapshot_id: snap.snapshot_id, element_ref: topBtn.ref_id },
    });
    assert.equal(clickTop.outcome, "ok", JSON.stringify(clickTop));
    assert.equal(await page.textContent("#top-count"), "1");

    // 2. Real element_ref click on same-origin iframe button mutates parent DOM
    const clickIframe = await mcpCall("nession_chrome_click", {
      agent_id: "chrome-5522",
      chrome_id: chromeId,
      expected_instance_id: instanceId,
      tab_id: tabId,
      expected_document_epoch: snap.document_epoch,
      lease_id: leaseId,
      lease_generation: leaseGen,
      target: { snapshot_id: snap.snapshot_id, element_ref: iframeBtn.ref_id, frame_id: iframeBtn.frame_id },
    });
    assert.equal(clickIframe.outcome, "ok", JSON.stringify(clickIframe));
    assert.equal(await page.textContent("#iframe-count"), "1");

    // 3. Real element_ref click on below-the-fold button scrolls into view and mutates live DOM
    const clickLow = await mcpCall("nession_chrome_click", {
      agent_id: "chrome-5522",
      chrome_id: chromeId,
      expected_instance_id: instanceId,
      tab_id: tabId,
      expected_document_epoch: snap.document_epoch,
      lease_id: leaseId,
      lease_generation: leaseGen,
      target: { snapshot_id: snap.snapshot_id, element_ref: lowBtn.ref_id },
    });
    assert.equal(clickLow.outcome, "ok", JSON.stringify(clickLow));
    assert.equal(await page.textContent("#low-count"), "1");

    // 4. Negative: removed DOM node fails closed as stale
    await page.evaluate(() => document.getElementById("vanish-btn")?.remove());
    const clickVanished = await mcpCall("nession_chrome_click", {
      agent_id: "chrome-5522",
      chrome_id: chromeId,
      expected_instance_id: instanceId,
      tab_id: tabId,
      expected_document_epoch: snap.document_epoch,
      lease_id: leaseId,
      lease_generation: leaseGen,
      target: { snapshot_id: snap.snapshot_id, element_ref: vanishBtn.ref_id },
    });
    assert.equal(clickVanished.outcome, "stale", JSON.stringify(clickVanished));
    assert.equal(clickVanished.error, "chrome_element_ref_stale");

    // 5. Negative: disabled element fails closed as conflict
    const clickDisabled = await mcpCall("nession_chrome_click", {
      agent_id: "chrome-5522",
      chrome_id: chromeId,
      expected_instance_id: instanceId,
      tab_id: tabId,
      expected_document_epoch: snap.document_epoch,
      lease_id: leaseId,
      lease_generation: leaseGen,
      target: { snapshot_id: snap.snapshot_id, element_ref: disabledBtn.ref_id },
    });
    assert.equal(clickDisabled.outcome, "conflict", JSON.stringify(clickDisabled));
    assert.equal(clickDisabled.error, "chrome_element_disabled");

    // 6. Negative: downgrading tab access to read_only revokes old handle and denies click on new handle
    await mode.selectOption("read_only", quiet);
    await until(async () => assert.equal(await mode.inputValue(), "read_only"));
    let readOnlyTabId;
    await until(async () => {
      const listed = await mcpCall("nession_chrome_list", { agent_id: "chrome-5522" });
      const inst = listed.instances.find((i) => i.chrome_id === chromeId);
      const shared = inst?.shared_tabs?.[0];
      assert.ok(shared && shared.access === "read_only", `expected read_only shared tab: ${JSON.stringify(inst)}`);
      readOnlyTabId = shared.handle.tab_id;
      assert.notEqual(readOnlyTabId, tabId);
    });
    const revokedOld = await mcpCall("nession_chrome_click", {
      agent_id: "chrome-5522",
      chrome_id: chromeId,
      expected_instance_id: instanceId,
      tab_id: tabId,
      expected_document_epoch: snap.document_epoch,
      lease_id: leaseId,
      lease_generation: leaseGen,
      target: { snapshot_id: snap.snapshot_id, element_ref: topBtn.ref_id },
    });
    assert.equal(revokedOld.outcome, "not_found", JSON.stringify(revokedOld));

    const deniedClick = await mcpCall("nession_chrome_click", {
      agent_id: "chrome-5522",
      chrome_id: chromeId,
      expected_instance_id: instanceId,
      tab_id: readOnlyTabId,
      expected_document_epoch: snap.document_epoch,
      lease_id: leaseId,
      lease_generation: leaseGen,
      target: { snapshot_id: snap.snapshot_id, element_ref: topBtn.ref_id },
    });
    assert.equal(deniedClick.outcome, "permission_denied", JSON.stringify(deniedClick));
  } finally {
    try {
      if (context) await context.close();
      if (daemon && daemon.exitCode === null && daemon.signalCode === null) {
        const exit = once(daemon, "exit");
        daemon.kill("SIGTERM");
        const force = setTimeout(() => daemon.kill("SIGKILL"), 3_000);
        try { await exit; } finally { clearTimeout(force); }
      }
      if (http) await new Promise((done) => http.close(done));
      await exec(tmux, ["-S", tmuxSocket, "kill-server"], { cwd: root, env }).catch(() => {});
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  }
}

function encodeWsFrame(opcode, payload) {
  const len = payload.length;
  let header;
  if (len < 126) {
    header = Buffer.from([0x80 | opcode, len]);
  } else if (len < 65536) {
    header = Buffer.alloc(4);
    header[0] = 0x80 | opcode;
    header[1] = 126;
    header.writeUInt16BE(len, 2);
  } else {
    header = Buffer.alloc(10);
    header[0] = 0x80 | opcode;
    header[1] = 127;
    header.writeBigUInt64BE(BigInt(len), 2);
  }
  return Buffer.concat([header, payload]);
}

async function startMockRelayServer() {
  let activeSocket;
  const sockets = new Set();
  let registered = false;
  let registrationCount = 0;
  const pending = new Map();
  let seq = 0;

  const server = createServer((_req, res) => {
    res.writeHead(404);
    res.end();
  });
  server.on("upgrade", (req, socket, head) => {
    socket.on("error", () => {});
    const key = req.headers["sec-websocket-key"];
    if (!key) {
      socket.destroy();
      return;
    }
    const accept = createHash("sha1")
      .update(`${key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`)
      .digest("base64");
    socket.write(
      `HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`,
    );
    activeSocket = socket;
    sockets.add(socket);
    let buf = head?.length ? Buffer.from(head) : Buffer.alloc(0);
    const drain = () => {
      while (buf.length >= 2) {
        const opcode = buf[0] & 0x0f;
        const masked = (buf[1] & 0x80) !== 0;
        let len = buf[1] & 0x7f;
        let offset = 2;
        if (len === 126) {
          if (buf.length < 4) return;
          len = buf.readUInt16BE(2);
          offset = 4;
        } else if (len === 127) {
          if (buf.length < 10) return;
          len = Number(buf.readBigUInt64BE(2));
          offset = 10;
        }
        const maskOffset = offset;
        if (masked) offset += 4;
        if (buf.length < offset + len) return;
        const body = Buffer.from(buf.subarray(offset, offset + len));
        if (masked) {
          for (let i = 0; i < body.length; i++) body[i] ^= buf[maskOffset + (i % 4)];
        }
        buf = buf.subarray(offset + len);
        if (opcode === 8) {
          socket.end();
          return;
        }
        if (opcode === 9) {
          socket.write(encodeWsFrame(10, body));
          continue;
        }
        if (opcode !== 1) continue;
        let msg;
        try {
          msg = JSON.parse(body.toString("utf8"));
        } catch {
          continue;
        }
        if (msg.msg_type === "server.agent.register") {
          registered = true;
          registrationCount += 1;
          const reply = JSON.stringify({
            msg_type: "server.agent.register",
            id: msg.id,
            timestamp: Math.floor(Date.now() / 1000),
            payload: { status: "accepted", message: "ok" },
          });
          socket.write(encodeWsFrame(1, Buffer.from(reply)));
          continue;
        }
        const reqId = msg.payload?.request_id ?? msg.id;
        const waiter = pending.get(reqId) ?? pending.get(msg.id);
        if (waiter) {
          pending.delete(waiter.reqId);
          pending.delete(waiter.id);
          waiter.resolve(msg.payload?.result ?? msg.payload);
        }
      }
    };
    drain();
    socket.on("data", (chunk) => {
      buf = Buffer.concat([buf, chunk]);
      drain();
    });
    socket.on("close", () => {
      sockets.delete(socket);
      if (activeSocket === socket) activeSocket = undefined;
    });
  });

  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const url = `ws://127.0.0.1:${server.address().port}/ws`;
  return {
    url,
    isRegistered: () => registered && Boolean(activeSocket),
    registrationCount: () => registrationCount,
    sendCommand: (wire, payload) =>
      new Promise((resolve, reject) => {
        if (!activeSocket) return reject(new Error("mock relay not connected"));
        const id = `cmd-${++seq}`;
        const reqId = `req-${seq}`;
        const timer = setTimeout(() => {
          pending.delete(id);
          pending.delete(reqId);
          reject(new Error(`mock relay timeout for ${wire}`));
        }, 12_000);
        const entry = {
          id,
          reqId,
          resolve: (value) => {
            clearTimeout(timer);
            resolve(value);
          },
        };
        pending.set(id, entry);
        pending.set(reqId, entry);
        const frame = JSON.stringify({
          msg_type: wire,
          id,
          timestamp: Math.floor(Date.now() / 1000),
          payload: { ...payload, request_id: reqId },
        });
        activeSocket.write(encodeWsFrame(1, Buffer.from(frame)));
      }),
    close: () =>
      new Promise((done) => {
        for (const s of sockets) s.destroy();
        sockets.clear();
        activeSocket = undefined;
        server.closeAllConnections?.();
        server.close(done);
      }),
  };
}

async function verifyRemoteAuthOwnedTabFlow5712({ cli, agent, tmux, executablePath }) {
  const root = await mkdtemp(join(await realpath(tmpdir()), "nx5712-"));
  const runtime = join(root, "r");
  const home = join(root, "n");
  const executableDir = join(root, "bin");
  const tmuxSocket = join(runtime, "tmux.sock");
  await Promise.all([mkdir(home, { mode: 0o700 }), mkdir(runtime, { mode: 0o700 }), mkdir(executableDir)]);
  await symlink(tmux, join(executableDir, "tmux"));

  const relay = await startMockRelayServer();
  const agentPort = await reserveLocalPort();
  const config = join(root, "agent.toml");
  const fixtureToken = randomUUID();
  const cookieSecret = "synth-5712-secret";
  await writeFile(config, [
    'agent_id = "chrome-5712"',
    'display_name = "Remote Auth Fixture Agent"',
    `server_url = ${JSON.stringify(relay.url)}`,
    'auth_token = ""',
    `listen_address = "127.0.0.1:${agentPort}"`,
    "disable_address_autodetect = true",
    `agent_token = ${JSON.stringify(fixtureToken)}`,
    `default_working_dir = ${JSON.stringify(root)}`,
    `tmux_socket_path = ${JSON.stringify(tmuxSocket)}`,
    'attach_mode = "plain"',
    "",
    "[mcp]",
    "enabled = true",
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
  let context;
  let daemon;
  let originAServer;
  let originBServer;
  try {
    const extension = join(root, "ext");
    await cp("dist", extension, { recursive: true });
    const manifest = JSON.parse(await readFile(join(extension, "manifest.json"), "utf8"));
    assert.deepEqual(manifest.permissions, ["activeTab", "debugger", "nativeMessaging", "storage"]);
    assert.equal(manifest.host_permissions, undefined);

    const hasCookie = (req) => String(req.headers.cookie ?? "").includes(`nession_fixture_sess=${cookieSecret}`);
    originAServer = createServer((req, res) => {
      if (req.url === "/login") {
        res.writeHead(200, {
          "content-type": "text/html; charset=utf-8",
          "set-cookie": `nession_fixture_sess=${cookieSecret}; HttpOnly; Path=/`,
        });
        res.end("<!doctype html><html><body>Login OK</body></html>");
        return;
      }
      if (req.url === "/personal") {
        res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
        res.end("<!doctype html><html><head><title>Personal</title></head><body><main>User Personal Work Tab</main></body></html>");
        return;
      }
      if (req.url === "/settings") {
        res.writeHead(hasCookie(req) ? 200 : 401, { "content-type": "text/html; charset=utf-8" });
        res.end(hasCookie(req)
          ? "<!doctype html><html><head><title>Settings</title></head><body><main>Authenticated Settings Page</main></body></html>"
          : "<!doctype html><html><body>Unauthorized</body></html>");
        return;
      }
      if (req.url === "/redirect-to-b") {
        res.writeHead(302, { location: `${originB}/other` });
        res.end();
        return;
      }
      res.writeHead(hasCookie(req) ? 200 : 401, { "content-type": "text/html; charset=utf-8" });
      res.end(hasCookie(req)
        ? `<!doctype html><html><head><title>Dashboard</title></head><body style="height:2200px"><main>
            <p>Logged in as synth-5712</p>
            <div id="owned-count">Click Count: 0</div>
            <button id="owned-btn" onclick="const n=(window.__cnt=(window.__cnt||0)+1);document.getElementById('owned-count').textContent='Click Count: '+n;">Click Owned</button>
            <input id="owned-input" aria-label="Owned Input" oninput="document.getElementById('owned-typed').textContent='Typed Value: '+this.value;" />
            <div id="owned-typed">Typed Value: </div>
            <div id="owned-scroll">Scroll Y: 0</div>
            <script>window.addEventListener('scroll', () => { document.getElementById('owned-scroll').textContent = 'Scroll Y: ' + Math.round(window.scrollY); });</script>
            <a href="/settings">Settings</a>
          </main></body></html>`
        : "<!doctype html><html><body>Unauthorized</body></html>");
    });
    originBServer = createServer((_req, res) => {
      res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
      res.end("<!doctype html><html><body><main>Cross Origin Page</main></body></html>");
    });
    originAServer.listen(0, "127.0.0.1");
    originBServer.listen(0, "127.0.0.1");
    await Promise.all([once(originAServer, "listening"), once(originBServer, "listening")]);
    const portA = originAServer.address().port;
    const portB = originBServer.address().port;
    const originA = `http://127.0.0.1:${portA}`;
    const originB = `http://blocked.localhost:${portB}`;
    const allowlistOrigin = `http://allowed.localhost:${portA}`;
    const subAllowlistOrigin = `http://sub.allowed.localhost:${portA}`;
    const lookalikeOrigin = `http://notallowed.localhost:${portB}`;

    daemon = spawn(agent, [config], { cwd: root, env, stdio: ["ignore", "ignore", "pipe"] });
    let errors = "";
    daemon.stderr.setEncoding("utf8");
    daemon.stderr.on("data", (chunk) => { errors = (errors + chunk).slice(-3000); });
    await until(async () => {
      assert.equal(daemon.exitCode, null, errors.replaceAll(fixtureToken, "[fixture-token]") || "Agent exited early");
      const statusOut = (await command("status", "--chrome-data-dir", join(root, "unused"))).stdout;
      assert.match(statusOut, /Remote Auth Fixture Agent/);
      assert.equal(relay.isRegistered(), true, "expected Agent registered with mock relay");
    }).catch((err) => {
      throw new Error(`${err.message} daemon_exit=${daemon.exitCode} stderr=${errors.replaceAll(fixtureToken, "[fixture-token]")}`);
    });

    const data = join(root, "profile-5712");
    await command("install", "--chrome-data-dir", data, "--extension-dir", extension);
    context = await chromium.launchPersistentContext(data, {
      channel: "chromium", executablePath, headless: true, chromiumSandbox: true,
      viewport: { width: 1024, height: 768 },
      args: ["--enable-unsafe-extension-debugging", `--disable-extensions-except=${extension}`, `--load-extension=${extension}`],
    });
    context.setDefaultTimeout(quiet.timeout);
    const userPage = context.pages()[0] ?? await context.newPage();
    await userPage.goto(`${originA}/login`);
    await userPage.goto(`${originA}/personal`);
    await userPage.bringToFront();

    const popup = await context.newPage();
    await popup.goto(`chrome-extension://${release.id}/popup.html`);
    await popup.getByText("This profile is ready to pair.").waitFor(quiet);
    const pairCode = (await command("pair")).stdout.trim();
    await popup.getByLabel("Profile alias").fill("Remote 5712");
    await popup.getByLabel("Code approved on the local Agent").fill(pairCode);
    await popup.getByRole("button", { name: "Pair profile" }).click();
    await popup.getByText("Profile paired.").waitFor(quiet);
    assert.equal(await popup.getByLabel("Tab access").inputValue(), "not_shared");
    const remoteOptIn = popup.getByLabel("Allow AI to use this browser remotely");
    assert.equal(await remoteOptIn.isChecked(), false);

    const mcpUrl = `http://127.0.0.1:${agentPort}/mcp`;
    const initRes = await fetch(mcpUrl, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        accept: "application/json, text/event-stream",
        authorization: `Bearer ${fixtureToken}`,
      },
      body: JSON.stringify({
        jsonrpc: "2.0", id: 1, method: "initialize",
        params: { protocolVersion: "2025-03-26", capabilities: {}, clientInfo: { name: "browser-test-5712", version: "1.0.0" } },
      }),
    });
    assert.equal(initRes.status, 200);
    const mcpSessionId = initRes.headers.get("mcp-session-id");
    assert.ok(mcpSessionId, "expected mcp-session-id");
    let rpcId = 2;
    async function mcpRequest(method, params) {
      const res = await fetch(mcpUrl, {
        method: "POST",
        headers: {
          "content-type": "application/json",
          accept: "application/json, text/event-stream",
          authorization: `Bearer ${fixtureToken}`,
          "mcp-session-id": mcpSessionId,
        },
        body: JSON.stringify({ jsonrpc: "2.0", id: rpcId++, method, params }),
      });
      assert.equal(res.status, 200);
      const body = parseMcpBody(await res.text());
      assert.ok(!body.error, `MCP error: ${JSON.stringify(body.error)}`);
      return body.result;
    }
    const mcpCall = async (name, args) => {
      const result = await mcpRequest("tools/call", { name, arguments: args });
      const text = result.content.find((c) => c.type === "text")?.text;
      assert.ok(text, `missing text in ${name}`);
      return JSON.parse(text);
    };

    const listedTools = await mcpRequest("tools/list", {});
    const toolNames = listedTools.tools.map((tool) => tool.name);
    assert.ok(toolNames.includes("nession_chrome_auth_status"));
    assert.ok(!toolNames.some((name) => /auth_request|decide|approve|revoke/i.test(name)));

    let chromeId;
    let instanceId;
    await until(async () => {
      const listed = await mcpCall("nession_chrome_list", { agent_id: "chrome-5712" });
      assert.equal(listed.outcome, "ok");
      const inst = listed.instances.find((i) => i.ownership === "external" && i.connection === "connected");
      assert.ok(inst, "expected connected external profile");
      chromeId = inst.chrome_id;
      instanceId = inst.instance_id;
    });

    const manualOnly = await mcpCall("nession_chrome_auth_status", {
      agent_id: "chrome-5712", chrome_id: chromeId, expected_instance_id: instanceId,
    });
    assert.equal(manualOnly.remote_control.readiness, "manual_only");
    const preOptInOpen = await mcpCall("nession_chrome_tab_open", {
      agent_id: "chrome-5712", chrome_id: chromeId, expected_instance_id: instanceId,
      url: `${originA}/dashboard`, activate: false,
    });
    assert.notEqual(preOptInOpen.outcome, "ok");

    await remoteOptIn.check(quiet);
    await until(async () => {
      const st = await mcpCall("nession_chrome_auth_status", {
        agent_id: "chrome-5712", chrome_id: chromeId, expected_instance_id: instanceId,
      });
      assert.equal(st.remote_control.readiness, "ready");
      assert.equal(st.remote_control.domain_allowlist_enabled, false);
    });
    await userPage.bringToFront();

    // SC-02: with opt_in_enabled=true and allowlist OFF, tab_open succeeds directly
    // without chrome.auth-request / chrome.auth-decide.
    const opened = await mcpCall("nession_chrome_tab_open", {
      agent_id: "chrome-5712", chrome_id: chromeId, expected_instance_id: instanceId,
      url: `${originA}/dashboard`, activate: true,
    });
    assert.equal(opened.outcome, "ok", JSON.stringify(opened));
    assert.equal(opened.tab.active, false);
    assert.equal(opened.tab.tab_ownership, "owned");
    assert.equal(opened.tab.origin, originA);
    const ownedTabId = opened.tab.handle.tab_id;

    assert.equal(await userPage.evaluate(() => document.visibilityState), "visible");
    assert.equal(userPage.url(), `${originA}/personal`);
    assert.equal(await userPage.textContent("main"), "User Personal Work Tab");

    const snap = await mcpCall("nession_chrome_snapshot", {
      agent_id: "chrome-5712", chrome_id: chromeId, expected_instance_id: instanceId, tab_id: ownedTabId,
    });
    assert.equal(snap.outcome, "ok", JSON.stringify(snap));
    assert.match(snap.snapshot.readable_text, /Logged in as synth-5712/);
    const authStatus = await mcpCall("nession_chrome_auth_status", {
      agent_id: "chrome-5712", chrome_id: chromeId, expected_instance_id: instanceId,
    });
    const tabsListed = await mcpCall("nession_chrome_tabs", {
      agent_id: "chrome-5712", chrome_id: chromeId, expected_instance_id: instanceId,
    });
    assert.equal(tabsListed.tabs.every((t) => !t.url.includes("/personal") && t.title !== "Personal"), true, "user personal tab must not be listed");
    const personalDebuggerAttached = await popup.evaluate(async (personalUrl) => {
      const target = (await chrome.debugger.getTargets()).find((t) => t.url === personalUrl);
      if (target?.tabId === undefined) return false;
      try {
        await chrome.debugger.sendCommand({ tabId: target.tabId }, "Page.getFrameTree");
        return true;
      } catch {
        return false;
      }
    }, `${originA}/personal`);
    assert.equal(personalDebuggerAttached, false, "extension debugger must not attach to user personal tab");
    assert.equal(await popup.getByLabel("Tab access").inputValue(), "not_shared", "manual Share Tab must stay unused");
    const leakSurface = JSON.stringify({ snap, authStatus, tabsListed });
    assert.equal(leakSurface.includes(cookieSecret), false, "HttpOnly cookie must never leak");

    const leaseRes = await mcpCall("nession_chrome_lease_acquire", {
      agent_id: "chrome-5712", chrome_id: chromeId, expected_instance_id: instanceId,
      tab_id: ownedTabId, holder_id: "agent-5712-e2e", holder_kind: "agent", ttl_ms: 60_000, takeover: true,
    });
    assert.equal(leaseRes.outcome, "ok", JSON.stringify(leaseRes));
    const leaseId = leaseRes.lease.lease_id;
    const leaseGen = leaseRes.lease.lease_generation;

    const btn = snap.snapshot.elements.find((e) => e.name === "Click Owned");
    const input = snap.snapshot.elements.find((e) => e.name === "Owned Input");
    assert.ok(btn && input, `missing owned controls: ${JSON.stringify(snap.snapshot.elements)}`);

    const clickRes = await mcpCall("nession_chrome_click", {
      agent_id: "chrome-5712", chrome_id: chromeId, expected_instance_id: instanceId,
      tab_id: ownedTabId, expected_document_epoch: snap.snapshot.document_epoch,
      lease_id: leaseId, lease_generation: leaseGen,
      target: { snapshot_id: snap.snapshot.snapshot_id, element_ref: btn.ref_id },
    });
    assert.equal(clickRes.outcome, "ok", JSON.stringify(clickRes));

    const typeRes = await mcpCall("nession_chrome_type", {
      agent_id: "chrome-5712", chrome_id: chromeId, expected_instance_id: instanceId,
      tab_id: ownedTabId, expected_document_epoch: snap.snapshot.document_epoch,
      lease_id: leaseId, lease_generation: leaseGen,
      target: { snapshot_id: snap.snapshot.snapshot_id, element_ref: input.ref_id },
      text: "hello-owned-5712", submit: false,
    });
    assert.equal(typeRes.outcome, "ok", JSON.stringify(typeRes));

    const scrollRes = await mcpCall("nession_chrome_scroll", {
      agent_id: "chrome-5712", chrome_id: chromeId, expected_instance_id: instanceId,
      tab_id: ownedTabId, expected_document_epoch: snap.snapshot.document_epoch,
      lease_id: leaseId, lease_generation: leaseGen,
      x: 100, y: 100, delta_x: 0, delta_y: 400,
    });
    assert.equal(scrollRes.outcome, "ok", JSON.stringify(scrollRes));

    let postActionSnap;
    await until(async () => {
      const s = await mcpCall("nession_chrome_snapshot", {
        agent_id: "chrome-5712", chrome_id: chromeId, expected_instance_id: instanceId, tab_id: ownedTabId,
      });
      assert.equal(s.outcome, "ok", JSON.stringify(s));
      assert.match(s.snapshot.readable_text, /Click Count: 1/);
      assert.match(s.snapshot.readable_text, /Typed Value: hello-owned-5712/);
      const scrollY = s.snapshot.viewport?.scroll_y ?? 0;
      const scrollMatch = s.snapshot.readable_text.match(/Scroll Y: (\d+)/);
      assert.ok(scrollY > 0 || (scrollMatch && Number(scrollMatch[1]) > 0), `expected scroll > 0, viewport=${JSON.stringify(s.snapshot.viewport)} text=${s.snapshot.readable_text}`);
      postActionSnap = s;
    });
    const verifiedScrollY = Math.round(postActionSnap.snapshot.viewport?.scroll_y ?? 0);

    const activateDenied = await mcpCall("nession_chrome_tab_activate", {
      agent_id: "chrome-5712", chrome_id: chromeId, expected_instance_id: instanceId, tab_id: ownedTabId,
    });
    assert.equal(activateDenied.outcome, "permission_denied", JSON.stringify(activateDenied));

    // Allowlist OFF permits normal http/https cross-origin navigate and 302 redirect.
    const crossAllowed = await mcpCall("nession_chrome_navigate", {
      agent_id: "chrome-5712", chrome_id: chromeId, expected_instance_id: instanceId,
      tab_id: ownedTabId, expected_document_epoch: snap.snapshot.document_epoch,
      lease_id: leaseId, lease_generation: leaseGen, url: `${originA}/redirect-to-b`,
    });
    assert.equal(crossAllowed.outcome, "ok", JSON.stringify(crossAllowed));

    // SC-03/SC-04: enable domain allowlist in popup, add `allowed.localhost`, verify persistence & dual-side enforcement.
    const allowlistToggle = popup.getByLabel("Restrict to allowed domains");
    await allowlistToggle.check(quiet);
    await popup.getByPlaceholder("github.com").fill("allowed.localhost");
    await popup.getByRole("button", { name: "Add" }).click(quiet);
    await popup.getByText("allowed.localhost", { exact: true }).waitFor(quiet);
    await until(async () => {
      const st = await mcpCall("nession_chrome_auth_status", {
        agent_id: "chrome-5712", chrome_id: chromeId, expected_instance_id: instanceId,
      });
      assert.equal(st.remote_control.domain_allowlist_enabled, true);
      assert.deepEqual(st.remote_control.allowed_domains, ["allowed.localhost"]);
    });

    // Disallowed hosts (including dot-boundary lookalike) fail closed with chrome_domain_not_allowed.
    for (const blockedUrl of [`${originB}/other`, `${lookalikeOrigin}/phish`]) {
      const deniedOpen = await mcpCall("nession_chrome_tab_open", {
        agent_id: "chrome-5712", chrome_id: chromeId, expected_instance_id: instanceId,
        url: blockedUrl, activate: false,
      });
      assert.equal(deniedOpen.outcome, "permission_denied", JSON.stringify(deniedOpen));
      assert.equal(deniedOpen.error, "chrome_domain_not_allowed", JSON.stringify(deniedOpen));
    }

    // Matching domain and subdomain succeed.
    const subOpen = await mcpCall("nession_chrome_tab_open", {
      agent_id: "chrome-5712", chrome_id: chromeId, expected_instance_id: instanceId,
      url: `${subAllowlistOrigin}/personal`, activate: false,
    });
    assert.equal(subOpen.outcome, "ok", JSON.stringify(subOpen));
    const subTabId = subOpen.tab.handle.tab_id;
    const subLease = await mcpCall("nession_chrome_lease_acquire", {
      agent_id: "chrome-5712", chrome_id: chromeId, expected_instance_id: instanceId,
      tab_id: subTabId, holder_id: "agent-5712-sub", holder_kind: "agent", ttl_ms: 60_000, takeover: true,
    });
    assert.equal(subLease.outcome, "ok", JSON.stringify(subLease));

    // 302 redirect from allowed host to blocked host detaches immediately.
    const redirectNav = await mcpCall("nession_chrome_navigate", {
      agent_id: "chrome-5712", chrome_id: chromeId, expected_instance_id: instanceId,
      tab_id: subTabId, expected_document_epoch: subOpen.tab.document_epoch,
      lease_id: subLease.lease.lease_id, lease_generation: subLease.lease.lease_generation,
      url: `${allowlistOrigin}/redirect-to-b`,
    });
    assert.ok(
      redirectNav.outcome === "permission_denied" || redirectNav.outcome === "ok",
      JSON.stringify(redirectNav),
    );
    await until(async () => {
      const originBDebuggerAttached = await popup.evaluate(async (otherUrl) => {
        const target = (await chrome.debugger.getTargets()).find((t) => t.url === otherUrl);
        if (target?.tabId === undefined) return false;
        try {
          await chrome.debugger.sendCommand({ tabId: target.tabId }, "Page.getFrameTree");
          return true;
        } catch {
          return false;
        }
      }, `${originB}/other`);
      assert.equal(originBDebuggerAttached, false, "extension debugger must detach on disallowed 302 redirect");
    });

    assert.equal(await userPage.textContent("main"), "User Personal Work Tab");
    assert.equal(await userPage.evaluate(() => document.visibilityState), "visible");

    // Agent restart + MV3 reconnect preserves persisted allowlist & fences stale generation.
    const prevExit = once(daemon, "exit");
    daemon.kill("SIGTERM");
    const forcePrev = setTimeout(() => daemon.kill("SIGKILL"), 3_000);
    try { await prevExit; } finally { clearTimeout(forcePrev); }

    daemon = spawn(agent, [config], { cwd: root, env, stdio: ["ignore", "ignore", "pipe"] });
    let restartErrors = "";
    daemon.stderr.setEncoding("utf8");
    daemon.stderr.on("data", (chunk) => { restartErrors = (restartErrors + chunk).slice(-3000); });
    await until(async () => {
      assert.equal(daemon.exitCode, null, restartErrors.replaceAll(fixtureToken, "[fixture-token]") || "Restarted Agent exited early");
      assert.ok(relay.registrationCount() >= 2, `expected registrationCount >= 2, got ${relay.registrationCount()}`);
    });

    const reinitRes = await fetch(mcpUrl, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        accept: "application/json, text/event-stream",
        authorization: `Bearer ${fixtureToken}`,
      },
      body: JSON.stringify({
        jsonrpc: "2.0", id: 1, method: "initialize",
        params: { protocolVersion: "2025-03-26", capabilities: {}, clientInfo: { name: "browser-test-5767-reconnect", version: "1.0.0" } },
      }),
    });
    assert.equal(reinitRes.status, 200);
    const reinitSessionId = reinitRes.headers.get("mcp-session-id");
    assert.ok(reinitSessionId, "expected reinit mcp-session-id");
    const mcpCall2 = async (name, args) => {
      const res = await fetch(mcpUrl, {
        method: "POST",
        headers: {
          "content-type": "application/json",
          accept: "application/json, text/event-stream",
          authorization: `Bearer ${fixtureToken}`,
          "mcp-session-id": reinitSessionId,
        },
        body: JSON.stringify({ jsonrpc: "2.0", id: rpcId++, method: "tools/call", params: { name, arguments: args } }),
      });
      assert.equal(res.status, 200);
      const body = parseMcpBody(await res.text());
      assert.ok(!body.error, `MCP error after reconnect: ${JSON.stringify(body.error)}`);
      const text = body.result.content.find((c) => c.type === "text")?.text;
      assert.ok(text, `missing text in ${name}`);
      return JSON.parse(text);
    };

    let newInstanceId;
    await until(async () => {
      const listed = await mcpCall2("nession_chrome_list", { agent_id: "chrome-5712" });
      assert.equal(listed.outcome, "ok");
      const inst = listed.instances.find((i) => i.chrome_id === chromeId && i.connection === "connected");
      assert.ok(inst?.instance_id, "expected reconnected external profile");
      assert.notEqual(inst.instance_id, instanceId, "expected fresh instance_id after reconnect");
      newInstanceId = inst.instance_id;
    });

    const staleOpen = await mcpCall2("nession_chrome_tab_open", {
      agent_id: "chrome-5712", chrome_id: chromeId, expected_instance_id: instanceId,
      url: `${allowlistOrigin}/personal`, activate: false,
    });
    assert.equal(staleOpen.outcome, "stale", JSON.stringify(staleOpen));

    const reconnectedStatus = await mcpCall2("nession_chrome_auth_status", {
      agent_id: "chrome-5712", chrome_id: chromeId, expected_instance_id: newInstanceId,
    });
    assert.equal(reconnectedStatus.outcome, "ok");
    assert.equal(reconnectedStatus.remote_control.readiness, "ready");
    assert.equal(reconnectedStatus.remote_control.domain_allowlist_enabled, true);
    assert.deepEqual(reconnectedStatus.remote_control.allowed_domains, ["allowed.localhost"]);

    const reconnectedOpen = await mcpCall2("nession_chrome_tab_open", {
      agent_id: "chrome-5712", chrome_id: chromeId, expected_instance_id: newInstanceId,
      url: `${allowlistOrigin}/personal`, activate: false,
    });
    assert.equal(reconnectedOpen.outcome, "ok", JSON.stringify(reconnectedOpen));
    assert.equal(reconnectedOpen.tab.active, false);
    assert.equal(reconnectedOpen.tab.tab_ownership, "owned");

    // Turning off opt_in_enabled immediately detaches owned tabs and blocks new opens.
    await remoteOptIn.uncheck(quiet);
    await until(async () => {
      const st = await mcpCall2("nession_chrome_auth_status", {
        agent_id: "chrome-5712", chrome_id: chromeId, expected_instance_id: newInstanceId,
      });
      assert.equal(st.remote_control.readiness, "manual_only");
      assert.equal(st.remote_control.owned_tab_count, 0);
    });
    const afterOff = await mcpCall2("nession_chrome_tab_open", {
      agent_id: "chrome-5712", chrome_id: chromeId, expected_instance_id: newInstanceId,
      url: `${allowlistOrigin}/personal`, activate: false,
    });
    assert.equal(afterOff.outcome, "permission_denied", JSON.stringify(afterOff));

    console.log(JSON.stringify({
      chrome_remote_access_5767_evidence: {
        minimal_permissions: manifest.permissions,
        no_host_permissions: true,
        manual_share_tab_unused: true,
        default_opt_in_off: true,
        allowlist_off_direct_open: true,
        allowlist_off_cross_origin_redirect_allowed: true,
        allowlist_on_subdomain_allowed: true,
        allowlist_on_lookalike_denied: true,
        allowlist_on_redirect_detached: true,
        owned_tab_inactive: true,
        user_tab_unlisted: true,
        user_tab_debugger_unattached: true,
        user_tab_remained_active_and_unchanged: true,
        http_only_cookie_not_exported: true,
        actions_verified: ["snapshot", "click", "type", "scroll"],
        dom_click_count: 1,
        dom_typed_value_verified: true,
        dom_scroll_y: verifiedScrollY,
        tab_activate_denied: true,
        reconnect_allowlist_persisted: true,
        reconnect_stale_instance_fenced: true,
        opt_in_off_detached_owned_tabs: true,
      },
    }));
  } finally {
    try {
      if (context) await context.close();
      if (daemon && daemon.exitCode === null && daemon.signalCode === null) {
        const exit = once(daemon, "exit");
        daemon.kill("SIGTERM");
        const force = setTimeout(() => daemon.kill("SIGKILL"), 3_000);
        try { await exit; } finally { clearTimeout(force); }
      }
      await relay.close();
      if (originAServer) {
        originAServer.closeAllConnections?.();
        await new Promise((done) => originAServer.close(done));
      }
      if (originBServer) {
        originBServer.closeAllConnections?.();
        await new Promise((done) => originBServer.close(done));
      }
      await exec(tmux, ["-S", tmuxSocket, "kill-server"], { cwd: root, env }).catch(() => {});
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  }
}

const CRC32_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let i = 0; i < 256; i++) {
    let c = i;
    for (let j = 0; j < 8; j++) {
      c = (c & 1) ? (0xedb88320 ^ (c >>> 1)) : (c >>> 1);
    }
    table[i] = c >>> 0;
  }
  return table;
})();

function crc32(buffer) {
  let c = 0xffffffff;
  for (let i = 0; i < buffer.length; i++) {
    c = CRC32_TABLE[(c ^ buffer[i]) & 0xff] ^ (c >>> 8);
  }
  return (c ^ 0xffffffff) >>> 0;
}

function makeStoredZip(entries) {
  const localParts = [];
  const centralParts = [];
  let offset = 0;
  for (const { name, data } of entries) {
    const nameBuf = Buffer.from(name, "utf8");
    const content = Buffer.isBuffer(data) ? data : Buffer.from(data, "utf8");
    const crc = crc32(content);
    const localHeader = Buffer.alloc(30);
    localHeader.writeUInt32LE(0x04034b50, 0);
    localHeader.writeUInt16LE(20, 4); // version needed
    localHeader.writeUInt16LE(0, 6); // flags
    localHeader.writeUInt16LE(0, 8); // stored
    localHeader.writeUInt16LE(0, 10); // mod time
    localHeader.writeUInt16LE(0, 12); // mod date
    localHeader.writeUInt32LE(crc, 14);
    localHeader.writeUInt32LE(content.length, 18);
    localHeader.writeUInt32LE(content.length, 22);
    localHeader.writeUInt16LE(nameBuf.length, 26);
    localHeader.writeUInt16LE(0, 28); // extra len
    localParts.push(localHeader, nameBuf, content);

    const centralHeader = Buffer.alloc(46);
    centralHeader.writeUInt32LE(0x02014b50, 0);
    centralHeader.writeUInt16LE((3 << 8) | 20, 4); // UNIX + 2.0
    centralHeader.writeUInt16LE(20, 6); // version needed
    centralHeader.writeUInt16LE(0, 8); // flags
    centralHeader.writeUInt16LE(0, 10); // stored
    centralHeader.writeUInt16LE(0, 12); // mod time
    centralHeader.writeUInt16LE(0, 14); // mod date
    centralHeader.writeUInt32LE(crc, 16);
    centralHeader.writeUInt32LE(content.length, 20);
    centralHeader.writeUInt32LE(content.length, 24);
    centralHeader.writeUInt16LE(nameBuf.length, 28);
    centralHeader.writeUInt16LE(0, 30); // extra len
    centralHeader.writeUInt16LE(0, 32); // comment len
    centralHeader.writeUInt16LE(0, 34); // disk start
    centralHeader.writeUInt16LE(0, 36); // internal attrs
    centralHeader.writeUInt32LE((0o100644 << 16) >>> 0, 38); // external attrs (regular file 0644)
    centralHeader.writeUInt32LE(offset, 42);
    centralParts.push(centralHeader, nameBuf);
    offset += localHeader.length + nameBuf.length + content.length;
  }
  const centralBuf = Buffer.concat(centralParts);
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0);
  eocd.writeUInt16LE(0, 4);
  eocd.writeUInt16LE(0, 6);
  eocd.writeUInt16LE(entries.length, 8);
  eocd.writeUInt16LE(entries.length, 10);
  eocd.writeUInt32LE(centralBuf.length, 12);
  eocd.writeUInt32LE(offset, 16);
  eocd.writeUInt16LE(0, 20);
  return Buffer.concat([...localParts, centralBuf, eocd]);
}

function patchDistBundle(baseFiles, { extensionVersion, compatibleNession }) {
  const manifestObj = JSON.parse(baseFiles["manifest.json"]);
  manifestObj.version = extensionVersion;
  let extMatched = false;
  let compatMatched = false;
  const patchedBackground = baseFiles["background.js"]
    .replace(/((?:const|let|var)\s+EXTENSION_VERSION\s*=\s*)"[^"]+"/, (_m, prefix) => {
      extMatched = true;
      return `${prefix}${JSON.stringify(extensionVersion)}`;
    })
    .replace(/((?:const|let|var)\s+COMPATIBLE_NESSION\s*=\s*)"[^"]+"/, (_m, prefix) => {
      compatMatched = true;
      return `${prefix}${JSON.stringify(compatibleNession)}`;
    });
  assert.equal(extMatched, true, "expected EXTENSION_VERSION assignment in dist/background.js");
  assert.equal(compatMatched, true, "expected COMPATIBLE_NESSION assignment in dist/background.js");
  return {
    "manifest.json": JSON.stringify(manifestObj, null, 2),
    "background.js": patchedBackground,
    "popup.js": baseFiles["popup.js"],
    "popup.css": baseFiles["popup.css"],
    "popup.html": baseFiles["popup.html"],
  };
}

function sha256Hex(data) {
  return createHash("sha256").update(data).digest("hex");
}

async function writeReleaseBundleDir({ dir, files, version, extensionVersion, commit }) {
  await mkdir(dir, { recursive: true });
  const fileNames = ["manifest.json", "background.js", "popup.js", "popup.css", "popup.html"];
  const zipBytes = makeStoredZip(fileNames.map((name) => ({ name, data: files[name] })));
  const archive = `nession-chrome-extension-${version}.zip`;
  const metadata = JSON.stringify({
    schema: 1,
    tag: `v${version}`,
    commit,
    extension_version: extensionVersion,
    extension_id: release.id,
    compatible_nession: version,
    archive,
    size: zipBytes.length,
    sha256: sha256Hex(zipBytes),
  });
  await writeFile(join(dir, archive), zipBytes);
  await writeFile(join(dir, "chrome-extension-release.json"), metadata);
  const fileHashes = Object.fromEntries(fileNames.map((name) => [name, sha256Hex(files[name])]));
  return { dir, metadata, metadataSha256: sha256Hex(metadata), fileHashes };
}

async function verifyHotReloadUpgradeRollback5872({ cli, agent, tmux, executablePath }) {
  const root = await mkdtemp(join(await realpath(tmpdir()), "nx5872-"));
  const runtime = join(root, "r");
  const home = join(root, "n");
  const executableDir = join(root, "bin");
  const tmuxSocket = join(runtime, "tmux.sock");
  await Promise.all([mkdir(home, { mode: 0o700 }), mkdir(runtime, { mode: 0o700 }), mkdir(executableDir)]);
  await symlink(tmux, join(executableDir, "tmux"));
  const agentPort = await reserveLocalPort();
  const config = join(root, "agent.toml");
  const fixtureToken = randomUUID();
  await writeFile(config, [
    'agent_id = "chrome-5872"',
    'display_name = "Hot Reload Fixture Agent"',
    'server_url = ""',
    'auth_token = ""',
    `listen_address = "127.0.0.1:${agentPort}"`,
    "disable_address_autodetect = true",
    `agent_token = ${JSON.stringify(fixtureToken)}`,
    `default_working_dir = ${JSON.stringify(root)}`,
    `tmux_socket_path = ${JSON.stringify(tmuxSocket)}`,
    'attach_mode = "plain"',
    "",
    "[mcp]",
    "enabled = true",
    "",
  ].join("\n"), { mode: 0o600 });
  const env = {
    PATH: `${executableDir}:/usr/bin:/bin`,
    LANG: "C",
    NESSION_HOME: home,
    NESSION_RUNTIME_DIR: runtime,
    NESSION_NO_UPDATE_CHECK: "1",
  };
  const command = (...args) => exec(cli, ["chrome", ...args], { cwd: root, env, timeout: 12_000 });
  let context;
  let daemon;
  try {
    const fileNames = ["manifest.json", "background.js", "popup.js", "popup.css", "popup.html"];
    const baseFiles = Object.fromEntries(await Promise.all(
      fileNames.map(async (name) => [name, await readFile(join("dist", name), "utf8")]),
    ));
    const distManifest = JSON.parse(baseFiles["manifest.json"]);
    assert.deepEqual(distManifest.permissions, ["activeTab", "debugger", "nativeMessaging", "storage"]);
    assert.equal(distManifest.host_permissions, undefined);

    const currentVersion = distManifest.version;
    const olderVersion = currentVersion === "0.99.0" ? "0.98.0" : "0.99.0";
    const patchVersion = `${currentVersion}.1`;

    const staleFiles = patchDistBundle(baseFiles, { extensionVersion: olderVersion, compatibleNession: olderVersion });
    const bundle1Files = patchDistBundle(baseFiles, { extensionVersion: currentVersion, compatibleNession: currentVersion });
    const bundle2Files = patchDistBundle(baseFiles, { extensionVersion: patchVersion, compatibleNession: currentVersion });

    const staleBundle = await writeReleaseBundleDir({
      dir: join(root, "rel-stale"),
      files: staleFiles,
      version: olderVersion,
      extensionVersion: olderVersion,
      commit: "0".repeat(40),
    });
    const bundle1 = await writeReleaseBundleDir({
      dir: join(root, "rel-current"),
      files: bundle1Files,
      version: currentVersion,
      extensionVersion: currentVersion,
      commit: "1".repeat(40),
    });
    const bundle2 = await writeReleaseBundleDir({
      dir: join(root, "rel-patch"),
      files: bundle2Files,
      version: currentVersion,
      extensionVersion: patchVersion,
      commit: "2".repeat(40),
    });

    const data = join(root, "profile-5872");
    const hostDir = join(data, "NativeMessagingHosts");
    const storeKey = sha256Hex(Buffer.from(hostDir, "utf8"));
    const storeRoot = join(home, "chrome", storeKey);
    const currentDir = join(storeRoot, "installed", "current");
    await mkdir(storeRoot, { recursive: true, mode: 0o700 });
    await mkdir(currentDir, { recursive: true, mode: 0o755 });
    for (const name of fileNames) {
      await writeFile(join(currentDir, name), staleFiles[name]);
    }
    await writeFile(join(currentDir, ".nession-chrome-release.json"), staleBundle.metadata);
    await writeFile(join(currentDir, ".nession-chrome-files.json"), JSON.stringify(staleBundle.fileHashes));
    await command("install", "--chrome-data-dir", data, "--extension-dir", currentDir);

    daemon = spawn(agent, [config], { cwd: root, env, stdio: ["ignore", "ignore", "pipe"] });
    let errors = "";
    daemon.stderr.setEncoding("utf8");
    daemon.stderr.on("data", (chunk) => { errors = (errors + chunk).slice(-3000); });
    await until(async () => {
      assert.equal(daemon.exitCode, null, errors.replaceAll(fixtureToken, "[fixture-token]") || "Agent exited early");
      assert.match((await command("status", "--chrome-data-dir", join(root, "unused"))).stdout, /Hot Reload Fixture Agent/);
    });

    context = await chromium.launchPersistentContext(data, {
      channel: "chromium", executablePath, headless: true, chromiumSandbox: true,
      args: ["--enable-unsafe-extension-debugging", `--disable-extensions-except=${currentDir}`, `--load-extension=${currentDir}`],
    });
    context.setDefaultTimeout(quiet.timeout);
    let swStarted = 0;
    context.on("serviceworker", () => { swStarted += 1; });
    // Real Load unpacked profiles always run with Developer mode enabled;
    // fresh --load-extension fixture profiles default it off unless toggled.
    const extensionsSetup = await context.newPage();
    await extensionsSetup.goto("chrome://extensions");
    await extensionsSetup.locator("#devMode").click(quiet);
    await extensionsSetup.close();
    let popup = await context.newPage();
    await popup.goto(`chrome-extension://${release.id}/popup.html`);
    await popup.getByText("This profile is ready to pair.").waitFor(quiet);
    const pairCode = (await command("pair")).stdout.trim();
    await popup.getByLabel("Profile alias").fill("Hot Reload 5872");
    await popup.getByLabel("Code approved on the local Agent").fill(pairCode);
    await popup.getByRole("button", { name: "Pair profile" }).click();
    await popup.getByText("Profile paired.").waitFor(quiet);
    await popup.getByLabel("Allow AI to use this browser remotely").check(quiet);
    await popup.locator("#version-meta").getByText(`Extension v${olderVersion}`, { exact: false }).waitFor(quiet);
    assert.equal(await popup.evaluate(() => chrome.runtime.getManifest().version), olderVersion);

    const mcpUrl = `http://127.0.0.1:${agentPort}/mcp`;
    const initRes = await fetch(mcpUrl, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        accept: "application/json, text/event-stream",
        authorization: `Bearer ${fixtureToken}`,
      },
      body: JSON.stringify({
        jsonrpc: "2.0", id: 1, method: "initialize",
        params: { protocolVersion: "2025-03-26", capabilities: {}, clientInfo: { name: "browser-test-5872", version: "1.0.0" } },
      }),
    });
    assert.equal(initRes.status, 200);
    const mcpSessionId = initRes.headers.get("mcp-session-id");
    assert.ok(mcpSessionId, "expected mcp-session-id");
    let rpcId = 2;
    async function mcpCall(name, args) {
      const res = await fetch(mcpUrl, {
        method: "POST",
        headers: {
          "content-type": "application/json",
          accept: "application/json, text/event-stream",
          authorization: `Bearer ${fixtureToken}`,
          "mcp-session-id": mcpSessionId,
        },
        body: JSON.stringify({ jsonrpc: "2.0", id: rpcId++, method: "tools/call", params: { name, arguments: args } }),
      });
      assert.equal(res.status, 200);
      const body = parseMcpBody(await res.text());
      assert.ok(!body.error, `MCP error: ${JSON.stringify(body.error)}`);
      const text = body.result.content.find((c) => c.type === "text")?.text;
      assert.ok(text, `missing text in ${name}`);
      return JSON.parse(text);
    }

    async function waitForInstance(predicate) {
      return until(async () => {
        const listed = await mcpCall("nession_chrome_list", { agent_id: "chrome-5872" });
        assert.equal(listed.outcome, "ok");
        const inst = listed.instances.find((i) => i.ownership === "external" && i.connection === "connected");
        assert.ok(inst?.instance_id, "expected connected external instance");
        const status = await mcpCall("nession_chrome_auth_status", {
          agent_id: "chrome-5872", chrome_id: inst.chrome_id, expected_instance_id: inst.instance_id,
        });
        assert.equal(status.outcome, "ok");
        predicate(inst, status.remote_control);
        return { inst, rc: status.remote_control };
      });
    }

    const { inst: initial } = await waitForInstance((_inst, rc) => {
      assert.equal(rc.readiness, "upgrade_required");
      assert.equal(rc.extension_version, olderVersion);
    });
    const instanceId0 = initial.instance_id;

    // 1. Upgrade olderVersion -> currentVersion without restarting Chrome or clicking chrome://extensions.
    const swBeforeUpgrade1 = swStarted;
    const popupClosed1 = popup.waitForEvent("close", quiet);
    const upgrade1 = await command(
      "upgrade",
      "--chrome-data-dir", data,
      "--bundle-dir", bundle1.dir,
      "--metadata-sha256", bundle1.metadataSha256,
    );
    await popupClosed1;
    assert.match(upgrade1.stdout, /Hot-reload: reloaded 1 Chrome profile/);
    assert.ok(swStarted > swBeforeUpgrade1, "expected MV3 Service Worker restart after upgrade");

    const { inst: after1 } = await waitForInstance((inst, rc) => {
      assert.notEqual(inst.instance_id, instanceId0);
      assert.equal(rc.readiness, "ready");
      assert.equal(rc.extension_version, currentVersion);
    });
    const instanceId1 = after1.instance_id;

    popup = await context.newPage();
    await until(() => popup.goto(`chrome-extension://${release.id}/popup.html`, { timeout: 2_000 }));
    await popup.locator("#version-meta").getByText(`Extension v${currentVersion}`, { exact: false }).waitFor(quiet);
    assert.equal(await popup.evaluate(() => chrome.runtime.getManifest().version), currentVersion);
    const guard1 = await popup.evaluate(async () => (await chrome.storage.local.get("last_reload_attempt")).last_reload_attempt);
    assert.equal(guard1?.from_version, olderVersion);
    assert.equal(guard1?.target_version, currentVersion);
    assert.match(guard1?.request_id ?? "", /^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/);

    // 2. Upgrade currentVersion -> patchVersion, then rollback patchVersion -> currentVersion.
    const swBeforeUpgrade2 = swStarted;
    const upgrade2 = await command(
      "upgrade",
      "--chrome-data-dir", data,
      "--bundle-dir", bundle2.dir,
      "--metadata-sha256", bundle2.metadataSha256,
    );
    assert.match(upgrade2.stdout, /Hot-reload: reloaded 1 Chrome profile/);
    assert.ok(swStarted > swBeforeUpgrade2, "expected MV3 Service Worker restart after patch upgrade");
    const { inst: after2 } = await waitForInstance((inst, rc) => {
      assert.notEqual(inst.instance_id, instanceId1);
      assert.equal(rc.readiness, "ready");
      assert.equal(rc.extension_version, patchVersion);
    });
    const instanceId2 = after2.instance_id;

    const swBeforeRollback1 = swStarted;
    const rollback1 = await command("rollback", "--chrome-data-dir", data);
    assert.match(rollback1.stdout, /Hot-reload: reloaded 1 Chrome profile/);
    assert.ok(swStarted > swBeforeRollback1, "expected MV3 Service Worker restart after rollback");
    const { inst: after3 } = await waitForInstance((inst, rc) => {
      assert.notEqual(inst.instance_id, instanceId2);
      assert.equal(rc.readiness, "ready");
      assert.equal(rc.extension_version, currentVersion);
    });
    const instanceId3 = after3.instance_id;

    popup = await context.newPage();
    await until(() => popup.goto(`chrome-extension://${release.id}/popup.html`, { timeout: 2_000 }));
    await popup.locator("#version-meta").getByText(`Extension v${currentVersion}`, { exact: false }).waitFor(quiet);
    assert.equal(await popup.evaluate(() => chrome.runtime.getManifest().version), currentVersion);

    // 3. --no-reload opt-out does not trigger reload.
    const upgradeNoReload = await command(
      "upgrade",
      "--no-reload",
      "--chrome-data-dir", data,
      "--bundle-dir", bundle2.dir,
      "--metadata-sha256", bundle2.metadataSha256,
    );
    assert.match(upgradeNoReload.stdout, /--no-reload/);
    assert.match(upgradeNoReload.stdout, /chrome:\/\/extensions/);
    await sleep(300);
    await waitForInstance((inst, rc) => {
      assert.equal(inst.instance_id, instanceId3);
      assert.equal(rc.extension_version, currentVersion);
    });

    const rollbackNoReload = await command("rollback", "--no-reload", "--chrome-data-dir", data);
    assert.match(rollbackNoReload.stdout, /--no-reload/);
    await waitForInstance((inst) => assert.equal(inst.instance_id, instanceId3));

    // 4. Offline Agent graceful fallback exits 0 after atomic disk activation.
    const exit = once(daemon, "exit");
    daemon.kill("SIGTERM");
    const force = setTimeout(() => daemon.kill("SIGKILL"), 3_000);
    try { await exit; } finally { clearTimeout(force); }

    const upgradeOffline = await command(
      "upgrade",
      "--chrome-data-dir", data,
      "--bundle-dir", bundle2.dir,
      "--metadata-sha256", bundle2.metadataSha256,
    );
    assert.match(upgradeOffline.stdout, /offline/);
    assert.match(upgradeOffline.stdout, /chrome:\/\/extensions/);
    const diskManifest = JSON.parse(await readFile(join(currentDir, "manifest.json"), "utf8"));
    assert.equal(diskManifest.version, patchVersion);

    console.log(JSON.stringify({
      chrome_hot_reload_5872_evidence: {
        initial_readiness: "upgrade_required",
        initial_extension_version: olderVersion,
        after_upgrade_readiness: "ready",
        after_upgrade_extension_version: currentVersion,
        after_patch_upgrade_extension_version: patchVersion,
        after_rollback_extension_version: currentVersion,
        distinct_instance_ids: new Set([instanceId0, instanceId1, instanceId2, instanceId3]).size === 4,
        loop_guard_persisted: true,
        no_reload_opt_out_verified: true,
        offline_graceful_fallback_exit_0: true,
      },
    }));
  } finally {
    try {
      if (context) await context.close();
      if (daemon && daemon.exitCode === null && daemon.signalCode === null) {
        const exit = once(daemon, "exit");
        daemon.kill("SIGTERM");
        const force = setTimeout(() => daemon.kill("SIGKILL"), 3_000);
        try { await exit; } finally { clearTimeout(force); }
      }
      await exec(tmux, ["-S", tmuxSocket, "kill-server"], { cwd: root, env }).catch(() => {});
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  }
}


async function verifySelectOptionClearableTypeAndKeyboardParity5883({ cli, agent, tmux, executablePath }) {
  const root = await mkdtemp(join(await realpath(tmpdir()), "nx5883-"));
  const runtime = join(root, "r");
  const home = join(root, "n");
  const executableDir = join(root, "bin");
  const tmuxSocket = join(runtime, "tmux.sock");
  await Promise.all([mkdir(home, { mode: 0o700 }), mkdir(runtime, { mode: 0o700 }), mkdir(executableDir)]);
  await symlink(tmux, join(executableDir, "tmux"));
  const agentPort = await reserveLocalPort();
  const fixtureToken = randomUUID();
  const config = join(root, "agent.toml");
  await writeFile(config, [
    'agent_id = "chrome-5883"',
    'display_name = "Paired 5883 Fixture Agent"',
    'server_url = ""',
    'auth_token = ""',
    `listen_address = "127.0.0.1:${agentPort}"`,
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
  const command = (...args) => exec(cli, ["chrome", ...args], { cwd: root, env, timeout: 12_000 });
  let context;
  let daemon;
  let http;
  try {
    const html = `<!doctype html><html><head><title>5883 Fixture</title></head><body>
      <h1>5883 Fixture</h1>
      <label>Mode <select id="mode">
        <option value="daily">Daily</option>
        <option value="pinned">Pinned revision</option>
        <option value="off" disabled>Disabled opt</option>
      </select></label>
      <label>Locked <select id="locked" disabled><option value="a">Alpha</option></select></label>
      <label>Name <input id="name" type="text" value="alpha"></label>
      <label>Timeout <input id="timeout" type="number" value="900"></label>
      <label>Notes <textarea id="notes">old notes</textarea></label>
      <button id="btn" type="button">Action</button>
      <div id="events">0:0</div>
      <div id="keylog"></div>
      <script>
        const mode = document.getElementById("mode");
        let ic = 0, cc = 0;
        mode.addEventListener("input", () => { ic++; document.getElementById("events").textContent = ic + ":" + cc; });
        mode.addEventListener("change", () => { cc++; document.getElementById("events").textContent = ic + ":" + cc; });
        const timeout = document.getElementById("timeout");
        timeout.addEventListener("input", () => { if (timeout.value === "") timeout.value = "0"; });
        const nameEl = document.getElementById("name");
        nameEl.addEventListener("keydown", (e) => {
          document.getElementById("keylog").textContent = e.key + "|" + e.code + "|" + e.keyCode;
        });
      </script>
    </body></html>`;
    http = createServer((_req, res) => {
      res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
      res.end(html);
    });
    http.listen(0, "127.0.0.1");
    await once(http, "listening");
    const pageUrl = `http://127.0.0.1:${http.address().port}/`;

    const extension = join(root, "ext");
    await cp("dist", extension, { recursive: true });
    daemon = spawn(agent, [config], { cwd: root, env, stdio: ["ignore", "ignore", "pipe"] });
    let errors = "";
    daemon.stderr.setEncoding("utf8");
    daemon.stderr.on("data", (chunk) => { errors = (errors + chunk).slice(-3000); });
    await until(async () => {
      assert.equal(daemon.exitCode, null, errors.replaceAll(fixtureToken, "[fixture-token]") || "Agent exited early");
      assert.match((await command("status", "--chrome-data-dir", join(root, "unused"))).stdout, /Paired 5883 Fixture Agent/);
    });

    const data = join(root, "profile-5883");
    await command("install", "--chrome-data-dir", data, "--extension-dir", extension);
    context = await chromium.launchPersistentContext(data, {
      channel: "chromium", executablePath, headless: true, chromiumSandbox: true,
      args: ["--enable-unsafe-extension-debugging", `--disable-extensions-except=${extension}`, `--load-extension=${extension}`],
    });
    context.setDefaultTimeout(quiet.timeout);
    const page = context.pages()[0] ?? await context.newPage();
    await page.goto(pageUrl);
    const browser = await context.browser().newBrowserCDPSession();
    try {
      const { targetInfos } = await browser.send("Target.getTargets", {
        filter: [{ type: "tab" }, { exclude: true }],
      });
      const target = targetInfos.find((entry) => entry.url === page.url());
      assert.ok(target, "no fixture tab target");
      await browser.send("Extensions.triggerAction", { id: release.id, targetId: target.targetId });
    } finally {
      await browser.detach();
    }
    const popup = await context.newPage();
    await popup.goto(`chrome-extension://${release.id}/popup.html`);
    await page.bringToFront();
    await popup.getByText("This profile is ready to pair.").waitFor(quiet);
    const pairCode = (await command("pair")).stdout.trim();
    await popup.getByLabel("Profile alias").fill("Paired 5883");
    await popup.getByLabel("Code approved on the local Agent").fill(pairCode);
    await popup.getByRole("button", { name: "Pair profile" }).click();
    await popup.getByText("Profile paired.").waitFor(quiet);
    await popup.getByLabel("Tab access").selectOption("interactive", quiet);

    const mcpUrl = `http://127.0.0.1:${agentPort}/mcp`;
    const initRes = await fetch(mcpUrl, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        accept: "application/json, text/event-stream",
        authorization: `Bearer ${fixtureToken}`,
      },
      body: JSON.stringify({
        jsonrpc: "2.0", id: 1, method: "initialize",
        params: { protocolVersion: "2025-03-26", capabilities: {}, clientInfo: { name: "browser-test-5883", version: "1.0.0" } },
      }),
    });
    assert.equal(initRes.status, 200);
    const mcpSessionId = initRes.headers.get("mcp-session-id");
    assert.ok(mcpSessionId);
    let rpcId = 2;
    async function mcpCall(name, args) {
      const res = await fetch(mcpUrl, {
        method: "POST",
        headers: {
          "content-type": "application/json",
          accept: "application/json, text/event-stream",
          authorization: `Bearer ${fixtureToken}`,
          "mcp-session-id": mcpSessionId,
        },
        body: JSON.stringify({ jsonrpc: "2.0", id: rpcId++, method: "tools/call", params: { name, arguments: args } }),
      });
      assert.equal(res.status, 200);
      const body = parseMcpBody(await res.text());
      assert.ok(!body.error, `MCP error: ${JSON.stringify(body.error)}`);
      const text = body.result.content.find((c) => c.type === "text")?.text;
      assert.ok(text, `missing text in ${name}`);
      return JSON.parse(text);
    }

    const { inst, tab } = await until(async () => {
      const listed = await mcpCall("nession_chrome_list", { agent_id: "chrome-5883" });
      const foundInst = listed.instances.find((i) => i.ownership === "external" && i.connection === "connected");
      assert.ok(foundInst?.instance_id);
      const tabsRes = await mcpCall("nession_chrome_tabs", {
        agent_id: "chrome-5883", chrome_id: foundInst.chrome_id, expected_instance_id: foundInst.instance_id,
      });
      assert.ok(tabsRes.tabs.length >= 1);
      return { inst: foundInst, tab: tabsRes.tabs[0] };
    });

    const leaseRes = await mcpCall("nession_chrome_lease_acquire", {
      agent_id: "chrome-5883",
      chrome_id: inst.chrome_id,
      expected_instance_id: inst.instance_id,
      tab_id: tab.handle.tab_id,
      holder_id: "test-5883",
      holder_kind: "agent",
      takeover: false,
      ttl_ms: 60000,
    });
    assert.equal(leaseRes.outcome, "ok");
    const baseArgs = {
      agent_id: "chrome-5883",
      chrome_id: inst.chrome_id,
      expected_instance_id: inst.instance_id,
      tab_id: tab.handle.tab_id,
    };
    const mutArgs = {
      ...baseArgs,
      expected_document_epoch: tab.document_epoch,
      lease_id: leaseRes.lease.lease_id,
      lease_generation: leaseRes.lease.lease_generation,
    };

    const snap1 = await mcpCall("nession_chrome_snapshot", baseArgs);
    assert.equal(snap1.outcome, "ok");
    const snapId1 = snap1.snapshot.snapshot_id;
    mutArgs.expected_document_epoch = snap1.snapshot.document_epoch;
    const modeEl = snap1.snapshot.elements.find((e) => e.name === "Mode" && e.role === "combobox");
    assert.ok(modeEl, `Mode select missing from ${JSON.stringify(snap1.snapshot.elements)}`);
    assert.equal(modeEl.tag, "select");
    assert.equal(modeEl.value, "daily");
    assert.equal(modeEl.selected_label, "Daily");

    const selVal = await mcpCall("nession_chrome_select_option", {
      ...mutArgs,
      target: { snapshot_id: snapId1, element_ref: modeEl.ref_id },
      value: "pinned",
    });
    assert.equal(selVal.outcome, "ok", JSON.stringify(selVal));
    assert.deepEqual(selVal.selected, { value: "pinned", label: "Pinned revision", index: 1 });
    assert.equal(await page.locator("#mode").inputValue(), "pinned");
    assert.equal(await page.locator("#events").textContent(), "1:1");

    const snap2 = await mcpCall("nession_chrome_snapshot", baseArgs);
    const modeEl2 = snap2.snapshot.elements.find((e) => e.name === "Mode" && e.role === "combobox");
    assert.equal(modeEl2.value, "pinned");
    assert.equal(modeEl2.selected_label, "Pinned revision");

    const selDisabledOpt = await mcpCall("nession_chrome_select_option", {
      ...mutArgs,
      target: { snapshot_id: snap2.snapshot.snapshot_id, element_ref: modeEl2.ref_id },
      value: "off",
    });
    assert.equal(selDisabledOpt.outcome, "conflict");
    assert.equal(selDisabledOpt.error, "chrome_select_option_disabled");

    const timeoutEl = snap2.snapshot.elements.find((e) => e.name === "Timeout");
    const notesEl = snap2.snapshot.elements.find((e) => e.name === "Notes");
    const nameEl = snap2.snapshot.elements.find((e) => e.name === "Name");
    assert.ok(timeoutEl && notesEl && nameEl);

    // clear: true replaces numeric spinbutton (900 -> 1800), never 9001800 or 01800
    const repNum = await mcpCall("nession_chrome_type", {
      ...mutArgs,
      target: { snapshot_id: snap2.snapshot.snapshot_id, element_ref: timeoutEl.ref_id },
      text: "1800",
      clear: true,
      submit: false,
    });
    assert.equal(repNum.outcome, "ok", JSON.stringify(repNum));
    assert.equal(await page.locator("#timeout").inputValue(), "1800");

    // clear: true replaces textarea
    const repTa = await mcpCall("nession_chrome_type", {
      ...mutArgs,
      target: { snapshot_id: snap2.snapshot.snapshot_id, element_ref: notesEl.ref_id },
      text: "fresh notes",
      clear: true,
      submit: false,
    });
    assert.equal(repTa.outcome, "ok", JSON.stringify(repTa));
    assert.equal(await page.locator("#notes").inputValue(), "fresh notes");

    // clear: false (default) preserves existing value instead of clearing it
    // (DOM.focus places the caret at 0 on a previously unfocused input).
    const appTxt = await mcpCall("nession_chrome_type", {
      ...mutArgs,
      target: { snapshot_id: snap2.snapshot.snapshot_id, element_ref: nameEl.ref_id },
      text: "-beta",
      submit: false,
    });
    assert.equal(appTxt.outcome, "ok", JSON.stringify(appTxt));
    const nameAfterInsert = await page.locator("#name").inputValue();
    assert.ok(
      nameAfterInsert.includes("alpha") && nameAfterInsert.includes("-beta"),
      `expected existing text to be preserved without clear: got ${JSON.stringify(nameAfterInsert)}`,
    );

    // Meta+a / Control+a + Backspace select-all & delete + printable key code/vk/text
    await mcpCall("nession_chrome_press", { ...mutArgs, key: "a", modifiers: ["Meta"] });
    await mcpCall("nession_chrome_press", { ...mutArgs, key: "Backspace", modifiers: [] });
    assert.equal(await page.locator("#name").inputValue(), "");
    await mcpCall("nession_chrome_press", { ...mutArgs, key: "H", modifiers: [] });
    assert.equal(await page.locator("#name").inputValue(), "H");
    assert.equal(await page.locator("#keylog").textContent(), "H|KeyH|72");
    await mcpCall("nession_chrome_press", { ...mutArgs, key: "a", modifiers: ["Control"] });
    await mcpCall("nession_chrome_press", { ...mutArgs, key: "Delete", modifiers: [] });
    assert.equal(await page.locator("#name").inputValue(), "");
    await mcpCall("nession_chrome_press", { ...mutArgs, key: "x", modifiers: [] });
    assert.equal(await page.locator("#name").inputValue(), "x");
    await mcpCall("nession_chrome_press", { ...mutArgs, key: "Home", modifiers: [] });
    await mcpCall("nession_chrome_press", { ...mutArgs, key: "z", modifiers: [] });
    assert.equal(await page.locator("#name").inputValue(), "zx");
    await mcpCall("nession_chrome_press", { ...mutArgs, key: "End", modifiers: [] });
    await mcpCall("nession_chrome_press", { ...mutArgs, key: "y", modifiers: [] });
    assert.equal(await page.locator("#name").inputValue(), "zxy");
  } finally {
    try {
      if (context) await context.close();
      if (daemon && daemon.exitCode === null && daemon.signalCode === null) {
        const exit = once(daemon, "exit");
        daemon.kill("SIGTERM");
        const force = setTimeout(() => daemon.kill("SIGKILL"), 3_000);
        try { await exit; } finally { clearTimeout(force); }
      }
      if (http) await new Promise((done) => http.close(done));
      await exec(tmux, ["-S", tmuxSocket, "kill-server"], { cwd: root, env }).catch(() => {});
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  }
}
