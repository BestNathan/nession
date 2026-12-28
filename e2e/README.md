# E2E, Scenarios and Issue/SC Acceptance

Nession verifies real runtime behavior with a **shared full-stack Runtime
Harness**. It provisions the Server, Agent, isolated tmux and Web stack.
Playwright is one consumer of that runtime for browser regressions; it is
not the owner of Server/Agent lifecycle.

## Repository layout

```text
e2e/
├── run                          # canonical CLI (list, validate, runners)
├── runner/
│   ├── runtime/full-stack.js    # full-stack provision / cleanup
│   ├── drivers/                 # browser and verifier adapters
│   └── collectors/              # opt-in, bounded observations
├── acceptance/cases/<issue>/<SC>/ # Case manifests and source verifiers
├── scenarios/                   # scenario.yaml + reproduction scripts
├── tests/browser/               # Playwright regression / visual specs
├── tests/browser/__snapshots__/ # committed Linux fixture baselines
├── fixtures/                    # server/agent and terminal fixtures
├── helpers/                     # browser assertions and fixture helpers
├── runtime.ts                   # regression-only paths, ports and socket
├── globalSetup.ts               # calls the shared Runtime Harness
└── playwright.config.ts
```

Inspect the canonical catalog and validate manifests without running the stack:

```bash
./e2e/run --list
./e2e/run --validate
```

The `Acceptance Cases` workflow discovers Issue contracts and selects Cases
by stage, then invokes `e2e/run acceptance` against an exact checkout SHA.
A Case that **transitively** drives Playwright must declare a real
`type: browser` verifier in its manifest; do not invent schema flags or
install browser dependencies for protocol-only Cases. Source verifiers are
internal execution steps, not independent privileged workflow entrypoints.
Results require **trusted ingestion** before they can update an Issue's SC;
immutable evidence is stored on `acceptance-results`, not on the source branch.

## Stable E2E Tests file IDs

The long-lived regression catalog is **only** `e2e/tests/**/*.spec.ts`. Every runnable
spec has a stable filename-derived ID (without `.spec.ts`), unique across subdirectories.
Each file should test one coherent scenario; related assertions and viewport/transport
variants may share the file, but unrelated behavior should be split. No separate
mutable ID registry or source-code-to-E2E graph is maintained.

```bash
./e2e/run test --list                           # metadata only; safe locally
# Run only in authorized CI with the provisioned full stack:
./e2e/run test --id terminal-io --id login
./e2e/run test --all
```

The 21-spec inventory from #1512 remains pinned in migration-parity.json. The
conversation regression was split by behavior into focused Web, narrow Web,
scroll ownership and App specs without moving the 43 canonical visual PNGs. The
PNG hashes pin the current approved baselines; an intentional visual change
updates them through the canonical snapshot run and the manifest together.

