# Source-aligned Acceptance Cases

Acceptance Cases are executable, source-aligned proofs for individual Requirement Success Criteria. They complement regression E2E and the existing trusted Requirement Acceptance updater/gates; they do not replace either.

## Creating a Case

The canonical layout is:

```text
e2e/acceptance/cases/<issue>/<SC>/
  case.yaml
  verify.js | verify.spec.js | ...
```

There is exactly **one Case per Issue/SC** and one independently reported result for that criterion. A Case can contain several verifier steps. Reusable implementation belongs under `e2e/acceptance/shared/`, but shared helpers are never independently accepted. Case manifests, schema and deterministic discovery are owned by `e2e/acceptance/contract/cases.mjs`; trusted workflow selection loads this implementation from its trusted checkout and treats target-SHA manifests strictly as data.

A minimal manifest:

```yaml
schema_version: 1
issue: 1474
criterion: SC-14
stage: pr
runtime: full-stack-local
verifiers:
  - type: browser
    entry: verify.spec.js
  - type: protocol
    entry: verify.js
result_policy: all-pass
```

Discovery is derived from the directory tree and manifest. There is no shared mutable registry file.

## Stage selection

Choose the effective Acceptance runner stage from the trusted Requirement contract: **derive it from `Acceptance Plan.when/branch/environment` for new canonical three-column Reports**, or use the explicit Stage for historical four-column Reports. See [SC authoring format](acceptance-sc-format.md).

- `pr`: source-aligned PR Case Smoke runs on the exact PR head. A selected `when: pr, method: case` criterion receives a formal Case verdict only after trusted main ingestion authenticates the original Run/Attempt, implementing PR/head, successful Case Job/Steps, artifact, required exact-head CI, Case Git tree and unchanged SC contract. `method: agent` remains independently evaluated; neither method substitutes for the other.
- `staging`: historical compatibility for evidence bound to a merged staging SHA.
- `post-merge`: evidence that can only be established after the main merge. A main merge alone is not evidence that production deployed.

Current Case manifests use `stage: pr` for PR-head smoke and retain exact old stage bytes for historical manifests. The manifest's compatibility `stage` must match the trusted **effective SC stage** (Plan-derived for new Issues, Report-derived for legacy Issues). This source-aligned Case metadata is an execution selector, not a second authority defining SC timing. Automatic `staging` and `main` runs pin `github.sha`; manual replay requires an exact 40-character SHA plus Issue, SC, stage and runtime profile.

**Method-specific Case Coverage:** the trusted `scripts/select-acceptance-cases.mjs` script is the canonical selector shared by the `Acceptance / Cases` workflow; workflow YAML must not independently compute SC eligibility. A Requirement declaring `## Acceptance Plan` requires an executable Case for **every eligible `method: case` SC** at the exact target stage; missing source Case is a blocking error rather than a warning. `method: agent` criteria do not require Cases. Historical Issues without a Plan retain only their already-present source-aligned Cases and are not retroactively required to provide Cases for every legacy Agent-accepted SC. Explicit `when: deployed` criteria are not eligible on a plain `main` push.

## Execution lanes

A manifest may declare `runner: standard | live-cli`; omission means `standard`.
`standard` Cases run in the ordinary batch and never receive a provider
credential. `live-cli` Cases need a real, authenticated external agent CLI and
run in a separate `Acceptance / Cases` step whose environment alone carries the
test gateway credential; that step fails closed when the gateway is absent.
The trusted selector routes each lane to its own selection, so the standard
lane neither selects nor reports a live Case missing, and PR Case Smoke is
pinned to `standard`. The CLI version under test is a workflow variable
(`CLAUDE_CODE_VERSION`), installed and resolved by the Case verifier and
recorded in its evidence; no product code admits or rejects a version.

Target-SHA Case code still executes in the credentialed step, so a live Case is
only as trustworthy as the reviewed merge that carries it. Use a disposable
test gateway credential, never a production secret.

