# Production standalone MCP (#4529 pilot, #4751 public activation)

Dedicated Argo CD Application, ClusterIP `nession-mcp-production:9090`, the
pinned CI-built MCP image `mcp-1.1.0` and the existing protected
`nession-mcp-inbound-production` / `nession-secret` credentials. Server, Agent
and UI are never changed by this overlay.

#4751 (linked from the internal-only pilot #4529 and the gateway parent #4719)
activates the reviewed public route:

```text
Client -> Cloudflare (Full strict, exact host)
       -> HK :443 (dedicated public SAN certificate + Cloudflare source ACL)
       -> WireGuard/gost -> Higress private HTTP :31693
       -> nession-mcp-production:9090
```

`ingress.yaml` is enrolled with the exact host `mcp-nession.bestnathan.top`,
exact `/mcp`, backend `nession-mcp-production:9090`, no `tls` block, explicit
`higress.io/ssl-redirect: "false"` and `higress.io/upstream-read-timeout:
"86400"`. Higress must not terminate business TLS or redirect the private HTTP
hop. The manifest is present in both the dormant and active states; enrollment
is what activates it.

## Operational order (owner-gated, not implied by this merge)

1. Nession main: registry activation + approval, deterministic contracts.
2. GitOps: this enrollment; ArgoCD syncs the Ingress; verify the live object
   annotations/UID and internal `/mcp -> 401`.
3. nitops: issue the distinct `mcp-nession.bestnathan.top` certificate (own key,
   SAN only that host) and deliver it over the restricted path.
4. nsible: install the certificate and the production HK vhost from the policy
   pinned to the activated Nession SHA; `nginx -t` + atomic reload; staging
   route/certificate unchanged.
5. Protected `Deploy / Configure Site` production `plan` -> `apply` -> `ssl-apply`
   under the `production` Environment required reviewers.
6. Probe authenticated `initialize`/`tools/list`/server agent-list, invalid-token
   401, public 401, direct-origin 403, alternate-path 404 and request-correlated
   HK/Higress logs. Record exact revisions, runs, artifacts and the rollback
   result. Never log tokens.

## Rollback

Remove `ingress.yaml` from `kustomization.yaml` (ArgoCD prunes only that
Ingress), then disable the Nession registry site and revert the HK vhost
policy. Cloudflare DNS deletion uses the reviewed `plan-delete`/`delete`
approval bound to the exact record. No staging route, certificate, or
production Server/Agent/UI workload is touched.

## Credentials

The backend credential references `nession-secret/auth-token` directly; the
inbound credential is `nession-mcp-inbound-production/token`. No staging
ciphertext or credential is reused.

Owner decision (#4751, linked from #4529): the exact `?token=...` query
credential is enabled in addition to Bearer. HK nginx logs `$uri` only and the
MCP service strips the query after authentication without logging the request
target. **Known and accepted:** the shared Higress gateway access log `path`
field may include the query string until the owner replaces this mechanism;
Higress logs must not be treated as credential-free, and never commit a token.
