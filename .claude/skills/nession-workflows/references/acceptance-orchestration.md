# SC Acceptance Orchestration — operational contract and future deployment boundary

See the [SC format](../../../../docs/architecture/acceptance-sc-format.md)
for proof selection and [CI/CD](../../nession-cicd/SKILL.md) for integration.
This reference maps declared proof to workflows. Contracts retain historical
merged staging and Report stage adapters.

## Logical plan example

```yaml
acceptance:
  SC-01:
    when: pr
    method: agent

  SC-02:
    when: pr
    method: case

  SC-03:
    when: merged
    branch: main
    method: case

  SC-04:
    when: deployed
    environment: staging
    method: case
```

This is the **supported constrained Issue grammar**, validated by `scripts/acceptance-plan.mjs` and the owning Issue/Gate contracts. If present, the plan must cover every SC; its effective legacy runner stage is derived when the Report has no Stage column, or checked against any explicitly declared historical Stage. Case manifests describe execution, not independent authority for SC selection.

New `when: merged` entries use `branch: main`; the parser retains the historical staging branch selector. Exact target SHA and source commit association must be recorded.

## Target dimensions

| Dimension | Values / identity | Rule |
|---|---|---|
| When | `pr` | Proof about exact PR **head SHA**, including after merge when authenticated at that original head |
| When | `merged` | Proof about exact merged branch/commit SHA, with `branch` retained as target selection |
| When | `deployed` | Proof of a real rollout bound to environment + artifact digest/revision; no merge-as-deploy shortcut |
| Method | `agent` | Read-only code/test/CI examination, emits reasoned structured evidence |
| Method | `case` | Exact-source Case; E2E Runner provisions declared runtime/drivers and evaluates executed assertions |
| Result | `Pass`, `Fail`, `Pending`, justified `N/A` | Executor errors are separately recorded and are never synthetic product Fail/Pass |

Legacy stage migration guidance (not always one-to-one):

- Historical `pre-merge` reads as `when: pr` + original PR head SHA; new PR executions use `pr`.
- `staging` normally maps to `when: merged`, `branch: staging`, merged staging SHA.
- `post-merge` normally maps to `when: merged`, `branch: main`, main SHA **only when** the old SC meant main-branch verification. If the old SC actually requires observing production, map to `when: deployed` and explicitly verify deployed identity. No blind bulk conversion.
- Historical records keep their original stage/target semantics and remain immutable; compatibility readers translate only where justified.

## Agent vs Case proof — example: Terminal reliability

| SC | When / Target | Method | Required proof |
|---|---|---|---|
| Session stream authority and protocol invariants | PR head | Agent | Inspected code paths, exact file locations, versioned tests and relevant CI SHA |
| No parser-applied ACK before xterm write callback | PR head | Agent or Case as explicitly selected | If Agent: concrete tests and implementation trace; if runtime proof required: Case with controlled delayed parser |
| Reconnect replays without gaps | PR head in authorized full-stack CI | Case | Launch Server+Agent+tmux+Web, simulate disconnection/recovery, assert ordered bytes/sequences |
| Relay and P2P parity across client switch | PR head in authorized full-stack CI | Case | Simulate route switching and multi-client observation; capture assertions/timeline |
| Behavior against actual deployed environment | deployed digest | Case | Explicit deployed run with an authenticated revision/digest record; staging lanes have it today, production access and remote observation remain independently gated (#1616) |

The SC definition, **not the Agent's preference**, decides whether Agent-only proof is sufficient. No automatic Agent fallback if a mandatory Case is absent.

## Planner, executor, evaluator and result pipeline

```text
PR / merged push / explicit deployed Case or other manual request
  -> trusted SC plan + Issue association + immutable SC contract digest
  -> exact target & eligibility (when, target, method)
  -> dispatch:
       agent: read-only model tool access -> structured findings, telemetry
       case:  e2e/run acceptance -> real assertions, runtime evidence
  -> trusted evaluator: provenance, method, scope, SHA, contract, evidence
  -> canonical immutable Run Record -> single authorized Issue projector
  -> deterministic Issue closure
```

- **Planner** is a logical interface owned by Acceptance; it need not imply a single long-running GitHub Actions file. Avoid credential/trigger coupling that defeats `pull_request_target` boundaries.
- **Agent path**: can cite file paths/lines, source tests, exact workflow run URLs and SHA. Read-only tools (read/grep/glob; approved CI readers). Textual confidence alone is not sufficient evidence. Missing/ambiguous evidence -> `Pending`.
- **Case path**: unique source-aligned `e2e/acceptance/cases/<issue>/<SC>/case.yaml`; use Browser, Protocol, Terminal, Process and Collectors as required. The E2E Runner owns lifecycle, isolation, readiness, cleanup and actual operation simulation. All skipped/missing assertions/missing case cannot Pass.
- **Selection**: mandatory Case Coverage is computed solely for `method: case`. Agent SCs do not require a Case. There must be one authorized proof method per SC for a given evaluation context, except an explicitly versioned composite evidence policy.
- **Provenance**: SHA + Issue/SC digest + source/run attempt/trigger + trusted tooling revision + Case tree/revision or Agent provider/model + runtime/deployment identity + evidence handle/digest. Verify both the actual workflow run identity and the artifact contents. A manual arbitrary SHA replay needs a separately authenticated manual provenance contract; it cannot masquerade as the workflow trigger's head SHA.
- **Records**: raw immutable Run Records on one authoritative orphan results branch; large evidence via hashed links to external artifact storage. Metrics orphan branch is separate and tracks agent usage, not authoritative SC verdicts.
- **Projector**: single trusted updater enforces eligibility/currentness; Agent path and Case ingest must never race to overwrite one SC. Preserve rejected and historical evidence without projecting it as current acceptance.

## Active routing and historical adapters

- PR Agent evaluation runs through **Acceptance / Orchestrator** and **Agent /
  SC Acceptance**. Use authenticated original-head evidence for pending PR
  proof after merge.
- PR Cases use **Acceptance / Case Smoke** and **Acceptance / Case Ingest**.
  Rerun the original Smoke Run for original-head proof recovery. Merged-main
  proof uses the exact push SHA. Older staging selectors remain for historical
  contracts.
- Explicit deployed Cases require an authenticated deployment identity from the
  existing Store and an approved runner that can observe the real target.
  The workflow does not schedule deployment, and availability of identity
  readback alone does not establish remote application capability.
- Merge events, trusted acceptance projectors and the authorized `/accept`
  recovery path reuse the existing Issue lifecycle reconciler. See the
  [closure contract](../../../../docs/architecture/acceptance-sc-format.md#event-driven-issue-close-and-explicit-recovery).

## Historical independent staging/main verification

[Requirement #1674](https://github.com/BestNathan/nession/issues/1674) proves method and SHA separation in actual GitHub Actions: staging `9249399c1a09b713c67d98687aa49e96bdc802fa` Agent run `38255975987` and full-stack Case run `38255975783`; main merged SHA `01111075dc08afa931907ee268d2dd7376d037d1` Agent run `38258395366` and Case run `38258395018`, with trusted Case Ingest `38258723607` and independently stored Case records. Neither main nor staging run proves a production deployment. Use the active workflow and contract for current applicability.
