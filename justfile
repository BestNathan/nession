# Local Cargo cache policy lives in .cargo/config.toml + scripts/rustc-wrapper.sh.
# The wrapper uses a pinned, project-private sccache daemon; install or check it
# with `just build-cache-setup`. Do not export RUSTC_WRAPPER here: direct cargo
# and just must behave identically, while GitHub Actions explicitly resets the
# wrapper to keep its rust-cache path.

# ── Canonical Gate interface ────────────────────────────────────────────────
gate id:
    ./gates/run "{{id}}"

gates suite:
    ./gates/run --suite "{{suite}}"

# ── Rust ────────────────────────────────────────────────────────────────────

# Format check (fast, safe to run on every commit)
fmt:
    ./gates/run rust-format

# Clippy strict mode — must pass with 0 warnings.
# --all-targets so test code is linted too; without it #[cfg(test)] modules and
# tests/ are skipped entirely.
lint:
    ./gates/run rust-clippy

# Unit tests only (pre-commit)
test-unit:
    ./gates/run rust-test-unit

# Integration tests only (pre-push)
test-integration:
    ./gates/run rust-test-integration

# Full test suite (unit + integration)
test:
    ./gates/run rust-test-unit rust-test-integration

# Per-crate coverage check against thresholds
coverage:
    ./gates/run rust-coverage

# Fast pre-commit checks (fmt + clippy)
quick:
    ./gates/run rust-format rust-clippy

# Prove the repository rustc wrapper selects the pinned sccache only for local
# builds, always falls back safely, and rejects missing/mismatched pinned tools.
check-rustc-wrapper:
    ./gates/run rustc-wrapper

# Prove worktree warm seeding never aliases/overwrites a target and removes
# workspace-member outputs before publishing the private destination.
check-worktree-target-seed:
    ./gates/run worktree-target-seed

# Prove the build-cache diagnostic still detects a shared or aliased worktree
# target rather than always reporting success.
check-build-cache-verify:
    ./gates/run build-cache-verifier

# Create or update the dedicated warm seed base at .claude/worktrees/_seed-base
# (detached origin/main, falling back to main/HEAD) and warm its dev target.
# New worktrees seed from it when Cargo.lock and rust-toolchain.toml match;
# main remains the fallback. The base is machine-local state and is never
# committed. Use --check for a read-only report, --no-fetch for local refs,
# or --release to warm the release profile.
seed-worktree-base:
    bash ./scripts/seed-worktree-base.sh

# Read-only state report for the dedicated seed base.
seed-worktree-base-check:
    bash ./scripts/seed-worktree-base.sh --check

# Best-effort warm-start for a newly-created worktree. Source selection is
# NSESSION_SEED_SOURCE > dedicated seed base (when it has a target/) > main.
# On APFS/reflink-capable filesystems this clone-shares dependency artifacts
# while keeping a private target directory and then removes all workspace-member
# artifacts. Prints a machine-readable seeded/skipped/failed outcome; a skip or
# failure is not an error and never publishes a partial target.
seed-worktree-target:
    bash ./scripts/seed-worktree-target.sh

# Reseed a worktree that already has a target. The existing target is renamed
# to a .target-seed-backup.* sibling (never deleted) before the new seed is
# published, so the worktree's own build state stays recoverable.
seed-worktree-target-replace:
    bash ./scripts/seed-worktree-target.sh --replace

# Install or check the pinned sccache used by the local Rust compiler cache.
# This is the only command that downloads it; builds fall back to plain rustc
# when it is absent. It never edits PATH, Homebrew or the global daemon.
build-cache-setup:
    bash ./scripts/build-cache-setup.sh

build-cache-setup-check:
    bash ./scripts/build-cache-setup.sh --check

# Show the active local compiler-cache/worktree seed state, including the
# dedicated base, its compatibility, the pinned daemon/store identity and the
# resolved seed source. Read-only: it never starts or resets a daemon.
build-cache-status:
    bash ./scripts/build-cache-status.sh

