/**
 * Derive the Server WebSocket URL from the page's own protocol and host
 * (#4588).
 *
 * An HTTPS page always derives `wss` — never a cleartext `ws` downgrade — and
 * an HTTP page (the preserved `nhome.local` LAN behavior) derives `ws`. The
 * host is carried verbatim, so the canonical single-label `bestnathan.top`
 * hosts and the `nhome.local` hosts both work without any hardcoded hostname.
 * This is the one client-side scheme-derivation owner; candidate agent
 * addresses are never scheme-rewritten (see `addressSelection.ts`).
 */
export function deriveServerSocketUrl(protocol: string, host: string): string {
  const scheme = protocol === 'https:' ? 'wss' : 'ws';
  return `${scheme}://${host}/ws`;
}

/**
 * Derive the Server HTTP(S) origin from the configured WebSocket URL (#5581).
 */
export function deriveServerHttpOrigin(serverSocketUrl: string): string {
  try {
    const parsed = new URL(serverSocketUrl);
    const httpProtocol = parsed.protocol === 'wss:' || parsed.protocol === 'https:' ? 'https:' : 'http:';
    return `${httpProtocol}//${parsed.host}`;
  } catch {
    const protocol = typeof window !== 'undefined' ? window.location.protocol : 'http:';
    const host = typeof window !== 'undefined' ? window.location.host : '127.0.0.1:8080';
    return `${protocol === 'https:' ? 'https' : 'http'}://${host}`;
  }
}
