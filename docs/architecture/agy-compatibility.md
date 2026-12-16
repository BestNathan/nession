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

## 7. Local User-Owned OAuth Credential Persistence & ENV Account Selection (`#5239`)

- **Plugin-owned data root**: `$NESSION_HOME/agent/plugins/agy/accounts/<alias>/{metadata.json, native/}` injected via `#5238`'s `ExtensionContext.data_dir`. Directories are `0700`; metadata and persisted opaque token files are `0600`.
- **Native default**: `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1` is contributed pre-start for every new Session via `#5238` (overridable via explicit Session ENV overlay).
- **Account selector**: `NESSION_AGY_ACCOUNT=<alias>` (non-secret opaque lowercase alias `^[a-z0-9][a-z0-9_-]{0,63}$`). Resolved pre-start in `AgyAgentExtension::prepare_session_env`:
  - Rejects unknown/un-enrolled aliases, revoked accounts, conflicting vendor auth ENV (`AGY_CLI_FORCE_FILE_TOKEN_STORAGE=0`, `GOOGLE_APPLICATION_CREDENTIALS`, `GEMINI_API_KEY`, `GOOGLE_API_KEY`, explicit `ANTIGRAVITY_APP_DATA_DIR`/`ANTIGRAVITY_GEMINI_DIR`), sandboxed unmapped roots, and any `agy` binary that does not empirically prove native directory ENV isolation.
  - When isolation is proven, derives `ANTIGRAVITY_APP_DATA_DIR=<data_dir>/accounts/<alias>/native` as a required pre-start/future-pane key while leaving `HOME`, `PATH`, `cwd`, and unrelated ENV unchanged.
- **Reconciliation**: `AgyAccountStore` (`crates/nession-agy/src/accounts.rs`) validates owner UID, `O_NOFOLLOW`, canonical root containment, and bounded file size; handles create, atomic replace, and refresh; preserves account alias across refresh; rejects obsolete generations and conflicting identities; distinguishes logout (`LoggedOut`) from explicit removal (`remove_account`).
- **Workspace Accounts UI (`#5393`)**: The existing AGY Workspace (`web/src/capabilities/agy/`) exposes an **Accounts** tab alongside Conversations/Messages/Raw Transcripts/Artifacts using `agyApi.accounts` (`agy.accounts` v1). Account inventory is Agent-scoped (does not require an active Session or running `agy` process), fenced across Agent/connection changes so stale replies cannot contaminate another Agent's scope, and distinguishes confirmed `0` from `loading` / `offline` / `unsupported` / `unavailable` / `denied` / `error` / `stale` states. Enrollment, reconciliation, and confirmed removal surface backend denials (such as `agy_account_in_use`) without optimistic success or credential/token solicitation, and truthfully report fail-closed compatibility (`agy_account_isolation_unsupported`).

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
