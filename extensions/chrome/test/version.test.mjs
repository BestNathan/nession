import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";

function expectedMv3Version(raw) {
  const match = String(raw).trim().match(/^(\d+)\.(\d+)\.(\d+)(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/);
  assert.ok(match, `expected SemVer release version, got ${raw}`);
  return match.slice(1).join(".");
}

test("built manifest.json stamps release-aligned MV3 X.Y.Z version and compatibility wiring (#5818)", async () => {
  const webPkg = JSON.parse(await readFile(new URL("../../../web/package.json", import.meta.url), "utf8"));
  const expected = expectedMv3Version(webPkg.version);
  const manifest = JSON.parse(await readFile(new URL("../dist/manifest.json", import.meta.url), "utf8"));
  assert.equal(manifest.version, expected);
  assert.notEqual(manifest.version, "0.1.0");
  assert.match(manifest.version, /^\d+\.\d+\.\d+$/);
  assert.deepEqual(manifest.permissions, ["activeTab", "debugger", "nativeMessaging", "storage"]);
  assert.equal(manifest.host_permissions, undefined);

  const background = await readFile(new URL("../dist/background.js", import.meta.url), "utf8");
  assert.ok(background.includes("bridge_protocol_version"), "background must send bridge_protocol_version");
  assert.ok(background.includes("compatible_nession"), "background must send compatible_nession");
  assert.ok(background.includes("extension_version"), "background must send extension_version");
  assert.ok(background.includes("chrome_extension_upgrade_required"), "background must fail closed on mismatch");
  assert.ok(background.includes("supports_extension_reload"), "background must advertise reload capability");
  assert.ok(background.includes("reload_extension"), "background must handle reload_extension frame");
  assert.ok(background.includes("last_reload_attempt"), "background must persist reload loop guard");
  assert.ok(background.includes("chrome.runtime.reload"), "background must invoke chrome.runtime.reload()");

  const popup = await readFile(new URL("../dist/popup.js", import.meta.url), "utf8");
  assert.ok(popup.includes("version-meta"), "popup must render version-meta");
  assert.ok(popup.includes("compatibility-warning"), "popup must render compatibility-warning");
  assert.ok(popup.includes("nession chrome upgrade"), "popup must guide user to upgrade");
});
