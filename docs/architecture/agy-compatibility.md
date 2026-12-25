# Antigravity CLI (`agy`) Native Extension Architecture & Compatibility Matrix

> Tracking Requirements: `#4873` (P0/P1/P2), `#5238` (Extension Context & Session ENV), `#5239` (Local OAuth Credential Persistence & ENV Account Selection)
> Crate Owner: `crates/nession-agy`
> Scope: P0 (Runtime Discovery & Compatibility), P1 (Read-Only Observation, Binding, Conversation Index, Raw Transcript Reader, Semantic Projection, Artifacts, Protocol Units), and `#5239` (Local User-Owned OAuth Credential Persistence & Fail-Closed ENV Account Selection).

## 1. Ownership and Boundaries

- **Provider-native Domain, Nession-owned Experience**: `crates/nession-agy` is an independent Extension crate with zero dependency on `nession-claude-code` or Codex crates.
- **User-owned Authentication & Superseded Local Credential Persistence (`#5239`)**: `#5239` explicitly supersedes `#4873`'s former prohibition on credential discovery/persistence **only** for explicit user-owned local AGY OAuth files under the host-injected `ExtensionContext.data_dir` (`$NESSION_HOME/agent/plugins/agy/accounts/<alias>/`). Native OAuth and token refresh remain exclusively AGY-owned. Normal manual `agy` launch is preserved: zero launch wrappers, shell aliases, `PATH` interception, `HOME` rewrites, custom OAuth services, or cross-Agent credential replication.
- **Session Execution Context**: Binary discovery and read-only CLI queries execute strictly in the Session's observed `PATH`, `HOME`, `cwd`, effective OS user, and Sandbox context — never falling back to the Agent daemon's `PATH` or `HOME`.
- **Single Raw Transcript Reader**: `crates/nession-agy/src/transcript.rs` is the sole file-read owner for AGY JSONL transcripts. Semantic projection (`src/projection.rs`) consumes it and never opens transcript files independently.

## 2. Observed Compatibility Matrix

| AGY Version | Observation Source | `agy --version` | Interactive vs ACP Directory Override | Observed Auth Storage Path | `NESSION_AGY_ACCOUNT` Managed Isolation | `agy conversations list` | `agy acp --stdio` | Native Transcript Layout | Native Hooks |
|---|---|---|---|---|---|---|---|---|---|
| `1.5.21` | Pinned local binary (`darwin/arm64`, 2026-12-02) | Available (`1.5.21`) | Not probed for bare-CLI dir ENV override | `~/.gemini/antigravity-cli/` | **Unsupported (fail-closed)** unless empirically proven | Available (full 36-char UUID, `--limit 0`) | Available (help confirms `--stdio`) | `.gemini/antigravity-cli/brain/<conversationId>/.system_generated/logs/{transcript.jsonl,transcript_full.jsonl}` | Unobservable until captured from live `SessionStart` event |
| `1.5.28` | Signed-out disposable-HOME probe (`darwin/arm64`, 2026-12-10/11, zero real credentials) | Available (`1.5.28`) | **Interactive (`agy` / `agy -p`)**: ignores `ANTIGRAVITY_APP_DATA_DIR` and `ANTIGRAVITY_GEMINI_DIR`, writes strictly under `$HOME/.gemini/antigravity-cli/`. **ACP (`agy acp --help`)**: exposes `--app-data-dir` (default `antigravity-cli`) and `--gemini-dir` (default `.gemini`), ACP-only. | `$HOME/.gemini/antigravity-cli/` (`AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1` supported for file-backed storage; `agy login --status` exits 1 `not signed in; run 'agy login' to sign in` when signed out) | **Unsupported (fail-closed)**: `probe_native_dir_isolation` returns `Unsupported`; pre-start `NESSION_AGY_ACCOUNT` selection fails explicitly instead of overwriting shared `$HOME/.gemini/antigravity-cli/` or rewriting `HOME` | Available | Available (`--stdio`, `--app-data-dir`, `--gemini-dir`) | `.gemini/antigravity-cli/brain/<conversationId>/.system_generated/logs/{transcript.jsonl,transcript_full.jsonl}` | Unobservable until captured from live `SessionStart` event |
| `1.6.4` | Isolated disposable-HOME & private-tmux probes (`darwin/arm64`, 2026-12-25, `#5695`, zero real credentials) | Available (`1.6.4`) | **Interactive / bare CLI**: still ignores `ANTIGRAVITY_APP_DATA_DIR` and `ANTIGRAVITY_GEMINI_DIR`. **ACP (`--gemini-dir` / `--app-data-dir` / `--process-per-session`)**: isolates all state cleanly (empty `$HOME`). | `$HOME/.gemini/antigravity-cli/` (`daemon/cli_<port>.json` standalone, `daemon/cli-server.json` shared server; `agy server start` fails fast when signed out; `agy --input-format stream-json` hangs 60s on interactive OAuth when signed out) | **Unsupported (fail-closed)** for bare CLI; **Supported** for isolated ACP `--gemini-dir`/`--app-data-dir` after qualification | Available (`STATUS`: `active` / `idle`) | Available (`protocolVersion: 1`, `audio: true`, `sessionCapabilities.fork`, `mcpCapabilities.http`, `--process-per-session`, `-32000 Authentication required` when signed out) | `.gemini/antigravity-cli/brain/<conversationId>/.system_generated/logs/{transcript.jsonl,transcript_full.jsonl}` | Flat arrays for `SessionStart`, `PreInvocation`, `PostInvocation`, `Stop`; matcher-wrapped arrays for `PreToolUse`, `PostToolUse` (verified via `agy plugin validate --strict --json`, 0 errors). `SessionStart` fires before the first model invocation, not on bare TUI startup. |