An optional sibling `host.json` metadata file (`{"host": "github-hosted" |
"self-hosted"}`) declares a Case's native macOS host lane; absence means
`github-hosted`, and the manifest `case.yaml` itself rejects a duplicate `host`
field. Keeping the declaration beside the manifest preserves compatibility with
the trusted-main PR Case Smoke reader during rollout. The native macOS
capability has separate host lanes: `github-hosted` retains the clean, isolated
Intel runner required by launchd, clean-identity and other hosted-only proofs,
while `host: self-hosted` in `host.json` lets an eligible native macOS runtime
Case prefer the repository's self-hosted ARM64 runner (`nathan-hs-mac`, labels
`self-hosted`, `macOS`, `ARM64`, `hs-mac`).
The declaration is only valid for an isolated, standard-runner, `post-merge`
Case on a macOS-capable platform. The trusted selector routes each host lane
independently and treats the other lane's manual selection as an explicit empty
no-op; a launched self-hosted job verifies from trusted `main` workflow code,
before target checkout, that it is on macOS ARM64 and that a push target is the
exact `main` SHA or a manual target is a commit in `main`'s ancestry. Untrusted
PR code is never checked out on the self-hosted runner. Its Case harness still
owns child `HOME`, config, install, tmux, ports and process state, the runner
must use its preinstalled toolchain without mutating host services, and native
service-manager authorization is refused there. The launchd authorizer and
`nativeManagerEnvironment` guard remain hosted-only; `#5178` SC-05 stays on the
hosted lane. The trusted ingester accepts either native host job only with
exact GitHub job/label/step attestation and still binds paired native evidence
from the same source run.

## Runtime contract

`e2e/runner/runtime/full-stack.js` owns the real local full stack and `e2e/runner/drivers/` owns Browser/Protocol/Runtime verifier execution (including Playwright assertion reporting). Workflow callers dispatch via `./e2e/run acceptance` and the source Case evaluator is `e2e/acceptance/evaluator/run-case.mjs`; neither `acceptance/runtime` nor `acceptance/run-case.mjs` remains a public entrypoint:

- Nession Server;
- Nession Agent;
- isolated tmux socket;
- isolated Nession home/database/config;
- production Web build;
- per-run ports and readiness checks;
- guaranteed teardown.

Playwright is a verifier, not the runtime owner. Protocol and runtime verifiers use the same provisioned stack without launching a browser.

A `remote-staging` Case declares a bounded protocol assertion as data. The
`post-merge` stage is its compatibility stage. The Issue still declares
`when: deployed, method: case` and the exact environment supported by the assertion. A protected executor owns
the route and executes the fixed operation from trusted main. The assertion
cannot specify a URL, credential, command, or executable verifier. Local Case
selection and Case Smoke exclude the profile. Only independently authenticated
application evidence and matching start/end deployment identities can support a
remote Case verdict.

For `terminal-session-readback`, the Issue must own `staging-01` and its exact
snapshot. An owner dispatch runs `remote-issue-staging` from trusted main.
The management host runs `scripts/evidence/issue-session-broker.py` with the
immutable deployment receipt, the Issue/SC, exact source SHA and the verified
Codex package archive. The broker owns the slot credential and a disposable
Project, environment profile, fixture and Session. It listens on loopback,
creates a temporary protected ticket and prints only its port. The dispatch
supplies that port, and the broker revokes the ticket and cleans up its owned
resources. The workflow executes the fixed terminal assertion, reads native
conversation history and checks the live deployment fence before and after.
Ingest and closure authenticate the exact workflow attempt, Case declaration,
immutable deployment receipt, artifact and Run Store record. Other remote
assertions and environments remain subject to their existing gates.

### Isolated Git ordering (#974 SC-04)

The protected Issue Session job also supports one fixed Git assertion on
`staging-02`. The management operator must use the reviewed main checkout
(Node 24, Python 3.11+, Git) and the immutable receipt for the Issue-owned
allocation. The broker refuses a different issue, allocation, overlay, source
or workload generation. No model archive is needed for this operation.