# Measure what the local build cache actually does across worktrees: private
# targets, cross-checkout workspace-library hits with a same-path control,
# path-sensitive and generated-input correctness, changed inputs, producer
# removal, cargo clean, daemon restart, cached-vs-uncached equality and
# concurrent builds. Private disposable store/socket; a diagnostic, not a gate.
build-cache-verify:
    bash ./scripts/build-cache-verify.sh

# Full CI checks (fmt + lint + runtime/tmux/protocol gates + codegen drift +
# coverage — coverage runs all tests)
check:
    ./gates/run --suite quality-rust

# Canonical instruction contract is owned by the main Gate catalog.
check-instructions:
    ./gates/run instruction-contract

# Prove the shared Acceptance full-stack harness keeps its config/target contract
# deterministic without launching the runtime.
check-acceptance-runtime:
    ./gates/run acceptance-runtime-contract

# Validate source-aligned Case discovery/schema, trusted contract matching and
# deterministic Pass/Fail/Pending/Error aggregation without provisioning.
check-acceptance-cases:
    ./gates/run acceptance-cases-contract

# ── Protocol codegen (#678 Phase 5) ─────────────────────────────────────────

# The protocol gate.
#
# An unrecognised wire is ignored, not rejected, so a sender that misspells one
# — or names one that was renamed and not carried through — gets no error and
# no reply. It waits. That is what `agent.env.resource` did until #913: a
# forced env write reported a re-source failure and the session kept the old
# values.
#
# The listening half is silent the same way and went unscanned until #949: a
# misspelled `subscribe` wire never fires its handler, and a handler that never
# fires looks exactly like a push that never came. Only a dotted literal is read
# there, because `subscribe` is also the name of every in-process observer in
# the tree — see the gate's `CALLS`.
#
# A wire is one of three categories, and the name says which (#953):
#
#   operation      `<answerer>.<subject>.<operation>`   one runtime answers it
#   notification   `<emitter>.<subject>.<event>`        one runtime sends it
#   control        `control.<verb>`                     every runtime handles it
#
# An operation is a Protocol Unit and the only category a manifest describes.
# The rules, and the first two are duals:
#
#   1. every wire a call site names is well formed, and some runtime carries it
#      in the direction the call site is on: a sender's wire must be answered,
#      a subscriber's must be sent
#   2. every advertised protocol is named by at least one call site
#   3. the transitional `nession_common::protocol` alias path stays gone
#   4. a notification declares the runtime that emits it
#   5. a control wire is dispatched by every runtime
#
# Reads the advertised set from the generated tree (which `just check-codegen`
# keeps equal to the contracts) and from the `pub const` declarations that
# stand for the wires no contract carries — see the gate's `declaringFiles`.
# A file that deals in placeholder wires on purpose declares
# `// not-protocol-file: <reason>` in its header, and every run prints which
# files do.
#
# It used to derive `<wire>.response` for every wire as well, back when that was
# the spelling every reply carried. One wire per operation removed it (#953): a
# reply carries its request's own name and is correlated by `id`.
check-protocol:
    ./gates/run protocol-integrity server-handler-locality server-handler-locality-selftest server-handler-concurrency-selftest

# Every name a call site may use — units, wires, notifications and control.
protocol-list:
    node scripts/protocol-gate.mjs --list

# Prove the gate still catches what it exists for: each rule is injected into a
# fixture tree and has to fail with that rule named.
protocol-check-selftest:
    ./gates/run protocol-integrity-selftest

# Regenerate the Web's TypeScript bindings from the Rust contracts.
# Committed output: run this and commit the result whenever a contract changes.
codegen:
    cargo run --quiet -p nession-protocol-codegen -- web/src/generated/protocol

# The drift gate: the generated bindings must be what the contracts say.
#
# Regenerating into a temporary directory and diffing is deliberate. Running the
# generator over the committed tree and asking git whether anything moved would
# also work — and would leave the tree modified on failure, so the check would
# report the same thing on every subsequent run until someone rebuilt it by
# hand. A scratch directory leaves the working tree untouched either way.
check-codegen:
    ./gates/run protocol-codegen-drift

