---
title: "Browser reachability probe and packaged front-door contract"
description: "The reserved credential-free /probe: Rust-owned 204/marker/no-store/CORS, exact-match forwarding through every packaged Nginx front door, and the boundary between an HTTP observation and WebSocket authority"
topic: engineering
categories: ["architecture", "websocket", "probe", "reachability", "deployment", "ingress"]
status: verified
created_at: 2026-11-29T07:50:00Z
updated_at: 2026-11-29T07:50:00Z
sources: ["https://github.com/BestNathan/nession/blob/d747e5f85a4ffeba24aba42e5b01e30a360ee1e5/docs/architecture/websocket-runtime.md", "https://github.com/BestNathan/nession/blob/d747e5f85a4ffeba24aba42e5b01e30a360ee1e5/deploy/nginx.conf.template", "https://github.com/BestNathan/nession/blob/d747e5f85a4ffeba24aba42e5b01e30a360ee1e5/deploy/entrypoint-server.sh", "https://github.com/BestNathan/nession/pull/4762", "https://github.com/BestNathan/nession/issues/4760"]
---

# Browser reachability probe and packaged front-door contract

## Decision

The browser reachability probe is a credential-free `GET /probe` on the same
HTTP listener and authority as the WebSocket. `nession_runtime::probe` is the
only response owner: `204 No Content`, `Cache-Control: no-store`,
`Nession-Probe: v1`, and CORS exposure of that marker. The Server echoes an
Origin its existing allowlist already approved (with `Vary: Origin`); the Agent
P2P listener has no Origin allowlist and answers any Origin with a
credential-free wildcard. Neither sets `Access-Control-Allow-Credentials`. The
probe allocates no pending-auth slot, touches no database/tmux/business
protocol, and states only "this HTTP path responded" — never peer identity, WS
upgrade/authentication readiness or Session authority.

Every packaged front door — the shared `deploy/nginx.conf.template` used by the
Server and Agent full/prebuilt images, and the entrypoint-generated `443 ssl`
block — carries an exact-match `location = /probe` ahead of the Web SPA. It
forwards `GET`/`OPTIONS`, the original `Origin`, and the
`Access-Control-Request-{Method,Headers,Private-Network}` preflight headers to
the same Rust backend as `/ws`, over HTTP/1.1, with no synthesized response,
redirect, cache or proxy-side CORS policy. A `/probe` that falls into the SPA
returns `200 text/html` with no marker/exposure and is correctly rejected by
the browser.

## Evidence

- Canonical contract: `docs/architecture/websocket-runtime.md` (Reachability
  probe and physical dial deadline) and `docs/architecture/web.md`.
- Deterministic Gate `probe-proxy-contract` validates the shared template, the
  generated HTTPS block and all four Dockerfile variants, with negative
  fixtures for missing/synthesized/origin-stripped/SPA-ordered blocks.
- Issue #4760 source-aligned Cases: SC-01 (real packaged `runtime-tools`
  containers for server/agent × full/prebuilt against real Rust Server/Agent,
  plus the generated TLS front), SC-02 (real Chromium cross-origin Fetch through
  the packaged proxy, generic-204/redirect/HTML/denied-Origin negatives and a
  healthy-WS check) and SC-03 (deployed staging; Pending without a trusted
  LAN/VPN runner).
- Measured on deployed staging `800a99d` before the fix through the real
  private ingress: `GET /probe` on both Server and Agent authorities returned
  the Web SPA (`200 text/html`) and `OPTIONS` returned nginx `405`; the Rust
  probe owner was never reached. After the `da2b2880` rollout, the same
  read-only private-hostname probe returned `204` + `Nession-Probe: v1` +
  `no-store` on both authorities over HTTP and HTTPS, with the Server echoing
  the approved Origin and the Agent using the credential-free wildcard; a real
  Chromium page at `http://staging.nession.nhome.local` read the marker
  cross-origin from the Agent authority with exactly one GET and no preflight,
  while `/health`, `/api`, `/mcp` and the SPA fallback stayed unchanged.
- PR #4762.

## Related knowledge

- [Nession WebSocket runtime architecture and message dispatch](nession-websocket-runtime-architecture-and-message-dispatch.md)
- [WebSocket runtime observability and reliability](websocket-runtime-observability-and-reliability.md)
- [WebSocket stream delivery and recovery](websocket-stream-delivery-and-recovery.md)

## Limits / when to revisit

- A probe success does not prove WS readiness, authentication, identity or
  Session authority. A probe failure means "no response in this observation",
  not proof of physical network loss: CORS, TLS, mixed-content and private
  network policy are indistinguishable in the browser.
- Private Network Access response headers cannot override Chromium's
  local-network permission or mixed-content rules; the Cases exercise current
  Chromium behavior and claim nothing beyond it.
- The probe is not a latency SLO; no production timing target is claimed.
- Formal deployed acceptance of the private `nhome.local` authorities requires a
  trusted LAN/VPN-capable runner. A hosted runner records Pending with the
  DNS/TCP evidence rather than mislabeling the route/policy blocker as a
  product failure.