```sh
python3 -B scripts/evidence/issue-session-broker.py --issue 974 --criterion SC-04 \
  --target "$DEPLOYED_MAIN_SHA" --receipt "$DEPLOYMENT_RECORD_PATH"
```

Use the printed loopback port for the existing owner-dispatched
`Acceptance / Cases` deployed job with profile `remote-issue-staging`, the
same target SHA, Issue and criterion, and environment `staging-02`.
Keep the one-use capability in the existing protected environment. Run one
lease at a time. Never start a second broker over a live lease.

The operator-side observer uses only the allocated pod pair and a fresh
Session. It checks malformed Git writes against the index, holds a valid
write at a bounded Git clean filter, then sends a guarded metadata change
and a query over the peer socket. Early completion, missing acknowledgments,
foreign instance IDs, failed cleanup or workload drift invalidate the proof.
The Git index and metadata revision are read back after release. The
application observation, deployment and cleanup must authenticate through
Case Ingest before closure. A deployment wake alone cannot settle this Case.

## Verifier choice

Use the narrowest evidence surface that proves the SC:

- **browser** — visible UI, navigation, focus, interaction, rendering or browser-observable behavior;
- **protocol** — WebSocket/wire behavior, server/agent routing and protocol state;
- **runtime** — files, process state, configuration, orchestration contracts, logs or lifecycle assertions.

A Case may combine verifier types. `result_policy: all-pass` is deterministic: any Error wins over Fail, Fail wins over Pending, and only concrete Pass from every verifier produces Case Pass. Skip or missing evidence is Pending, never Pass.

## Evidence quality

A passing verifier must emit concrete single-line evidence. Prefer facts such as exact protocol response, visible browser state, checked workflow identity, target SHA, Case tree SHA, artifact/checksum or durable record path. Do not use "tests passed", "looks good", or the verifier's own claimed status as the only proof.

Every Case result freezes:

- exact product `target_sha`;
- source-aligned `case_revision` and Case tree SHA;
- immutable SC contract digest;
- run id/attempt and execution id;
- runtime profile;
- verifier outcomes and evidence;
- infrastructure status and duration.

A `when: deployed` criterion additionally requires a `deployment` binding: `environment_id`, `deployed_source_sha` (which must equal `target_sha`), `attestation_execution_id`, `gitops_revision` and the immutable `image_digests` for every role in the receipt's contract. Version 2 Staging bindings also carry `identity_schema: 2` and `roles` (`agent`, `server`, `ui`, `mcp`); legacy bindings without them use the core three-role contract. The trusted evaluator compares `environment_id` with the Plan's declared environment; a mismatch is a cross-lane rejection, and a versioned binding whose roles disagree with the registered environment contract is rejected. Legacy branch-stage criteria must not carry the block. The receipt owner for the environment/digest identity is the read-only deployment identity chain (`scripts/deployment-identity-policy.mjs` and the `Deploy / Identity` workflow); the promotion role is [Staging deployment identity](deployment-identity.md). Projection re-derives the binding from the stored deployment record and rejects a missing, ambiguous or mismatched attestation; branch ancestry and PR association are not used for deployed proof.

Large browser traces/screenshots/logs stay in GitHub Actions artifacts. Compact immutable records are ingested separately.

## Automatic post-merge execution and historical staging routing

The repository-owned `Acceptance / Cases` workflow uses the same runner for both merged branches.

- historical staging push → `stage=staging`;
- main push → `stage=post-merge`;
- trusted `discover-ref <exact-sha>` resolves associated Requirement Issues from the PR(s) that produced the commit;
- only Case manifests whose Issue and stage match are selected;
- the target checkout is the exact SHA, not a moving branch name.

Manual `workflow_dispatch` accepts one Issue/SC/SHA/stage/runtime tuple and follows the same runner.

