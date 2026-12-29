import assert from "node:assert/strict";
import test from "node:test";
import { build } from "esbuild";

async function loadAllowlist() {
  const result = await build({
    entryPoints: ["src/domainAllowlist.ts"],
    bundle: true,
    format: "esm",
    platform: "neutral",
    write: false,
  });
  const code = result.outputFiles[0].text;
  const encoded = Buffer.from(code, "utf8").toString("base64");
  return import(`data:text/javascript;base64,${encoded}`);
}

test("normalizeAllowedDomain accepts valid domains, wrappers, and IP literals", async () => {
  const { normalizeAllowedDomain } = await loadAllowlist();
  assert.equal(normalizeAllowedDomain("github.com"), "github.com");
  assert.equal(normalizeAllowedDomain("  GitHub.COM  "), "github.com");
  assert.equal(normalizeAllowedDomain("https://Sub.Example.COM:8443/path?a=1#frag"), "sub.example.com");
  assert.equal(normalizeAllowedDomain("http://example.com/foo"), "example.com");
  assert.equal(normalizeAllowedDomain("*.github.com"), "github.com");
  assert.equal(normalizeAllowedDomain("*.example.com/docs"), "example.com");
  assert.equal(normalizeAllowedDomain("example.com."), "example.com");
  assert.equal(normalizeAllowedDomain("127.0.0.1:8080/dashboard"), "127.0.0.1");
  assert.equal(normalizeAllowedDomain("127.0.0.1"), "127.0.0.1");
  assert.equal(normalizeAllowedDomain("[::1]:8080"), "::1");
  assert.equal(normalizeAllowedDomain("::1"), "::1");
  assert.equal(normalizeAllowedDomain("http://[2001:DB8::1]/test"), "2001:db8::1");
});

test("normalizeAllowedDomain rejects invalid wildcards, control chars, schemes, and userinfo", async () => {
  const { normalizeAllowedDomain, normalizeAllowedDomains, MAX_ALLOWED_DOMAINS } = await loadAllowlist();
  for (const bad of [
    "",
    "   ",
    "*",
    "*.",
    "foo.*.com",
    "https://*.github.com",
    "https://user:pass@github.com",
    "user@github.com",
    "chrome://settings",
    "file:///etc/passwd",
    "javascript:alert(1)",
    "javascript:123",
    "data:text/html,hi",
    "about:blank",
    "ftp://example.com",
    ".github.com",
    "github..com",
    "-github.com",
    "github-.com",
    "github.com:abc",
    "github.com:",
    "git hub.com",
    "github.com\n",
    "github.com\0evil.com",
    `${"a".repeat(64)}.com`,
  ]) {
    assert.equal(normalizeAllowedDomain(bad), null, `should reject ${JSON.stringify(bad)}`);
  }

  const deduped = normalizeAllowedDomains([
    "GitHub.com",
    "https://github.com/org/repo",
    "*.github.com",
    "docs.example",
    "https://*.bad.example",
    42,
  ]);
  assert.deepEqual(deduped, ["github.com", "docs.example"]);

  const tooMany = Array.from({ length: MAX_ALLOWED_DOMAINS + 10 }, (_, i) => `host-${i}.example`);
  assert.equal(normalizeAllowedDomains(tooMany).length, MAX_ALLOWED_DOMAINS);
});

test("hostMatchesAllowedDomain enforces dot boundaries and exact IP matching", async () => {
  const { hostMatchesAllowedDomain, isUrlAllowedByAllowlist } = await loadAllowlist();
  assert.equal(hostMatchesAllowedDomain("github.com", "github.com"), true);
  assert.equal(hostMatchesAllowedDomain("api.github.com", "github.com"), true);
  assert.equal(hostMatchesAllowedDomain("a.b.c.github.com", "github.com"), true);
  assert.equal(hostMatchesAllowedDomain("notgithub.com", "github.com"), false);
  assert.equal(hostMatchesAllowedDomain("github.com.evil.com", "github.com"), false);
  assert.equal(hostMatchesAllowedDomain("evil.com", "github.com"), false);
  assert.equal(hostMatchesAllowedDomain("127.0.0.1", "127.0.0.1"), true);
  assert.equal(hostMatchesAllowedDomain("127.0.0.2", "127.0.0.1"), false);
  assert.equal(hostMatchesAllowedDomain("sub.127.0.0.1", "127.0.0.1"), false);
  assert.equal(hostMatchesAllowedDomain("::1", "::1"), true);
  assert.equal(hostMatchesAllowedDomain("::2", "::1"), false);

  // Allowlist OFF: allows any valid http/https, forbids dangerous schemes & userinfo.
  assert.equal(isUrlAllowedByAllowlist("https://any.example/path", false, []), true);
  for (const bad of [
    "chrome://settings",
    "file:///etc/passwd",
    "javascript:alert(1)",
    "data:text/html,hi",
    "about:blank",
    "https://user:pass@example.com",
  ]) {
    assert.equal(isUrlAllowedByAllowlist(bad, false, []), false, `should deny ${bad}`);
  }

  // Allowlist ON with empty list fails closed.
  assert.equal(isUrlAllowedByAllowlist("https://github.com", true, []), false);

  // Allowlist ON with entries enforces domain+subdomains and exact IP.
  const list = ["github.com", "127.0.0.1"];
  assert.equal(isUrlAllowedByAllowlist("https://github.com/org/repo", true, list), true);
  assert.equal(isUrlAllowedByAllowlist("https://api.github.com/v1", true, list), true);
  assert.equal(isUrlAllowedByAllowlist("http://127.0.0.1:8080/ok", true, list), true);
  assert.equal(isUrlAllowedByAllowlist("https://notgithub.com", true, list), false);
  assert.equal(isUrlAllowedByAllowlist("https://github.com.evil.com", true, list), false);
});
