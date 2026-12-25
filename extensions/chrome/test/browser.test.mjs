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

test("real Agent and installed host pair two disposable Chrome profiles and revoke debugger access", { timeout: 150_000 }, async (t) => {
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

  // Remote background access opt-in defaults OFF (#5712) and toggles cleanly
  const remoteOptIn = a.popup.getByLabel("Allow AI to use this browser remotely");
  const defaultProfile = a.popup.getByLabel("Default profile for browser tasks");
  assert.equal(await remoteOptIn.isChecked(), false);
  assert.equal(await defaultProfile.isChecked(), false);
  assert.equal(await defaultProfile.isDisabled(), true);
  await a.popup.getByText("Manual sharing only. Remote background tabs disabled.").waitFor(quiet);
  await remoteOptIn.check(quiet);
  await until(async () => assert.equal(await remoteOptIn.isChecked(), true));
  await until(async () => assert.equal(await defaultProfile.isDisabled(), false));
  await a.popup.getByText("Remote background access enabled · Owned tabs: 0").waitFor(quiet);
  await defaultProfile.check(quiet);
  await until(async () => assert.equal(await defaultProfile.isChecked(), true));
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
    const upgrade = await command("upgrade", "--chrome-data-dir", a.data, ...releaseArgs(releaseFixture.upgrade));
    assert.match(upgrade.stdout, /Reload the extension/);
  }
  await reloadAndRead(true);
  if (releaseFixture) {
    const rollback = await command("rollback", "--chrome-data-dir", a.data);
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
        const force = setTimeout(() => daemon.kill("SIGKILL"), 5_000);
        try { await exit; } finally { clearTimeout(force); }
      }
      if (http) await new Promise((done) => http.close(done));
      await exec(tmux, ["-S", tmuxSocket, "kill-server"], { cwd: root, env }).catch(() => {});
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  }
}
