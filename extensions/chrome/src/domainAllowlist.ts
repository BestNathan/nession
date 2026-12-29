export const MAX_ALLOWED_DOMAINS = 128;
export const MAX_DOMAIN_LEN = 253;
const MAX_DOMAIN_INPUT_LEN = 2048;

const FORBIDDEN_PREFIXES = [
  "about:",
  "blob:",
  "chrome:",
  "chrome-extension:",
  "data:",
  "devtools:",
  "file:",
  "ftp:",
  "javascript:",
  "mailto:",
  "tel:",
  "view-source:",
  "ws:",
  "wss:",
];

function isControlChar(input: string): boolean {
  for (let i = 0; i < input.length; i++) {
    const code = input.charCodeAt(i);
    if (code <= 0x1f || (code >= 0x7f && code <= 0x9f)) return true;
  }
  return false;
}

function isIpv4Literal(host: string): boolean {
  const parts = host.split(".");
  if (parts.length !== 4) return false;
  for (const part of parts) {
    if (!/^(?:0|[1-9][0-9]{0,2})$/.test(part)) return false;
    const n = Number(part);
    if (!Number.isInteger(n) || n < 0 || n > 255) return false;
  }
  return true;
}

function isIpv6Literal(host: string): boolean {
  if (!host.includes(":")) return false;
  try {
    const parsed = new URL(`http://[${host}]/`);
    return parsed.hostname.startsWith("[") && parsed.hostname.endsWith("]");
  } catch {
    return false;
  }
}

function isIpLiteral(host: string): boolean {
  return isIpv4Literal(host) || isIpv6Literal(host);
}

function canonicalizeDomainHost(rawDomain: string): string | null {
  if (rawDomain.startsWith(".") || rawDomain.includes("..")) return null;
  const trimmed = rawDomain.endsWith(".") ? rawDomain.slice(0, -1) : rawDomain;
  if (!trimmed || trimmed.length > MAX_DOMAIN_LEN) return null;
  const labels = trimmed.split(".");
  for (const label of labels) {
    if (!label || label.length > 63) return null;
    if (label.startsWith("-") || label.endsWith("-")) return null;
    if (!/^[a-z0-9-]+$/.test(label)) return null;
  }
  return trimmed;
}

function extractHostFromUrl(parsed: URL): string | null {
  const rawHost = parsed.hostname.toLowerCase();
  if (!rawHost) return null;
  if (rawHost.startsWith("[") && rawHost.endsWith("]")) {
    return rawHost.slice(1, -1);
  }
  if (isIpv4Literal(rawHost)) return rawHost;
  return canonicalizeDomainHost(rawHost);
}

/**
 * Normalize one domain allowlist entry to a canonical lowercase bare hostname
 * or IP literal, matching `crates/nession-chrome/src/auth.rs` 1:1.
 */
export function normalizeAllowedDomain(raw: string): string | null {
  if (typeof raw !== "string" || isControlChar(raw)) return null;
  const trimmed = raw.replace(/^ +| +$/g, "");
  if (!trimmed || trimmed.length > MAX_DOMAIN_INPUT_LEN || /\s/.test(trimmed)) return null;

  const lower = trimmed.toLowerCase();
  const schemeSep = lower.indexOf("://");
  if (schemeSep !== -1) {
    const scheme = lower.slice(0, schemeSep);
    if (scheme !== "http" && scheme !== "https") return null;
    if (lower.includes("*")) return null;
    try {
      const parsed = new URL(lower);
      if (parsed.username || parsed.password) return null;
      return extractHostFromUrl(parsed);
    } catch {
      return null;
    }
  }

  if (FORBIDDEN_PREFIXES.some((prefix) => lower.startsWith(prefix))) return null;

  const withoutWildcard = lower.startsWith("*.") ? lower.slice(2) : lower;
  if (withoutWildcard.includes("*")) return null;

  const hostAndPort = withoutWildcard.split(/[/?#]/, 1)[0] ?? "";
  if (!hostAndPort || hostAndPort.includes("@")) return null;

  if (!hostAndPort.startsWith("[")) {
    if (isIpv6Literal(hostAndPort)) {
      try {
        const parsed = new URL(`http://[${hostAndPort}]/`);
        return extractHostFromUrl(parsed);
      } catch {
        return null;
      }
    }
    const colon = hostAndPort.lastIndexOf(":");
    if (colon !== -1) {
      const hostPart = hostAndPort.slice(0, colon);
      const portPart = hostAndPort.slice(colon + 1);
      if (hostPart.includes(":") || !portPart || !/^[0-9]+$/.test(portPart)) {
        return null;
      }
    }
  } else if (hostAndPort.endsWith(":")) {
    return null;
  }

  try {
    const parsed = new URL(`http://${hostAndPort}`);
    if (parsed.username || parsed.password) return null;
    return extractHostFromUrl(parsed);
  } catch {
    return null;
  }
}

/**
 * Normalize, deduplicate, and bound an allowlist loaded from storage.
 */
export function normalizeAllowedDomains(entries: readonly unknown[]): string[] {
  if (!Array.isArray(entries)) return [];
  const seen = new Set<string>();
  const out: string[] = [];
  for (const item of entries) {
    if (typeof item !== "string") continue;
    const normalized = normalizeAllowedDomain(item);
    if (!normalized || seen.has(normalized)) continue;
    seen.add(normalized);
    out.push(normalized);
    if (out.length >= MAX_ALLOWED_DOMAINS) break;
  }
  return out;
}

/**
 * Strictly validate an `http:` or `https:` URL without userinfo credentials
 * and return its canonical lowercase host or IP literal.
 */
export function extractCanonicalHost(rawUrl: string): string | null {
  if (typeof rawUrl !== "string" || isControlChar(rawUrl)) return null;
  try {
    const parsed = new URL(rawUrl);
    if ((parsed.protocol !== "http:" && parsed.protocol !== "https:") || parsed.username || parsed.password) {
      return null;
    }
    if (parsed.origin === "null") return null;
    return extractHostFromUrl(parsed);
  } catch {
    return null;
  }
}

/**
 * Match a canonical host against a canonical allowlist entry.
 * IP literals match exact host only; domain names match themselves and any
 * strict dot-boundary subdomain (`notgithub.com` never matches `github.com`).
 */
export function hostMatchesAllowedDomain(host: string, allowed: string): boolean {
  if (!host || !allowed) return false;
  if (isIpLiteral(host) || isIpLiteral(allowed)) {
    return host === allowed;
  }
  if (host === allowed) return true;
  return host.length > allowed.length && host.endsWith(`.${allowed}`);
}

export function isUrlAllowedByAllowlist(
  rawUrl: string,
  allowlistEnabled: boolean,
  allowedDomains: readonly string[],
): boolean {
  const host = extractCanonicalHost(rawUrl);
  if (!host) return false;
  if (!allowlistEnabled) return true;
  return allowedDomains.some((allowed) => hostMatchesAllowedDomain(host, allowed));
}