An authorized human may request a merged-branch Case from an **open native
Requirement/Bug Issue** with the exact comment `/case SC-NN`. The trusted
`Automation / Comment Router` derives the stage from the Issue Plan
(`method: case`) and the exact target from an Issue-associated merged PR
on `staging` or `main` whose commit is still in that branch's history
and contains the matching Case manifest. It supplies a source comment ID
to the normal manual `Acceptance / Cases` workflow; the workflow
independently verifies the original comment, Issue and immutable target
**before checking out the Case code**. It then produces the same source-bound
record and trusted ingester receipt as other manual Cases, with no alternate
Acceptance authority. Since GitHub suppresses recursive `workflow_run`
from `GITHUB_TOKEN`-origin dispatches, a separate Cases job waits until
all platform/host jobs have finished uploading artifacts and emits a
default-branch-only `repository_dispatch` of type `nession-comment-case-ingest`
carrying only the source Run ID; the privileged ingester does not offer an
arbitrary-ref `workflow_dispatch`. The ingester re-fetches the
GitHub-owned completed Run/Attempt and authenticates the comment and exact
Case tree before any Store write; ordinary Case sources retain their native
`workflow_run` ingestion. A comment acknowledgment is not a Case verdict.
Non-merged stages, arbitrary SHA, closed Issues and missing manifest/merge
identity are ineligible for this shortcut; use the existing owner-controlled
explicit Actions path for other supported manual cases.


Manual `post-merge` Cases selected from an older authenticated Main merge
commit have the same dual-SHA distinction: the source workflow runs trusted
Main code, while `target_sha` names the exact historical product merge.
The original GitHub `Authenticate manual Post-Merge Case` step is evaluated
before checkout and independently verified during ingestion. This is not
permission to ingest an arbitrary SHA: the existing open Issue/SC, merged
branch ancestry, manifest tree, and immutable Store/Issue projection rules
still apply. A manual post-merge Case targeting the current source head retains
the ordinary equal-SHA rule without needing the historical-input exception.

For a **manual Staging Case dispatched from trusted `main`**, GitHub's
`workflow_run.head_sha` identifies the **workflow code** and intentionally
does not equal the explicitly selected Staging `target_sha`. The source
workflow records the original GitHub-evaluated dispatch Issue, SC, and exact
target SHA in a successful pre-target-checkout Job step name (on Linux or
macOS). Trusted Case ingestion independently reads the original GitHub
Run/Attempt/Job/Step metadata, requires the recorded inputs to match the Case
result, re-derives its deterministic execution identity, and confirms that
the claimed Case Git tree exists uniquely under the exact target commit.
Only the trusted ingester writes the resulting immutable source/target-bound
record and SHA index. Case-controlled artifacts, job logs, comments, or a
different Run/Attempt cannot substitute for that GitHub-owned input binding.
Historical manual runs without that authenticated step remain un-ingestible;
rerun the Case through the updated workflow rather than retroactively
weakening SHA checks.

Automatic push Cases remain bound to the push `head_sha`. Deployed Cases
continue to use their separately authenticated deployment/digest binding.
Projection of a Staging Case still requires the target SHA to be the current
Staging head or an independently verified ancestor, with the corresponding
Issue association and unchanged SC contract; persisting a Case record alone
never implies an authorized Issue Pass.

## Immutable results and Issue projection

Case execution has only read permissions. Compact results are uploaded as artifacts. The trusted `Acceptance / Case Ingest` workflow on `main` runs afterward with write permissions and serializes ingestion through one concurrency group.

The first ingestion creates the orphan `acceptance-results` branch. Records under `runs/<date>/<run>-<attempt>/<issue>/<SC>.json` are append-only: an existing destination is an error and the branch is never force-pushed. The record carries a checksum of the source result and links back to the workflow/artifact provenance.

Only trusted ingestion projects a Case into the Issue. Projection is allowed only when:

1. the Requirement is still open and labeled `requirement`;
2. the target SHA is the current `staging` or `main` SHA for the declared stage;
3. the target SHA is associated with the Requirement;
4. Issue, stage, SC and contract digest still match;
5. the result selects only that independent SC.

