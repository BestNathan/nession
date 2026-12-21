---
name: nession-development
description: Use when implementing Nession features/fixes, working from issues, creating worktrees/branches/PRs, running development verification, or deciding the normal code-change workflow.
---

# Nession Development

This Skill owns the **develop -> verify -> publish** workflow. It does not own Gate semantics, release policy, UI design rules, environment installation, or subsystem architecture.

Load related Skills only when needed:

- Gate selection/failures -> `nession-gates`
- CI/staging/release/deploy -> `nession-cicd`
- UI/design/browser proof -> `nession-web-design`
- interactive design prototypes on the shared orphan `prototype` branch -> [nession-prototype](../nession-prototype/SKILL.md)
- topic-indexed knowledge retrieval and global change-log updates -> [nession-knowledge](../nession-knowledge/SKILL.md)
- missing tools/setup -> `nession-env`
- review -> `nession-code-review`

Always read the nearest scoped `AGENTS.md` for files you change.

## 0. Issue-first hard gate — no Issue, no development, no PR

**Every permanent feature, fix, refactor, engineering chore, test, documentation or workflow change must have a verified Nession Requirement/Bug Issue *before* implementation.** This covers human/AI work, direct GitHub APIs, `gh`, automation/Publisher and draft/repair PRs. A chat request, TODO, branch name, commit message, PR title or unverified `#123` mention is not an Issue.

**Before any feature worktree/branch, code edit, Developer launch or implementation commit:**

1. Search for an existing Issue owning the exact requested outcome; read the live Issue in `BestNathan/nession` and confirm its number, state, scope and linked implementation PRs. Never borrow an unrelated Issue merely to satisfy this gate.
2. If no suitable Issue exists, **STOP implementation**. Load [nession-writing-requirements](../nession-writing-requirements/SKILL.md), dedupe and create the canonical Requirement/Bug Issue first. If the Issue cannot be created/verified, report the blocker; do not write code and do not create a draft or placeholder PR.
3. Apply the `ship` / `continue` preflight below and confirm `status:in-progress` for new work before proceeding. A closed, already-owned or development-complete Issue is not permission to start an unrelated new `ship`.

**Before committing, pushing or publishing *any* implementation PR**, verify the same real Issue still owns the diff and include `Refs #<issue_number>` **in the PR body**. For multi-Issue work identify every genuinely covered Issue. If the Issue is missing, unverifiable, unrelated, or the PR body is unlinked, **STOP; do not commit, push, call `gh pr create`, create a draft PR, or invoke a PR-publishing tool/Publisher**. Do not fabricate an Issue afterward to justify already-started work.

This is a **developer action policy**, not a claim that GitHub's REST API technically rejects a manual PR; enforce it at every Agent/tool publication boundary. System-generated, source-pinned **release/GitOps synchronization** follows its separate trusted `nession-cicd` owner and is not an implementation PR. One-off `task/*` execution publishes no PR, and standalone `prototype` artifacts follow their own Issue-backlinked Skill; neither is an implementation bypass.

## 1. Reconcile the live development state

Read the live Issue state, approval, `status:in-progress`, linked PRs and
cross-references. For an open PR, read its base, exact HEAD, checks and review
findings. Read current SC/E2E evidence and reconcile it with the declared
source before resuming an existing Session or development context.

- **New work (`ship`).** If the Issue is closed, already owned, awaiting
  Acceptance after development, or has an open implementation PR, stop a new
  ship and identify the existing context. Otherwise add and confirm
  `status:in-progress` before creating a branch/worktree, editing or launching
  a Developer. Resolve a failed label update before starting.
- **Continue or resume.** Keep the same Issue and existing Session/context.
  Repair an open PR on its existing branch and recheck its new HEAD. When the
  previous PR has merged, use a fresh main-based PR for an authorized
  remaining or corrective slice of the same Issue. Resolve conflicting or
  unclear ownership before editing. The label coordinates work without a new
  Claim, Task or controller.

