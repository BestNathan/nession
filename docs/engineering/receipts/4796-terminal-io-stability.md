# #4796 terminal-io focused-run receipt

- Issue: [#4796](https://github.com/BestNathan/nession/issues/4796)
- Pull request: [#4846](https://github.com/BestNathan/nession/pull/4846)
- Collected: 2026-12-01 (UTC)
- Tested revision: `bb870536040d4351fad9f75403cb0028f4feffab`
- Consumer: PR-stage `Acceptance / Orchestrator` Agent for SC-01/SC-02
  (`when: pr`, `method: agent`). This is developer-run evidence, not a trusted
  CI receipt; the trusted exact-head runs are linked separately below.

## Tested source binding

The repeated runs below executed on a checkout at
`bb870536040d4351fad9f75403cb0028f4feffab`. This receipt is committed in a
later commit whose only added files are this receipt and its index entry in
[README.md](README.md); the behavior files keep these Git blobs and SHA-256
digests:

| File | Git blob | SHA-256 |
| --- | --- | --- |
| `e2e/acceptance/shared/terminal-file-links.cjs` | `b2f869c552de51b0c7e290b49915bf60a7b94d5b` | `35fd53495ab7004df5191beb1a330c59edce55056e6fb0aad8c0a53afaf7e08b` |
| `e2e/tests/browser/terminal-io.spec.ts` | `b6fe2bb469418badb4ddcb3711f45705334a8352` | `6485a2a94c5ffeb1225f6a85b2c182cb70ea247f87dfd2e2dfccf91a9bb76661` |
| `web/src/app/experiences/web/useFilesWebSwitchGuard.ts` | `449e1156833f296946ffee2da119a08fe95e2742` | `75a3788ece90a1ba7612013da521f6434cc912b8dbed7851f1dbaf6e3d3c1a82` |
| `web/src/app/experiences/web/__tests__/unit/useFilesWebSwitchGuard.test.tsx` | `9a5cec086b2a024d0b41d30d74d5b7234345d5cc` | `f5ceef770327b1900425aaa8d58f4c8a1244e3a1c67ece66bee9f70da6665d48` |

## Environment

- macOS Darwin 27.2.0 (arm64), Node `v24.16.0`, Playwright `1.62.1`.
- Each invocation starts an isolated `full-stack-local` runtime: real
  `nession-server`, `nession-agent`, a private tmux socket and the production
  Web build (`web/dist`) under a fresh run root. Cases use the canonical
  `./e2e/run acceptance --stage pre-merge --profile full-stack-local` runner,
  one isolated runtime per Case.

## Retries disabled

Every command passes `--retries=0 --workers=1`. The explicit CLI flag overrides
the `e2e/playwright.config.ts` default `retries: process.env.CI ? 2 : 0`. The
line reporter records one `[n/N]` line per attempt and the summary line
(`N passed`); a retried attempt would add a `flaky`/`failed` marker. The logs
below contain exactly one `[1/20]` … `[20/20]` (and `[1/10]` … `[10/10]`) line
each and no retry marker.

## Results at the tested revision

### File-reference group (4 tests)

```text
CI=true NESSION_TARGET_SHA=bb870536040d4351fad9f75403cb0028f4feffab \
  npx playwright test tests/browser/terminal-io.spec.ts \
  --grep "Terminal file references" --retries=0 --workers=1 --reporter=line
```

`4 passed (44.6s)`:

- `tests/browser/terminal-io.spec.ts:1483` — Web: clicking path:line:column opens Files at that position
- `tests/browser/terminal-io.spec.ts:1510` — Web: a reference activated across an agent transport loss recovers
- `tests/browser/terminal-io.spec.ts:1564` — Web: re-activating the same file at another location repositions the mounted editor
- `tests/browser/terminal-io.spec.ts:1593` — Web: a relative reference from the filesystem root never falls back into the source root

### Focused positive test, 20 first attempts

```text
CI=true NESSION_TARGET_SHA=bb870536040d4351fad9f75403cb0028f4feffab \
  npx playwright test tests/browser/terminal-io.spec.ts \
  --grep "clicking path:line:column" --repeat-each=20 --retries=0 \
  --workers=1 --reporter=line
```

`20 passed (2.8m)`. The log records one line for each of `[1/20]` through
`[20/20]` for
`terminal-io.spec.ts:1483:7 › Terminal file references › Web: clicking path:line:column opens Files at that position`,
with no `flaky`, `failed` or retry markers.

### Fault-injection test, 10 first attempts

```text
CI=true NESSION_TARGET_SHA=bb870536040d4351fad9f75403cb0028f4feffab \
  npx playwright test tests/browser/terminal-io.spec.ts \
  --grep "transport loss recovers" --repeat-each=10 --retries=0 \
  --workers=1 --reporter=line
```

`10 passed (1.9m)`, with one line for each of `[1/10]` through `[10/10]` for
`terminal-io.spec.ts:1510:7 › Terminal file references › Web: a reference activated across an agent transport loss recovers`.

### Existing file-link Acceptance Cases

Each Case ran on its own isolated full-stack runtime with
`--sha bb870536040d4351fad9f75403cb0028f4feffab --stage pre-merge`.

| Case | Result | Tests | Assertions | Execution ID |
| --- | --- | --- | --- | --- |
| `#3187 SC-02` | Pass | 2/2 | 153 | `4c822bd44bc010411d6b0efc6f65df664343ca30f416a5973fc0723d3ad5dda6` |
| `#3187 SC-03` | Pass | 1/1 | 203 | `f004020874acc01c6ecb2619bd24f2eb3cf816dbcf1d551bfc3b6c377c8e7807` |
| `#3187 SC-04` | Pass | 1/1 | 179 | `7c382270ae54991daebf4500c15e396c7b53df1b0c8471b644236a17ee5620d2` |
| `#3187 SC-05` | Pass | 2/2 | 310 | `edff39524ad12d3e480c59d11ec38533508f42ec28135a1362a3866d39454628` |
| `#3187 SC-06` | Pass | 3/3 | 213 | `f32ab37b43fdf448c617ff44a09577c296802478fc8c9c2071f841992c280ad7` |
| `#3414 SC-02` | Pass | 2/2 | 247 | `98b35fef7699f7be7b14800fdfeefdb75aae350febb18ff73fbcd615b1c633f7` |
| `#3562 SC-02` | Pass | 1/1 | 86 | `59cb0d7dbdfeb4027810a5b4083a74a0052a71043cfb901df220b4adb48ae0a7` |

Totals: 7/7 Pass, 12 tests, 1391 assertions, `skipped=0`, `flaky=0`.

## First-failure evidence (v1.2.0 Full regression)

- Run [46297875871](https://github.com/BestNathan/nession/actions/runs/46297875871)
  attempt 1 at `a6a75031b2a41b611cb3f1f426190b68ac010b6f` recorded
  `terminal-io` as flaky: `expected=533 skipped=0 unexpected=0 flaky=1`.
- First attempt (retry 0) failed after 15633 ms at
  `e2e/acceptance/shared/terminal-file-links.cjs:397`: the Files Web layout was
  visible but `locator('.cm-editor')` was not found within 5000 ms.
- Retry 1 passed in 7820 ms.
- Recovered artifact names from that run: `full-regression-playwright.json`,
  `full-regression-assertions.json`, `full-regression-failure-candidate.json`,
  and the HTML report/trace under `playwright-report/` and `test-results/`.
  The failure text above is quoted from the recovered Playwright JSON, not from
  the retry.

## Trusted exact-head CI at the tested revision

- `CI / Quality Gate` run [46663972132](https://github.com/BestNathan/nession/actions/runs/46663972132): success.
- `E2E / Tests` run [46663972230](https://github.com/BestNathan/nession/actions/runs/46663972230):
  success; the trusted selection step recorded `mode=selected, selected: terminal-io`,
  and the suite reported `237 passed (8.0m)`.
- `Acceptance / Case Smoke` run [46663972145](https://github.com/BestNathan/nession/actions/runs/46663972145): pass.

## Limits

- Local focused runs are developer evidence; the trusted E2E and Case receipts
  remain the authoritative CI evidence.
- This receipt is a point-in-time attestation. A later change to the tested
  behavior files requires a new receipt; do not edit this one to look newer.