# Every protocol in the tree, as one JSON Schema document on stdout:
#
#     just protocol-schema > protocol-schema.json
#
# Or a single operation's slice of it, which carries only the definitions that
# operation actually references rather than the whole catalog:
#
#     just protocol-schema agent.session.create
#
# The same contracts the TypeScript bindings are generated from, projected for
# a consumer that *validates* a message rather than one that imports a shape.
protocol-schema *op:
    cargo run --quiet -p nession-protocol-codegen -- --schema {{op}}

# ── Design tokens + UI contracts ────────────────────────────────────────────

tokens-gen:
    node design/scripts/generate-tokens.mjs

tokens-check:
    node design/scripts/generate-tokens.mjs --check

# UI contract unit tests (node --test; tokens + contracts + inventory + gate helpers)
design-test:
    node --test design/scripts/*.test.mjs

contracts-gen:
    node design/scripts/resolve-contracts.mjs

contracts-check:
    node design/scripts/resolve-contracts.mjs --check

# Human-readable evidence report for #760. This is an audit view, not design truth.
design-inventory:
    node design/scripts/audit-design-system.mjs

# Machine-readable form for follow-up analysis/tooling.
design-inventory-json:
    node design/scripts/audit-design-system.mjs --json

# Deterministic inventory integrity check. Kept as a focused helper; callers
# that need enforcement should use the canonical design-check entrypoint below.
design-inventory-check:
    node design/scripts/audit-design-system.mjs --check

# #759 canonical design-system enforcement entrypoint. Profiles and their rule
# lists are owned only by design/scripts/design-gate.mjs; hooks/CI must not copy
# those rules locally.
design-check profile="full":
    ./gates/run "design-system-{{profile}}"

check-design-tokens:
    ./scripts/check-design-tokens.sh

check-design-tokens-selftest:
    ./scripts/check-design-tokens-selftest.sh

# ── Web ─────────────────────────────────────────────────────────────────────

# Lint + type-check. Design source/generated integrity belongs to design-check;
# this target remains ordinary Web engineering quality.
web-lint:
    ./gates/run web-eslint web-typecheck

# All web tests (unit + integration)
web-test:
    ./gates/run web-test-unit web-test-integration

# Unit tests only (pure logic, node environment)
web-test-unit:
    ./gates/run web-test-unit

# Integration tests only (jsdom environment)
web-test-integration:
    ./gates/run web-test-integration

# Coverage check (pre-push, >= 80% threshold)
web-coverage:
    ./gates/run web-coverage

# Workspace policy (root = main mirror; dev in worktrees)
check-workspace:
    ./scripts/check-dev-workspace.sh session --fetch

# Static test-isolation check (runs in pre-commit; ~1.5s)
check-test-isolation:
    ./gates/run test-isolation

# Prove the isolation checker still detects each violation it claims to
check-test-isolation-selftest:
    ./gates/run test-isolation-selftest

# Shell regression tests for pre-push diff-base resolution
check-git-diff-base:
    ./scripts/test-pre-push-diff-base.sh

# Diagnostic: run every test binary twice at once (slow, probabilistic — not a gate)
check-test-concurrency:
    ./scripts/check-test-concurrency.sh

# Requirement acceptance validator self-test (#1237).
# The workflow invokes the same script; rules live in one place.
requirement-acceptance-selftest:
    ./gates/run requirement-acceptance-selftest

# Static check: every tmux spawn carries an explicit -S socket (runs in pre-commit)
check-tmux-socket:
    ./gates/run tmux-socket-isolation

# Prove the tmux-socket checker still detects each spawn form it claims to
check-tmux-socket-selftest:
    ./gates/run tmux-socket-isolation-selftest


# ── Full pre-push ───────────────────────────────────────────────────────────
# Unit tests for both Rust and web (pre-commit)
# `unit` is a redundant alias for `test-unit`; the web unit project is
# `web-test-unit`.
unit: test-unit

pre-push:
    ./gates/run rust-test-unit rust-test-integration rust-coverage web-test-unit web-test-integration web-coverage

# ── Helpers ──────────────────────────────────────────────────────────────────

# List all available commands
_default:
    @just --list