The established full regression Gate stays `e2e-playwright`. Issue-owned selection
and trusted per-ID result publication are separate follow-up requirements (#1701/#1702).

## Execution policy

**Do not run the full E2E suite on a development machine.** It starts real
Rust processes and tmux servers, with possible orphan cleanup risks.
Do not run `pnpm exec playwright test`, `pnpm test`, headed tests, local snapshot
regeneration or `CI=true` to bypass the rule. Some specs have CI-specific
skip guards, but not every test does; the policy applies to the entire suite.

Local, non-executing discovery is allowed:

```bash
cd e2e
pnpm --dir .. --filter nession-e2e --fail-if-no-match install --frozen-lockfile
pnpm exec playwright test --list
```

For interaction work use a controlled dev UI and browser tooling, then submit
a focused Regression, Scenario or Acceptance Case for CI verification.

The [E2E Tests workflow](../.github/workflows/e2e.yml) runs on pushes to
`staging`, PRs targeting **`staging` or `main`**, and manual dispatch.
It installs tmux and Chromium, uses Node.js **24**, builds Server, Agent and
Web, invokes the canonical browser design gate, then uses
`./gates/run e2e-playwright` to run the canonical E2E CLI and Playwright.
From the repository root, manual snapshot regeneration invokes `./e2e/run test --suite fixture-visual
--update-snapshots=all` outside that Gate.
The job timeout is **20 minutes**; CI retries tests twice, as configured in
`e2e/playwright.config.ts`. The workflow checks out and passes the exact
target SHA to the Runtime Harness.

## Shared runtime and isolation

`e2e/globalSetup.ts` delegates to
`e2e/runner/runtime/full-stack.js` and returns its cleanup callback.
Every run owns a short, manifest-backed Test Runtime root
(`/tmp/nession-e2e.<random>`) created by
`e2e/runner/runtime/test-runtime.js` (#4597). The regression profile leases a
free port block (`E2E_SERVER_PORT`, `E2E_AGENT_PORT`,
`E2E_STALLED_PROBE_PORT`, `E2E_WEB_PORT`) and exports the run-scoped
`E2E_*_URL`/`E2E_RUN_DIR` constants from `e2e/runtime.ts`; tests must import
those constants instead of writing fixed ports or `/tmp/nession-e2e`.
Two independent runs can coexist because neither the root nor the ports are
fixed. The harness refuses a caller-supplied home/socket outside its verified
root and removes only verified owned paths during teardown.

The run root also owns `HOME`, `NESION_HOME`, `NESION_RUNTIME_DIR`, `TMPDIR`,
XDG/tool config roots and git configs. Child processes are built with
`sanitizedEnv(...)`, not `...process.env`. The full contract is in
[docs/engineering/test-runtime-isolation.md](../docs/engineering/test-runtime-isolation.md).

### Agent CLI version under test


The full-stack harness is product-neutral: it does not assume a host `claude`
installation. A caller may pass `agentCliVersions` to
`startFullStackRuntime` (or set `NESSION_AGENT_CLI_VERSIONS` to a JSON object)
to install an exact CLI version into the isolated runtime home and prepend it
to the Agent's `PATH`:

```text
{"claude":"2.1.326"}
```

Only exact versions are accepted; `latest`/tags are refused because the
evidence must name the version that ran. The requested and resolved versions
are recorded in the runtime's `runtime.json` under `agent_cli`. Adding another
agent CLI provider is one installer entry plus its adapter tests. The product
itself never gates on a version: it attempts the CLI's observation command and
reports `Unsupported`/`CannotObserve` rather than refusing an unlisted version.
The interactive CLI launched in a Session still resolves through that shell's
own startup files; the version selection governs the Agent's probe/plugin
operations.

Each run carries its own `NESSION_TMUX_SOCKET` under the run root and executes
tmux with `-S <socket>`, never the user's default server. **Do not use
`TMUX_TMPDIR` as a substitute**: tmux can ignore it inside an existing tmux
session (#574). `scripts/check-tmux-socket.sh` guards the invariant.

Hard-killed runs can leave isolated sockets or tmux servers. Inspect and
reclaim only verified, owned test directories:

```bash
./scripts/sweep-test-sessions.sh
./scripts/sweep-test-sessions.sh --kill
```

## Regression and visual checks

Regression specs under `e2e/tests/browser/` cover login, Session lifecycle,
terminal I/O/attach/replay and UI/capability contracts. The current
shell-ready helper is **`e2e/helpers/shell.ts` → `waitForShell`**;
the old `sessionFirst.ts` / `waitForSessionFirst` helper was removed.
Some browser regression flows use a direct `server_url` query parameter
(`E2E_SERVER_URL` from `e2e/runtime.ts`) rather than Vite's preview proxy.
Terminal output assertions inspect the xterm buffer through the mounted
`xtermInstance`, since Canvas/WebGL glyphs are not DOM text.

On failure use CI logs and published artifacts. Where `playwright-report`
is available:

```bash
gh run download <run-id> --name playwright-report
pnpm exec playwright show-report playwright-report
```

Canonical visual snapshots are defined by the focused `fixture-visual*.spec.ts`
files and matching directories under `e2e/tests/browser/__snapshots__/`.
Their names include `-linux`; rely on the spec and files for the complete
current set rather than a duplicated filename table. The fixture clock is
frozen by `e2e/helpers/fixtureVisual.ts`.

For intentional visual changes, **manually dispatch** the E2E workflow with
`update_visual_snapshots` enabled, download/review its snapshot artifact
and commit approved differences. The workflow uses
`--update-snapshots=all`; an unqualified update may silently leave
small-but-real drift below the comparison tolerance.

## Deployed Staging: read-only observation, not a remote Case

`Deploy / Identity` runs `scripts/remote-staging-observe.mjs` on trusted
`main` through the existing GOST/WSS Kubernetes API tunnel. The
`remote-staging` observation profile reads two bounded Deployment/Pod
snapshots and persists a sanitized, source/digest/UID-bound
`remote_observation` within the canonical deployment Run Store record. Its
`evaluation` is always `null` and the source workflow has no Issue-write
permission.

The `./e2e/run acceptance` CLI and `Acceptance / Cases` still admit only
`full-stack-local` execution: no target-source Case or Playwright code may
run with tunnel credentials. Do not label a successful deployed observation a
remote Application E2E Pass; see [the remote profile contract](../docs/architecture/e2e-remote-profiles.md).

## Observation is not acceptance

`e2e/runner/collectors/opt-in-observations.cjs` is **default-disabled**.
A trusted consumer may explicitly opt into allowlisted Protocol observations,
bounded Browser/Terminal counts, collector-worker Process metrics and opaque
artifact references. It does not authorize host-wide process inspection,
private-cluster telemetry or access to credentials. Observations carry
`evaluation: null`, **not** an Acceptance verdict; retention metadata is
finite (up to 90 days). Raw terminal text, WebSocket frames, URLs, cookies,
headers, environment variables and process arguments must not be collected.

See [root contributor rules](../CLAUDE.md) and
[Terminal requirements](../docs/design/terminal/README.md).
