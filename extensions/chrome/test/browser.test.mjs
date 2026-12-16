import assert from "node:assert/strict";
import { createHash, generateKeyPairSync, randomUUID } from "node:crypto";
import { createServer as createHttp } from "node:http";
import { createServer as createSocket } from "node:net";
import { chmod, cp, mkdir, mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { endianness, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { test } from "node:test";
import { chromium } from "playwright";

const host = "com.nession.chrome";
const nonce = "approved_fixture_code_000";
const quiet = { timeout: 6_000 };

function listen(server, ...args) {
  return new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(...args, resolve);
  });
}

function frame(message) {
  const payload = Buffer.from(JSON.stringify(message));
  const header = Buffer.alloc(4);
  header[`writeUInt32${endianness()}`](payload.length);
  return Buffer.concat([header, payload]);
}

// A deliberately small peer double for the dependency that #5307 will host.
// Chrome, the manifest, bridge executable and Unix transport are real.
function fixture() {
  const approved = new Map();
  const live = new Map();
  const sockets = new Set();
  const server = createSocket((socket) => {
    sockets.add(socket);
    let pending = Buffer.alloc(0);
    let profile;
    let generation;
    socket.on("error", () => socket.destroy());
    socket.on("close", () => {
      sockets.delete(socket);
      if (live.get(profile)?.generation === generation) live.delete(profile);
    });
    socket.on("data", (chunk) => {
      pending = Buffer.concat([pending, chunk]);
      while (pending.length >= 4) {
        const size = pending[`readUInt32${endianness()}`](0);
        if (!size || size > 16 * 1024) return socket.destroy();
        if (pending.length < size + 4) break;
        const request = JSON.parse(pending.subarray(4, size + 4));
        pending = pending.subarray(size + 4);
        let reply = { type: "denied" };
        switch (request.type) {
          case "status":
            reply = { type: "status", agent_id: "fixture-agent", agent_name: "Fixture Agent" };
            break;
          case "pair":
            if (request.nonce !== nonce || request.expected_agent_id !== "fixture-agent") break;
            reply = { type: "paired", credential: randomUUID().replaceAll("-", "") };
            approved.set(request.profile_id, reply.credential);
            break;
          case "attach":
            if (request.expected_agent_id !== "fixture-agent"
                || approved.get(request.profile_id) !== request.credential) break;
            profile = request.profile_id;
            generation = randomUUID();
            live.set(profile, { generation, tabs: [] });
            reply = { type: "attached", generation };
            break;
          case "inventory":
            if (!generation || request.generation !== generation || live.get(profile)?.generation !== generation) break;
            live.set(profile, { generation, tabs: request.tabs });
            reply = { type: "ack" };
            break;
          case "unpair":
            if (!generation || request.generation !== generation || live.get(profile)?.generation !== generation) break;
            approved.delete(profile);
            live.delete(profile);
            reply = { type: "ack" };
            break;
        }
        socket.write(frame(reply));
      }
    });
  });
  return { server, live, disconnect: () => { for (const socket of sockets) socket.destroy(); } };
}