> **Fail-closed rule (`#5239` SC-03 / SC-05)**: Unsupported or unverified CLI versions cannot advertise managed per-Session account selection. `AgyAgentExtension::prepare_session_env` runs an empirical bounded signed-out probe (`probe_native_dir_isolation`) in a disposable temporary root before emitting `ANTIGRAVITY_APP_DATA_DIR`; versions that write under `$HOME/.gemini` or do not prove isolation fail closed with `agy_account_isolation_unsupported`. Default unselected Sessions continue to inherit `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1` via `#5238`.

### Observed `1.5.21` Transcript Record Schema

Observed physical JSONL records in `transcript.jsonl` carry:
- `step_index` (`u64`)
- `source` (`USER_EXPLICIT`, `MODEL`, ...)
- `type` (`USER_INPUT`, `PLANNER_RESPONSE`, `GENERIC`, ...)
- `status` (`DONE`, ...)
- `created_at` (ISO-8601 timestamp)
- `content`, `thinking`, `tool_calls`, `model`, `input_tokens`, `output_tokens`, `cache_read_tokens`
- `truncated_fields` (list of truncated field names in compact `transcript.jsonl`)

Unrecognized fields and types are preserved verbatim in Raw Inspector (`agy.transcript-records`) and surfaced via `unknown_fields` in semantic projection (`agy.messages`).

## 3. Transcript Continuity & Completeness Limitations

- **Opaque Cursors**: Cursors bind `(resource_id, generation, byte_offset, prefix_sha256)`. Truncation, same-size in-place rewrite, compaction, and file replacement all trigger `stale_cursor` (`reload_required: true`) even when size, mtime, and inode are unchanged.
- **Partial Tails**: Incomplete trailing JSONL lines (missing `\n`) are withheld (`partial_tail: true`) and never emitted as complete records.
- **Completeness**: Neither the filename `transcript_full.jsonl` nor well-formed EOF is treated as proof of `Complete`. Records with `truncated_fields`, compaction markers, or partial tails are marked `Partial`; otherwise `Unknown` unless authoritative proof exists.
- **No Auto-Concatenation**: `Standard` and `Full` transcripts remain separate raw resources; semantic projection selects one preferred source (`Full` over `Standard`) and exposes its provenance.

## 4. Provider-Owned Protocol Units (P1 Read-Only & `#5239` Accounts)

- `agy.status` (v1)
- `agy.accounts` (v1 — Agent-local bounded non-secret account inventory and lifecycle: `list` / `enroll` / `reconcile` / `remove`)
- `agy.conversations` (v1)
- `agy.messages` (v1)
- `agy.transcripts` (v1)
- `agy.transcript-records` (v1)
- `agy.transcript-record` (v1)
- `agy.artifacts` (v1)
- `agy.artifact-read` (v1)

## 5. Observed ACP `initialize` & Ownership Fence (P2)

Observed via isolated non-mutating `agy acp --stdio` `initialize` probe (`agy 1.5.21`, darwin/arm64, 2026-12-02, zero credentials):

- `protocolVersion`: `1`
- `agentInfo`: `{ name: "Antigravity ACP Server", version: "1.5.21" }`
- `agentCapabilities`: `loadSession: true`, `promptCapabilities: { image: true, audio: false, embeddedContext: true }`, `sessionCapabilities: { list, load, resume, close, additionalDirectories }`
- `authMethods` / `auth`: intentionally ignored by Nession (authentication is exclusively native and user-owned).

**Ownership fence (`crates/nession-agy/src/acp.rs`)**:
- History browsing never launches ACP or calls `session/load`.
- Because upstream `agy 1.5.21` does not prove native TUI/ACP co-presence, any live native `agy` TUI process (even idle) blocks ACP mutations (`BlockedNativeTuiLive`).
- Pending dangerous approvals are never auto-approved (`AcpPermissionPolicy::NeverAutoApprove`).