Historical/manual runs remain durable evidence even when they are no longer eligible to mutate the latest Issue projection.

## Security boundary

The Case runner executes target-tree code with `contents: read` and `issues: read` only. It never receives Issue write permission or production secrets. The trusted ingestion/updater comes from `main`, validates records before persistence/projection, and alone receives the minimal write permissions needed for `acceptance-results` and the Issue body.

Never move the updater into target code, never let a verifier call `gh issue edit`, and never treat a self-asserted Pass or a skipped verifier as accepted evidence.

## Archive, removal, and promotion

After acceptance, a feature-specific Case may be archived, superseded, or removed in a later source commit. To remove it, **delete the Case directory** in a normal reviewed PR. Historical target SHAs still contain the original Case and the append-only `acceptance-results` record retains execution provenance, so source cleanup does not erase the accepted claim.

If the scenario protects a durable product invariant rather than a one-time Requirement, promote it to regression E2E (or the appropriate unit/integration suite) before removing the Case. Regression E2E remains long-lived product protection; Acceptance Cases remain Requirement-scoped proofs.

## Remote profiles

Future remote verification is deliberately separate from `full-stack-local`.

### remote-staging

A `remote-staging` profile must run only on an approved **VPN-connected** runner, resolve the real staging deployment identity (image digest/revision plus environment), use read-only/safe probes against the deployed service, and record that deployment identity in evidence. The runner gets only the network and credentials required for staging observation.

### remote-production

A `remote-production` profile requires a separately approved VPN-connected runner/environment with stricter **least privilege**, explicit production deployment identity verification, bounded read-only probes, and **safe cleanup** that cannot terminate or mutate real user sessions.

Remote verifiers must never infer "deployed" from a main merge or image build. They must compare the actual deployed revision/digest. Production secrets are never exposed to source-aligned Case code from an untrusted PR.

General remote profile execution remains deferred. The fixed catalog and Issue Session assertions above are individually authorized by their protected executors.

## PR Case Smoke and original-head recovery

The `Acceptance / Case Smoke` PR Gate executes source-aligned Cases at the exact PR head, alongside representative generic protocol/browser Cases on its separate main lane. The trusted selector chooses only Issue-linked, eligible `when: pr, method: case` SCs for PR runs. The read-only runner receives no Issue-write credentials. `Acceptance / Case Ingest` is the sole main-owned writer: it authenticates the original successful source Run/Attempt and Case Job/Steps, binds the PR association and exact source SHA, verifies CI / Quality Gate and E2E / Tests on that same head, attests immutable Case tree/SC digest and persists a unique Run Store record before projecting only the declared Case-method SC. Replayed/failed/skipped/expired or ambiguous evidence fails closed. Ingest runs are isolated by authenticated source Run/Attempt, not a single global GitHub Actions concurrency group: GitHub retains only one pending run per group and otherwise silently cancels older pending evidence. Concurrent writers still use the bounded, non-forcing Run Store CAS publisher and Git-byte readback. Historical PR-head proof must use GitHub's native re-run of the original Case Smoke Run/job, which creates a new authenticated Run attempt and source-bound artifact. The trusted main `workflow_run` ingester independently verifies that attempt; the privileged Store writer intentionally exposes no manual dispatch. An older artifact alone cannot be manually projected. Ordinary staging/post-merge/deployed Case paths and read-only PR Agent evaluation remain separate; neither may be used to manufacture a PR Case verdict.

Generic Smoke is an infrastructure check: its successful representative Cases do **not** imply every Requirement's own SC has been accepted. Merged-source obligations use the source-aligned push workflow. A deployed obligation uses explicit deployed execution and authenticated environment evidence.

Historical merged staging contracts retain their original proof target and receipts. Ordinary implementation PRs integrate through the protected main flow. Pending SC proof remains an Issue obligation at its declared source.