async function until(assertion) {
  const deadline = Date.now() + 8_000;
  for (;;) {
    try {
      assertion();
      return;
    } catch (error) {
      if (Date.now() >= deadline) throw error;
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
  }
}

test("two disposable profiles pair through the real bridge and share only explicitly selected tabs", { timeout: 75_000 }, async (t) => {
  const root = await mkdtemp(join(await realpath(tmpdir()), "nx-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const executable = resolve(process.env.NESSION_CHROME_BRIDGE ?? "../../target/debug/nession-chrome-bridge");
  const extension = join(root, "ext");
  await cp("dist", extension, { recursive: true });

  const { publicKey } = generateKeyPairSync("rsa", { modulusLength: 2048 });
  const key = publicKey.export({ format: "der", type: "spki" });
  const id = createHash("sha256").update(key).digest("hex").slice(0, 32)
    .replace(/[0-9a-f]/g, (nibble) => String.fromCharCode(97 + Number.parseInt(nibble, 16)));
  const manifest = JSON.parse(await readFile(join(extension, "manifest.json")));
  assert.deepEqual(manifest.permissions, ["activeTab", "nativeMessaging", "storage"]);
  assert.equal(manifest.host_permissions, undefined);
  // Playwright opens the packaged popup document as a regular extension page.
  // A test-only host permission supplies active-tab metadata on loopback.
  await writeFile(join(extension, "manifest.json"), JSON.stringify({
    ...manifest, key: key.toString("base64"), host_permissions: ["http://127.0.0.1/*"],
  }));

  const endpoint = join(root, "a.sock");
  const peer = fixture();
  await listen(peer.server, endpoint);
  await chmod(endpoint, 0o600);
  t.after(() => { peer.disconnect(); peer.server.close(); });
  const http = createHttp((_request, response) => response.end("Disposable Chrome fixture"));
  await listen(http, 0, "127.0.0.1");
  t.after(() => http.close());
  const url = `http://127.0.0.1:${http.address().port}`;

  const shellQuote = (value) => "'" + value.replaceAll("'", "'\\''") + "'";
  const launcher = join(root, "bridge");
  await writeFile(launcher, `#!/bin/sh\nexec ${[executable, endpoint, id].map(shellQuote).join(" ")} "$@"\n`, { mode: 0o700 });

  const contexts = [];
  t.after(async () => { for (const context of contexts) await context.close(); });
  async function profile(name) {
    const data = join(root, name);
    const manifests = join(data, "NativeMessagingHosts");
    await mkdir(manifests, { recursive: true });
    await writeFile(join(manifests, host + ".json"), JSON.stringify({
      name: host, description: "Disposable test host", path: launcher, type: "stdio",
      allowed_origins: [`chrome-extension://${id}/`],
    }));
    const context = await chromium.launchPersistentContext(data, {
      channel: "chromium", headless: true, chromiumSandbox: true,
      args: [`--disable-extensions-except=${extension}`, `--load-extension=${extension}`],
    });
    contexts.push(context);
    const page = context.pages()[0] ?? await context.newPage();
    await page.goto(url);
    const popup = await context.newPage();
    await popup.goto(`chrome-extension://${id}/popup.html`);
    await page.bringToFront();
    return { page, popup };
  }

  const a = await profile("prof-a");
  const b = await profile("prof-b");

  async function pair(popup, alias) {
    await popup.getByText("This profile is ready to pair.").waitFor(quiet);
    await popup.getByLabel("Profile alias").fill(alias);
    await popup.getByLabel("Code approved on the local Agent").fill(nonce);
    await popup.getByRole("button", { name: "Pair profile" }).click();
    await popup.getByText("Profile paired.").waitFor(quiet);
  }

  await a.popup.getByLabel("Profile alias").fill("A");
  await a.popup.getByLabel("Code approved on the local Agent").fill("incorrect_fixture_code_000");
  await a.popup.getByRole("button", { name: "Pair profile" }).click();
  await a.popup.getByText("The local Agent denied permission.", { exact: false }).waitFor(quiet);
  await a.popup.getByLabel("Code approved on the local Agent").fill(nonce);
  await a.popup.getByRole("button", { name: "Pair profile" }).click();
  await a.popup.getByText("Profile paired.").waitFor(quiet);
  await pair(b.popup, "B");
  assert.equal(peer.live.size, 2);
  const [aProfile, bProfile] = peer.live.keys();
  assert.notEqual(aProfile, bProfile);
  assert.equal(peer.live.get(aProfile).tabs.length, 0);
  assert.equal(peer.live.get(bProfile).tabs.length, 0);

  await a.popup.getByLabel("Tab access").selectOption("read_only", quiet);
  await until(() => assert.equal(peer.live.get(aProfile).tabs[0]?.access, "read_only"));
  assert.equal(peer.live.get(bProfile).tabs.length, 0);
  await a.popup.getByLabel("Tab access").selectOption("interactive", quiet);
  await until(() => assert.equal(peer.live.get(aProfile).tabs[0]?.access, "interactive"));
  await a.popup.getByRole("button", { name: "Revoke all" }).click(quiet);
  await until(() => assert.deepEqual(peer.live.get(aProfile).tabs, []));
  await a.popup.getByLabel("Tab access").selectOption("interactive", quiet);
  await until(() => assert.equal(peer.live.get(aProfile).tabs[0]?.access, "interactive"));
  await a.page.goto(url + "/new-document");
  await until(() => assert.deepEqual(peer.live.get(aProfile).tabs, []));

  await a.popup.getByLabel("Tab access").selectOption("read_only", quiet);
  await until(() => assert.equal(peer.live.get(aProfile).tabs[0]?.access, "read_only"));
  const generation = peer.live.get(aProfile).generation;
  peer.disconnect();
  await until(() => {
    assert.notEqual(peer.live.get(aProfile)?.generation, generation);
    assert.deepEqual(peer.live.get(aProfile)?.tabs, []);
    assert.deepEqual(peer.live.get(bProfile)?.tabs, []);
  });
  await a.popup.getByText("Profile paired.").waitFor(quiet);
  await a.popup.getByRole("button", { name: "Unpair profile" }).click(quiet);
  await a.popup.getByText("This profile is ready to pair.").waitFor(quiet);
  assert.equal(peer.live.has(aProfile), false);
  assert.equal(await a.page.textContent("body"), "Disposable Chrome fixture");

  await b.page.goto("chrome://version");
  await b.popup.getByText("This page cannot be shared.").waitFor(quiet);
  assert.equal(await b.popup.getByLabel("Tab access").isDisabled(), true);
  assert.deepEqual(peer.live.get(bProfile)?.tabs, []);
});
