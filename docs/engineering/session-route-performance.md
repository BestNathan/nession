# Session route performance evidence

Requirement [#4991](https://github.com/BestNathan/nession/issues/4991) covers Auto Session attachment and recovery. The controlled fixture measures the Session runtime using the same mock Agent transport and Vitest virtual clock for both strategies. Chromium continuity, real tmux output and user input are exercised by the separately staged Cases.

## Run the comparison

Use the pinned Web dependencies on the revision being reviewed. Capture its full SHA beside the emitted `SESSION_ROUTE_BENCHMARK` rows.

```bash
git rev-parse HEAD
npm --prefix web test -- --disableConsoleIntercept src/platform/session-runtime/__tests__/unit/SessionRuntime.test.ts -t benchmarks
```

The [runtime fixture](../../web/src/platform/session-runtime/__tests__/unit/SessionRuntime.test.ts) contains both comparisons. The two unavailable candidates never settle the physical dial. The third candidate opens in 50 ms and authenticates in 100 ms. Serial and racing samples use the same timings. The serial baseline selects the compatibility transport. The racing candidate uses the Agent preparation capability. The single-address readiness fixture adds a 25 ms parser delay after a confirmed attachment; it starts the recovery clock when the client observes the disconnect.

## Controlled results

The source run used a Darwin arm64 development runner with Vitest 4.1.9 and virtual timers. Each scenario had 30 samples and all 30 succeeded. Percentiles use nearest rank.

| Scenario and completion milestone | p50 | p95 | p99 | Socket high-water |
| --- | ---: | ---: | ---: | ---: |
| Serial, two unavailable candidates, confirmed attach | 10,150 ms | 10,150 ms | 10,150 ms | 1 |
| Race, two unavailable candidates, confirmed attach | 650 ms | 650 ms | 650 ms | 3 |
| Healthy selection to synchronized stream and parser-applied output | 175 ms | 175 ms | 175 ms | 1 |
| Detected loss to synchronized stream and parser-applied output | 175 ms | 175 ms | 175 ms | 1 |

In the race the third dial starts at 500 ms. In all fixtures disposal leaves zero active sockets. The assertions require the correct attached generation, a verified terminal baseline and a parser-applied output sequence for the stream-ready milestone. They also check a diagnostic sink that throws during the dial phase.

The duration events use a closed phase vocabulary for discovery, dial, auth, commit, Relay readiness, attachment confirmation, usable synchronized stream and first parser-applied output. Usable records the verified stream cut with a mounted viewport, including a valid empty stream. The record carries the phase, duration and recovery state. The CI browser Cases measure continuity and actual terminal interaction with the real Server, Agent and tmux. These virtual-clock results describe the controlled fixture and make no production latency claim.

## Related exact-source tests

- The runtime test named `ranks actual initial and standby dials from current browser observations` stubs today's scheduler observations and checks the actual route chosen for both dials. `AddressAttachPolicy` keeps a URL-keyed failure set while the preparation race tracks flights by URL; the next launch reads the latest browser facts from the scheduler. The [policy tests](../../web/src/platform/attach/__tests__/unit/AddressAttachPolicy.test.ts) exercise rank-only continuity and selecting an untried URL after a failed URL moves to the end.
- The [race tests](../../web/src/platform/attach/__tests__/unit/ConnectionRace.test.ts) check launch spacing, retirement of removed candidates, per-episode and page-wide limits, loser cancellation, and settlement at the deadline. The runtime tests exercise real capability binding of the winning transport, bounded unavailability and retry, Relay readiness, and correlated retirement after an ambiguous commit.
- The runtime credential tests assert that a stale issuer reply cannot replace newer membership or a newer token. The runtime budgets discovery, preparation and commit against the timestamp supplied by the selection path.