## 2. Isolate the change on latest main

Inspect the shared checkout and existing worktrees. Preserve any existing
work. Fetch and use the current remote main directly for ordinary development:

```bash
git fetch origin main
git worktree add -b fix/<slug> .claude/worktrees/fix-<slug> origin/main
```

Verify the branch and status inside the new worktree. Coordinate dependencies
on unmerged PRs explicitly and wait for or sequence their integration. The
[nession-prototype](../nession-prototype/SKILL.md) artifact flow owns its
independent orphan branch. Release and GitOps exceptions belong to
[nession-cicd](../nession-cicd/SKILL.md).

## 3. Implement and verify

- Read the nearest scoped instructions and identify canonical owners.
- Read the Issue's Knowledge Impact and query the affected articles using
  [nession-knowledge](../nession-knowledge/SKILL.md).
- Match each SC to its [scenario and playbook](../nession-acceptance/references/scenario-catalog.md).
  Confirm the actual assertion, allowed runner and declared evidence. Follow
  [nession-acceptance](../nession-acceptance/SKILL.md) for pending proof or
  contract amendments. For UI changes use `nession-web-design`.
- Discover Gates with `./gates/run --list` and `./gates/run --describe <id>`.
  Run the narrow Gate while iterating and the applicable suite/router before
  handoff. Preserve Gate semantics and test requirements. Use existing
  helpers, deterministic synchronization and isolated state. Consult
  `nession-env` and [local build-cache guidance](references/local-build-cache.md)
  for prerequisites.

## 4. Publish, review and integrate

Re-read the live Issue and confirm scope and ownership before commit, push or
PR creation. Run `git diff --check`, inspect status, and use a Conventional
Commit subject. Publish an English PR to main with `Refs #<issue_number>`,
the change, relevant checks and evidence gaps.

Follow the 2026-12-17 ordinary-vs-managed PR boundary:
- **Ordinary Session PRs** (owner-dispatched interactive development) run under
  **Loose required status checks** (`strict: false` on `main`): they require all
  applicable protected quality/security gates passing on their exact PR HEAD and
  a conflict-free merge into `main` (`gh pr merge <N> --squash
  --match-head-commit <sha>`). Do **not** reflexively `update-branch` or merge
  `main` into an already-green, conflict-free PR; sync with `main` only on merge
  conflict or explicit integration risk (post-merge `main` push CI retains
  integration verification). Ordinary PRs do **not** require `Agent / Review`,
  PR Adoption, or a separate GitHub account; optional code review via
  [nession-code-review](../nession-code-review/SKILL.md) remains available when
  requested.
- **Automated managed Agent Workflow PRs** (identified by trusted
  `nession-publisher[bot]` authorship and/or durable `agent-store` lifecycle
  ownership) retain independent Reviewer, unified feedback-to-Developer repair,
  and latest-HEAD review approval before merge; a managed PR must never be
  downgraded to ordinary to bypass review.

Follow [nession-cicd](../nession-cicd/SKILL.md) for protected admission and
merge method. Keep real failures actionable.

## 5. Reconcile after integration

Check the actual merge and the Issue's remaining SC/E2E obligations. Follow
[nession-acceptance](../nession-acceptance/SKILL.md) for original-head proof or
subsequent proof at its declared boundary. Keep the Issue open while required
proof is outstanding. Deploy only under the authorization in
[nession-cicd](../nession-cicd/SKILL.md). Owner preview is optional unless
separately requested. Trusted Issue closure is the lifecycle trigger for
releasing an Issue-owned environment.

Keep `status:in-progress` while implementation is active or blocked. Remove
it only after the Issue's implementation is finished and handed off, or on
authorized cancellation. Use a fresh worktree for follow-up implementation. Clean up only task-owned
worktrees after handoff when their evidence and any uncommitted work have been
preserved.