## 6. Agent-Owned MCP Tools & Product Skill (`SC-06` / `#5239`)

`AgyToolProvider` (`crates/nession-agy/src/tools/`) is registered in `nession-agent` beside `ClaudeCodeToolProvider` and contributes:

- **Four typed MCP Tools** (one file per Tool, delegating to `AgyAgentExtension`, zero OAuth/login/token-export Tools, catalog independent of runtime activity):
  - `nession_agy_status`
  - `nession_agy_accounts` (`#5239`: bounded non-secret `list` / `enroll` / `reconcile` / `remove`, refuses removing in-use accounts, never exposes tokens or raw paths)
  - `nession_agy_list_conversations`
  - `nession_agy_get_conversation`
- **One product Skill**: `nession-agy` (`crates/nession-agy/skills/nession-agy/` embedded via `crates/nession-agy/src/skill_assets.rs`), covering architecture, capability boundaries, observed `1.5.21`/`1.5.28` compatibility and limitations, and troubleshooting.

## 7. Discovery-First AGY Account Manager & Local OAuth Credential Lifecycle (`#5239`, `#5624`)

- **Pipeline & ownership**: `Discovery -> IdentityResolver -> AgyAccountStore / AgyAccountManager -> AccountInventory / Managed ACP account binding` (`crates/nession-agy/src/account_manager.rs`, `accounts.rs`). Server routes non-secret summaries only; zero cross-Agent sync, custom OAuth, `HOME` rewrite, `PATH` wrapper, or automatic login.
- **Authorized roots & explicit import consent**: Discovery scans only explicitly user-authorized native roots belonging to the effective OS user (the user's default native root when authorized and registered managed roots under `$NESSION_HOME/agent/plugins/agy/accounts/<alias>/native/`). Never enumerates other OS users or arbitrary filesystem paths. Enabling `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1` is **not** consent to copy credentials; importing discovered default-root credentials into the managed store requires explicit opt-in consent (`explicit_import_consent: true`) and leaves default native files untouched.
- **Separated state model & identity verification**:
  - Inventory (`discovered` / `enrolled` / `provisional` / `removed`), credential observation (`missing` / `present` / `stale` / `error`), verified auth (`unknown` / `verified` / `logged_out` / `revoked`), and runtime usage (`in_use` / `unknown`) are tracked separately. Token file presence never promotes `verified_auth` to `verified`.
  - Identity is resolved only via a supported native status/identity surface (`IdentityResolver`) — never from user-entered `display_identity`, token fingerprints, or unverified JWT claims. Unavailable identity produces a separate `provisional` record (`identity_verified: false`) without silent merging. Deduplication occurs only on verified `(issuer, subject)` within authorized scope; identity switch creates a distinct `account_id` without overwriting another account's credentials.
- **Idempotent v2 migration & tombstones**: `AgyAccountManager` atomically and idempotently migrates legacy `#5239` `accounts/<alias>/metadata.json` records into `registry.v2.json` without destroying legacy metadata or aliases. Explicit removal blocks when an account is in-use or runtime usage is ambiguous, records a scoped tombstone so watcher/periodic scans cannot resurrect the removed account without explicit re-enrollment, and never deletes default native credentials.
- **Reconciliation & security**: `AgyAccountReconciler` coordinates startup scan, debounced watcher notifications (default `500ms`), periodic rescan (default `60s`), overflow recovery, single-flight per-root locking, and bounded retry/backoff while preserving last-known good generations on transient partial writes. All reads/writes enforce `0700`/`0600` modes, owner UID, `O_NOFOLLOW`, canonical root containment, size bounds, monotonic generations, and dual-filename (`antigravity-oauth-token-unified` > `antigravity-oauth-token`) conflict detection.
- **Managed ACP account binding**: Resolves `NESSION_AGY_ACCOUNT` (`account_id` or `alias`) to its verified managed native root, emits upstream ACP directory flags (`--app-data-dir` / `--gemini-dir`) only after version-specific empirical qualification (`AcpIsolationQualification::Supported`), serializes concurrent writers sharing a native root (`NativeRootWriterLease`), rejects live credential swaps (`LiveSwitchDenied`), and fails closed on unqualified isolation, un-imported default roots, ambiguous usage, or unmapped Sandbox roots (zero shared-home fallback).
- **Instance-fenced Observation Hooks & Restart Metadata (`#5691`, `#5695`)**: New Nession Sessions receive `NESSION_AGY_BINDING_HISTORY` pointing at `$NESSION_HOME/agent/agy-bindings/<session>.<instance_id>.history.jsonl` (never inherited/overridable). Agent startup non-fatally installs the namespaced `nession-agy-observation` plugin (`plugin.json`, `hooks.json` with flat arrays for `SessionStart`/`PreInvocation`/`PostInvocation`/`Stop` and matcher-wrapped arrays for `PreToolUse`/`PostToolUse`, and inert `scripts/record-binding.sh` stamping `nession_session_instance_id`, `hook_pid`, `ppid`, and `observed_at_ms` into a single `<= 4 KiB` atomic POSIX `O_APPEND` JSONL line, verified via `agy plugin validate --strict`). Readers enforce `O_NOFOLLOW`, regular-file, owner-UID, and `<= 256 KiB` tail bounds, correlating events via `ProcessTable::collapse_pane_descendants`, binding on top-level `rootConversationId` (filtering subagent events), superseding prior IDs per live `(pid, start_time_ms)` on in-process `/resume`/`/switch`/`/clear`/`/fork`, mapping `PostInvocation`/`PostToolUse` and `Stop(fullyIdle=false)` to `Busy` (`Stop(fullyIdle=true)` -> `Idle`), and failing closed (`shared_server_hook_crosstalk_fenced`) when hooks execute under a live shared `agy server`. Managed interactive TUIs via `AgyPtyDriver` (`crates/nession-agy/src/pty.rs`) always launch with `--no-server` and inline `--settings`. Scoped single-writer fencing combines per-conversation hook checks with native `agy conversations list` `active` checks (avoiding false deadlocks on `enter(new)` or `Complete` + `idle` indices). Managed ACP runtimes launch with `--process-per-session`, record real `process_start(pid)`, persist pending `session/request_permission` RPC IDs for explicit operator resolution (`NeverAutoApprove`), return an empty `Pending` live baseline on `messages()`, and persist minimal `0600` restart metadata under `$NESSION_HOME/agent/agy-runtimes/` so Agent restart honestly surfaces `orphaned_on_restart` + `recovery_hint = resume_after_restart` until `enter(resume)` or clean `exit`.
- **Protocol v1 compatibility**: `agy.accounts` v1 (`AgyAccountsRequestV1` / `AgyAccountsResponseV1` / `AgyAccountSummary`) is extended strictly additively (`import`, `associate_alias`, pagination `limit`/`cursor`/`total`/`truncated`/`next_cursor`, and `discovered_count`/`verified_count`/`usable_count`/`last_reconciled_at`), preserving full compatibility for existing v1 clients and `#5393` Accounts UI.
- **Workspace Accounts UI (`#5393`, `#5624`)**: The existing AGY Workspace (`web/src/capabilities/agy/`) exposes the contextual **Accounts** tab (no global account hub). Following owner approval of prototype `agy-account-manager-5624` (`eef0ce595c`), the Accounts tab surfaces separated `discovered` / `verified` / `usable (ACP)` counts, last sync timestamp, explicit opt-in import consent dialog for default-root accounts, verified vs provisional (`Identity unknown`) badges, alias association, stale/error states, and fail-closed in-use removal while keeping existing Conversations intact.

## 8. Real-User OAuth Readiness Verification Procedure (`#5239` SC-05)

> **Current Status: Unverified** — pending explicit owner authorization, a supported upstream `agy` release that proves bare-CLI directory ENV isolation, and an approved disposable two-account test lane. Fixture tests and PR merge do **not** claim real-user OAuth readiness.

When explicitly authorized by the owner on a disposable Agent/OS-user scope with two dedicated test accounts:

1. Verify `probe_native_dir_isolation` returns `Supported` for the target installed `agy` binary on each supported OS (Linux and macOS).
2. Enroll two aliases (`personal`, `work`) via `nession_agy_accounts` (`action: "enroll"`).
3. Create two Nession Sessions with `NESSION_AGY_ACCOUNT=personal` and `NESSION_AGY_ACCOUNT=work`; confirm `HOME`, `PATH`, `cwd`, and unrelated ENV are unchanged and `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1` is present.
4. Launch bare `agy` manually in each Session and complete native Google OAuth login.
5. Verify each Session's active identity independently using a supported native status surface (without capturing raw tokens or secrets in evidence).
6. Restart the Agent, reconcile accounts, observe a real native token refresh/atomic replacement, verify `credential_generation` advances with zero cross-account use, and verify `nession_agy_accounts` refuses removing an in-use account.
7. Record redacted, non-secret readiness evidence separately; never commit production accounts or credentials into CI or Git.

P3 (Workspace/Peek UI + required clickable Prototype review) and staging runtime Cases (`SC-02`, `SC-05`, `SC-07`, `SC-08`) remain staged follow-ups.
