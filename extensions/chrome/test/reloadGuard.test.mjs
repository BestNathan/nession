import assert from "node:assert/strict";
import test from "node:test";
import { build } from "esbuild";

async function loadReloadGuard() {
  const result = await build({
    entryPoints: ["src/reloadGuard.ts"],
    bundle: true,
    format: "esm",
    platform: "neutral",
    write: false,
  });
  const code = result.outputFiles[0].text;
  const encoded = Buffer.from(code, "utf8").toString("base64");
  return import(`data:text/javascript;base64,${encoded}`);
}

const VALID_EXT_ID = "ipgmafgobhcfaklcloongomjaclabfcd";
const OTHER_EXT_ID = "mpkleifkmjnfmikhegccppbhoeaijjan";
const REQ_1 = "11111111-1111-4111-8111-111111111111";
const REQ_2 = "22222222-2222-4222-8222-222222222222";
const REQ_3 = "33333333-3333-4333-8333-333333333333";

test("evaluateReloadAttempt accepts valid reload_extension payloads and creates persistent record", async () => {
  const { evaluateReloadAttempt } = await loadReloadGuard();
  const decision = evaluateReloadAttempt({
    message: {
      type: "reload_extension",
      request_id: REQ_1,
      target_version: "1.10.0",
      target_commit: "a".repeat(40),
      expected_extension_id: VALID_EXT_ID,
    },
    currentExtensionId: VALID_EXT_ID,
    currentVersion: "1.9.0",
    previous: undefined,
    nowMs: 100_000,
  });
  assert.deepEqual(decision, {
    allow: true,
    record: {
      request_id: REQ_1,
      from_version: "1.9.0",
      target_version: "1.10.0",
      attempted_at_ms: 100_000,
    },
  });
});

test("evaluateReloadAttempt rejects malformed payloads and mismatched extension IDs", async () => {
  const { evaluateReloadAttempt } = await loadReloadGuard();
  const badMessages = [
    null,
    [],
    { type: "status" },
    {
      type: "reload_extension",
      request_id: "00000000-0000-0000-0000-000000000000",
      target_version: "1.10.0",
      expected_extension_id: VALID_EXT_ID,
    },
    {
      type: "reload_extension",
      request_id: REQ_1,
      target_version: "",
      expected_extension_id: VALID_EXT_ID,
    },
    {
      type: "reload_extension",
      request_id: REQ_1,
      target_version: "1.10.0",
      target_commit: "bad\ncommit",
      expected_extension_id: VALID_EXT_ID,
    },
    {
      type: "reload_extension",
      request_id: REQ_1,
      target_version: "1.10.0",
      expected_extension_id: "not-a-valid-id",
    },
  ];
  for (const message of badMessages) {
    const decision = evaluateReloadAttempt({
      message,
      currentExtensionId: VALID_EXT_ID,
      currentVersion: "1.9.0",
      previous: undefined,
      nowMs: 100_000,
    });
    assert.deepEqual(decision, { allow: false, reason: "invalid_payload" });
  }

  const mismatch = evaluateReloadAttempt({
    message: {
      type: "reload_extension",
      request_id: REQ_1,
      target_version: "1.10.0",
      expected_extension_id: OTHER_EXT_ID,
    },
    currentExtensionId: VALID_EXT_ID,
    currentVersion: "1.9.0",
    previous: undefined,
    nowMs: 100_000,
  });
  assert.deepEqual(mismatch, { allow: false, reason: "extension_id_mismatch" });
});

test("evaluateReloadAttempt enforces duplicate request_id, 30s cooldown, and allows rollback direction", async () => {
  const { evaluateReloadAttempt, RELOAD_COOLDOWN_MS, deriveStartupManualReloadHint } =
    await loadReloadGuard();
  const baseMessage = {
    type: "reload_extension",
    request_id: REQ_1,
    target_version: "1.10.0",
    expected_extension_id: VALID_EXT_ID,
  };
  const first = evaluateReloadAttempt({
    message: baseMessage,
    currentExtensionId: VALID_EXT_ID,
    currentVersion: "1.9.0",
    previous: undefined,
    nowMs: 100_000,
  });
  assert.equal(first.allow, true);

  // Duplicate request_id is always rejected even after cooldown and version change.
  const dup = evaluateReloadAttempt({
    message: baseMessage,
    currentExtensionId: VALID_EXT_ID,
    currentVersion: "1.10.0",
    previous: first.record,
    nowMs: 100_000 + RELOAD_COOLDOWN_MS + 60_000,
  });
  assert.deepEqual(dup, { allow: false, reason: "duplicate_request_id" });

  // New request_id for unchanged (from_version, target_version) within 30s cooldown is blocked with manual hint.
  const cooled = evaluateReloadAttempt({
    message: { ...baseMessage, request_id: REQ_2 },
    currentExtensionId: VALID_EXT_ID,
    currentVersion: "1.9.0",
    previous: first.record,
    nowMs: 100_000 + RELOAD_COOLDOWN_MS - 1,
  });
  assert.equal(cooled.allow, false);
  assert.equal(cooled.reason, "cooldown_active");
  assert.match(cooled.manualHint, /chrome:\/\/extensions/);

  // After cooldown elapses, retry is permitted.
  const afterCooldown = evaluateReloadAttempt({
    message: { ...baseMessage, request_id: REQ_2 },
    currentExtensionId: VALID_EXT_ID,
    currentVersion: "1.9.0",
    previous: first.record,
    nowMs: 100_000 + RELOAD_COOLDOWN_MS,
  });
  assert.equal(afterCooldown.allow, true);

  // Immediate rollback (1.10.0 -> 1.9.0) after upgrade (1.9.0 -> 1.10.0) is allowed.
  const rollback = evaluateReloadAttempt({
    message: {
      type: "reload_extension",
      request_id: REQ_3,
      target_version: "1.9.0",
      expected_extension_id: VALID_EXT_ID,
    },
    currentExtensionId: VALID_EXT_ID,
    currentVersion: "1.10.0",
    previous: first.record,
    nowMs: 100_500,
  });
  assert.equal(rollback.allow, true);

  // Startup hint is surfaced only when version stayed unchanged within cooldown.
  const hint = deriveStartupManualReloadHint(first.record, "1.9.0", 100_000 + 5_000);
  assert.match(hint, /chrome:\/\/extensions/);
  assert.equal(deriveStartupManualReloadHint(first.record, "1.10.0", 100_000 + 5_000), undefined);
  assert.equal(
    deriveStartupManualReloadHint(first.record, "1.9.0", 100_000 + RELOAD_COOLDOWN_MS),
    undefined,
  );
});
