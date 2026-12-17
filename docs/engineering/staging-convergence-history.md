# Historical staging convergence and release milestones

The pre-cutover controller synchronized eligible staging branches with main
through immutable two-parent integration PRs, then promoted accepted staging
sources to main through merge commits. The PR was the batch. Trusted source
metadata, exact source checks, deployment readback and scoped Issue acceptance
qualified those historical promotions. See #2926, #3465 and
[the pre-consolidation CI/CD reference](https://github.com/BestNathan/nession/blob/a4c8ab0e0ad4d7072eb0e33fd6f6b8833fa0a747/.claude/skills/nession-cicd/SKILL.md#scheduled-staging-branch-convergence-2926).

`scripts/acceptance-lifecycle.mjs` models that release history in order:
Development Complete (accepted staging evidence), Main Promoted (promotion
includes that source), Regression Qualified (exact promoted SHA) and Released
(approved release at that SHA). The model still has a deterministic self-test
in the acceptance and Quality tooling suites. Issue closure has a separate
owner in `scripts/issue-lifecycle-reconcile.mjs`.

The #5029 cutover retired staging as a code trunk. #5370 retired the scheduled
controller and kept the PR qualification context. Existing stage adapters,
historical receipts and release ancestry retain their original meaning. See
[nession-cicd](../../.claude/skills/nession-cicd/SKILL.md) for current delivery.
