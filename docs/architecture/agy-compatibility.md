# Antigravity CLI (`agy`) Native Extension Architecture & Compatibility Matrix

> Tracking Requirements: `#4873` (P0/P1/P2), `#5238` (Extension Context & Session ENV), `#5239` (Local OAuth Credential Persistence & ENV Account Selection), `#5769` (Canonical Conversation & Message Protocol Alignment)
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
| `1.6.3` | Local read-only dispatch verification (`darwin`, `#5899`, 2027-01-01/02) | Available (`1.6.3`) | Interactive ignores dir ENV overrides; ACP exposes `--stdio` | `$HOME/.gemini/antigravity-cli/` | **Unsupported (fail-closed)** for bare CLI | Available | Available (`agy acp --help` succeeds with `--stdio`) | Same layout | Same as `1.6.4` |
| `1.6.4` | Isolated disposable-HOME & private-tmux probes (`darwin/arm64`, 2026-12-25, `#5695`, zero real credentials) | Available (`1.6.4`) | **Interactive / bare CLI**: still ignores `ANTIGRAVITY_APP_DATA_DIR` and `ANTIGRAVITY_GEMINI_DIR`. **ACP (`--gemini-dir` / `--app-data-dir` / `--process-per-session`)**: isolates all state cleanly (empty `$HOME`). | `$HOME/.gemini/antigravity-cli/` (`daemon/cli_<port>.json` standalone, `daemon/cli-server.json` shared server; `agy server start` fails fast when signed out; `agy --input-format stream-json` hangs 60s on interactive OAuth when signed out) | **Unsupported (fail-closed)** for bare CLI; **Supported** for isolated ACP `--gemini-dir`/`--app-data-dir` after qualification | Available (`STATUS`: `active` / `idle`) | Available (`protocolVersion: 1`, `audio: true`, `sessionCapabilities.fork`, `mcpCapabilities.http`, `--process-per-session`, `-32000 Authentication required` when signed out) | `.gemini/antigravity-cli/brain/<conversationId>/.system_generated/logs/{transcript.jsonl,transcript_full.jsonl}` | Flat arrays for `SessionStart`, `PreInvocation`, `PostInvocation`, `Stop`; matcher-wrapped arrays for `PreToolUse`, `PostToolUse` (verified via `agy plugin validate --strict --json`, 0 errors). `SessionStart` fires before the first model invocation, not on bare TUI startup. |
| `1.6.7` | Disposable-`/tmp` probes (`darwin/arm64`, `#5835`) | Available (`1.6.7`) | **Interactive / bare CLI**: rejects `--app-data-dir` / `--gemini-dir` and ignores `ANTIGRAVITY_APP_DATA_DIR`, `ANTIGRAVITY_GEMINI_DIR`, `ANTIGRAVITY_CONFIG_REL_DIR`, and `XDG_*` — always reads/writes `$HOME/.gemini/antigravity-cli/`. `AGY_ACCOUNT` applies only to `/plugin` accounts. **ACP**: supports `--gemini-dir` / `--app-data-dir`. | `$HOME/.gemini/antigravity-cli/` (`antigravity-oauth-token-unified` + optional `antigravity-oauth-token-unified-session` with `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1`; `agy login --no-browser` + `agy login --status` verified) | **Single-active-account per host Agent (`#5835`)**: preserves real `$HOME` (`~/.gemini/config/` & `~/.agents/skills/` stay shared), atomically materializes `0600` Server-delivered bundles, restarts idle shared `agy server`, and fails closed with `agy_account_host_conflict` when another account has active AGY processes/sessions | Available | Available (`--stdio`, `--app-data-dir`, `--gemini-dir`) | `.gemini/antigravity-cli/brain/<conversationId>/.system_generated/logs/{transcript.jsonl,transcript_full.jsonl}` | Same as `1.6.4` |
| `1.6.5` | Empirical audit of 40 local conversations (22,207 JSONL lines), `agy conversations list`, and `cache/conversation_metadata.json` (`#5769`, 2026-12-29) | Available (`1.6.5`) | Same as `1.6.4` | Same as `1.6.4` | Same as `1.6.4` | Available (naive local `MODIFIED` `YYYY-MM-DD HH:MM`, converted from `chrono::Local` to `Utc`) | Same as `1.6.4` | Same layout plus `cache/conversation_metadata.json` (`UpdatedAt`, `last_modified_time`, `summary.{Title,Preview,WorkspaceURIs}`, `is_internal`). Exactly 6 `(source, type)` pairs and 5 `status` values observed (`DONE`, `RUNNING`, `ERROR`, `CANCELED`, `INVALID`). | Same as `1.6.4` |

> **Fail-closed rule (`#5239` SC-03 / SC-05)**: Unsupported or unverified CLI versions cannot advertise managed per-Session account selection. `AgyAgentExtension::prepare_session_env` runs an empirical bounded signed-out probe (`probe_native_dir_isolation`) in a disposable temporary root before emitting `ANTIGRAVITY_APP_DATA_DIR`; versions that write under `$HOME/.gemini` or do not prove isolation fail closed with `agy_account_isolation_unsupported`. Default unselected Sessions continue to inherit `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1` via `#5238`.

### Observed `1.5.21` / `1.6.5` Transcript Record Schema & Canonical Mapping (`#5769`)

Observed physical JSONL records in `transcript.jsonl` / `transcript_full.jsonl` carry:
- `step_index` (`u64`)
- `source` (`USER_EXPLICIT`, `MODEL`, `SYSTEM`, ...)
- `type` (`USER_INPUT`, `PLANNER_RESPONSE`, `GENERIC`, `SYSTEM_MESSAGE`, `CHECKPOINT`, `ERROR_MESSAGE`, ...)
- `status` (`DONE`, `RUNNING`, `ERROR`, `CANCELED`, `INVALID`)
- `created_at` (ISO-8601 timestamp)
- `content`, `thinking`, `tool_calls`, `model`, `input_tokens`, `output_tokens`, `cache_read_tokens`
- `exit_code`, `error`, `error_code`, `response_id`, `media` (included in `KNOWN_TRAJECTORY_KEYS`)
- `truncated_fields` (list of truncated field names in compact `transcript.jsonl`)

Unrecognized fields and types are preserved verbatim in Raw Inspector (`agy.transcript-records`) and surfaced via `unknown_fields` in semantic projection (`agy.messages`).

Canonical Coding Agent adapter mapping (`crates/nession-agy/src/history.rs`, `#5769`):
- **`USER_EXPLICIT | USER_INPUT` → `User / Human`**: extracts `<USER_REQUEST>...</USER_REQUEST>` body as `Text(Markdown)` and absorbs `<ADDITIONAL_METADATA>` / `<USER_SETTINGS_CHANGE>` (`ProjectionFilter::MetadataRecordsAbsorbed`). Unwrapped inputs are preserved verbatim.
- **`MODEL | PLANNER_RESPONSE` → `Assistant / Agent`**:
  - `content` → `Text(Markdown)`.
  - `thinking` → bounded (4 KiB), redacted `ReasoningSummary` (`authorization_source: "agy_thinking"`, `provider_authorized_visible: true` in V3; owner decision `3=B`).
  - `tool_calls[i]` → `ToolCall` with deterministic `call_ref = agy:step:<S>:tc:<i>` (unless a native ID is present). Compact double-JSON-encoded `args` strings are unwrapped into structured JSON input (up to 3 layers), falling back to plain `Text` when non-JSON or truncated.
- **`MODEL | GENERIC` → `Tool / Agent`**:
  - Mapped to `ToolResult` with explicit `ToolOutcome` (`Error` on `ERROR`/`INVALID`/`CANCELED` or non-empty `error` or `exit_code != 0`; `Success` on `DONE` with no `error` and `exit_code ∈ {None, Some(0)}`; `Unknown` on `RUNNING`/other).
  - Strips redundant standalone `Created At:` / `Completed At:` lines from `content` and appends `error` when distinct.
  - Paired positionally with the immediately preceding `PLANNER_RESPONSE.tool_calls[i]`; excess/orphan `GENERIC` records retain `call_ref: None`.
  - `media[]` entries map to `Attachment(Image | File)`; raw host paths (`file://`, `/...`, `~/...`, Windows drives) and `data:` URIs never leak into `safe_ref`.
- **`SYSTEM | SYSTEM_MESSAGE` → `System / System`**: strips outer `<SYSTEM_MESSAGE>...</SYSTEM_MESSAGE>` wrapper and emits full bounded, redacted `Text(Markdown)` (owner decision `1=B`).
- **`SYSTEM | CHECKPOINT` → `System / System`**: emits `RuntimeStatus(Checkpoint)` (`native_name: "CHECKPOINT"`) and records `ProjectionFilter::MetadataRecordsAbsorbed`.
- **`SYSTEM | ERROR_MESSAGE` → `System / System`**: emits `RuntimeStatus(Runtime)` (`native_name: "ERROR_MESSAGE"`) preserving `error_code` and redacted `error`.
- **Metadata & Timezone Fusion**: fuses `cli_list`, `cache/conversation_metadata.json` (retaining `is_internal: true` entries; owner decision `2=B`), `history.jsonl`, and `brain/` transcripts. Naive CLI `MODIFIED` timestamps (`YYYY-MM-DD HH:MM`) are interpreted in `chrono::Local` before converting to `Utc`. Both list and detail populate `title`, `cwd` (decoded from `file://` URIs), `created_at`, and non-tool `last_message_preview` (never polluted by tool outputs).
- **Large-Record Ceilings**: raw `agy.transcript-records` keeps the `64 KiB` inline ceiling (`RECORD_INLINE_CEILING`) unchanged, while semantic history reads (`read_transcript_record_bounded`) parse records up to `512 KiB` (`RECORD_SEMANTIC_PARSE_CEILING`) to preserve metadata, positional pairing, and truncated payloads (`truncated: true`, `original_bytes`). Lines above `512 KiB` still degrade safely to `oversized_record`.
- **V3 Parameter Expansion**: `crates/nession-coding-agent/src/unified.rs` expands JSON object `ToolCall.input` top-level keys into bounded (512 B, max 32), redacted `SafeParameterEntry[]` so Web `projection.ts` surfaces concise `CommandLine` / `Path` / `url` / `toolSummary` previews.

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
- **Instance-fenced Observation Hooks & Restart Metadata (`#5691`, `#5695`, `#5898`)**: New Nession Sessions receive `NESSION_AGY_BINDING_HISTORY` pointing at `$NESSION_HOME/agent/agy-bindings/<session>.<instance_id>.history.jsonl` (never inherited/overridable). Agent startup non-fatally installs the namespaced `nession-agy-observation` plugin (`plugin.json`, `hooks.json` with flat arrays for `SessionStart`/`PreInvocation`/`PostInvocation`/`Stop` and matcher-wrapped arrays for `PreToolUse`/`PostToolUse`, and inert `scripts/record-binding.sh` stamping `nession_session_instance_id`, `hook_pid`, `ppid`, and `observed_at_ms` into a single `<= 4 KiB` atomic POSIX `O_APPEND` JSONL line, verified via `agy plugin validate --strict`). Readers enforce `O_NOFOLLOW`, regular-file, owner-UID, and `<= 256 KiB` tail bounds, correlating events via `ProcessTable::collapse_pane_descendants`, binding on top-level `rootConversationId` (filtering subagent events), superseding prior IDs per live `(pid, start_time_ms)` on in-process `/resume`/`/switch`/`/clear`/`/fork`, mapping `PostInvocation`/`PostToolUse` and `Stop(fullyIdle=false)` to `Busy` (`Stop(fullyIdle=true)` -> `Idle`), and failing closed (`shared_server_hook_crosstalk_fenced`) when hooks execute under a live shared `agy server`. Managed interactive TUIs via `AgyPtyDriver` (`crates/nession-agy/src/pty.rs`) always launch with `--no-server` and inline `--settings`. Fresh `managed_pty` runtimes report `unbound` / `pre_first_turn` until the first turn (submitted with `expected_conversation_ref` omitted or `null`) confirms `rootConversationId` via post-baseline hook or transcript readback; exact `operation_request_id` replays never duplicate delivery. Multiline prompts (`\n`, `\r\n` normalized to `\n`, and `\t`) are delivered atomically inside bracketed paste (`ESC[200~ ... ESC[201~`) with `\r\n` -> `\n` readback confirmation normalization, while disallowed controls (NUL/ESC/bare CR/DEL/C0/C1) and payloads over the 16384-byte encoded budget fail closed before send with `field = "prompt"` diagnostics and zero prompt/secret/`storage_scope_id` leakage. Scoped single-writer fencing combines per-conversation hook checks with native `agy conversations list` `active` checks (avoiding false deadlocks on `enter(new)` or `Complete` + `idle` indices). Managed ACP runtimes launch with `--process-per-session`, record real `process_start(pid)`, persist pending `session/request_permission` RPC IDs for explicit operator resolution (`NeverAutoApprove`), return an empty `Pending` live baseline on `messages()`, and persist minimal `0600` restart metadata under `$NESSION_HOME/agent/agy-runtimes/` so Agent restart honestly surfaces `orphaned_on_restart` + `recovery_hint = resume_after_restart` until `enter(resume)` or clean `exit`.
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

## 9. Server-Managed Multi-Account Library & Delivery (`#5835`)

`#5835` supersedes `#5239`'s Agent-local-only credential storage limitation while preserving native AGY OAuth ownership and zero host `$HOME` rewriting:

- **Encrypted Server Library (`crates/nession-server`)**: SQLite migration `m027_agy_accounts` stores `agy_accounts` with AES-256-GCM encrypted opaque native token bundles (`antigravity-oauth-token-unified` + optional `antigravity-oauth-token-unified-session`), 12-byte random nonce, AAD bound to `(account_id, bundle_generation)`, internal-only `bundle_sha256`, and case-insensitive unique `alias`. Encryption key comes from `NESSION_AGY_MASTER_KEY` or `0600` `$NESSION_HOME/server/agy-master.key`. Raw token bytes, hashes, nonces, ciphertexts, and OAuth codes never leave Server↔Agent internal channels or appear in Web/App/MCP responses, `Debug` output, logs, or errors.
- **Managed Native `agy login --no-browser` Flow**: Zero custom OAuth client or extracted credentials. Server orchestrates a short-lived flow (5-min TTL, single-flight, cancellable) on an online Agent. The Agent creates a disposable `0700` temp `HOME`, spawns `HOME=<tmp> AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1 agy login --no-browser`, extracts the native Google OAuth URL, accepts the pasted authorization code or callback URL on stdin, verifies identity via `agy login --status` inside the temp `HOME`, uploads the opaque bundle for encrypted Server persistence, and guarantees temp dir destruction via RAII `Drop` + TTL watchdog — never touching host `$HOME/.gemini/`.
- **Host Observation & Explicit-Consent Sync (`sync_from_agent`)**: Agent observes host `$HOME/.gemini/antigravity-cli/` and reports `signed_out | synced | drifted | unsynced_local` (with `observed_bundle_sha256` stripped by Server). Explicit-consent sync reads host files with `O_NOFOLLOW`, owner UID, and `<= 256 KiB` bounds and stores them encrypted in the Server library.
- **Single-Active-Account Host Activation & Conflict Protection**: Both UI `server.agy-account.activate` and pre-start ENV `NESSION_AGY_ACCOUNT=<alias>` (Session create / Worker / Timer) deliver the bundle over the authenticated Server↔Agent channel. Host `$HOME` is never rewritten — `~/.gemini/config/` (MCP) and `~/.agents/skills/` remain shared across all accounts. If another account occupies the host with live AGY processes/sessions (excluding an idle shared `agy server` daemon), activation fails closed with `agy_account_host_conflict` without overwriting host credentials. Otherwise the Agent atomically writes (`0600`) the native token files, stops/restarts any idle shared `agy server` (after verifying PID ownership/command), and records active state in `$NESSION_HOME/agent/plugins/agy/host-active-account.json`.

## 10. Structured Provider Readiness & Enter Refusal Diagnostics (`#5899`)

- **Session-isolated readiness probing (`compat.rs::probe_session_runtime` / `readiness_from_compatibility_report`)**:
  - `nession_coding_agent_list_providers` accepts optional `session` and returns additive `readiness` (`state`, `probe_scope`, `version`, `capabilities`, `reason`, `retryable`, `remediation`, `limitations`). Omitting `session` reports `state = "unobservable"`, `probe_scope = "session_required"`, `reason = "session_required_for_probe"` — strictly preserving `#4873` zero Agent daemon `PATH`/`HOME` fallback.
  - `nession_coding_agent_status` populates `readiness` whenever `discovery.state` is `absent` or `unknown`, distinguishing "no live AGY process, binary ready (`version = 1.6.3`)" from missing tmux inherited `PATH`, unsupported version/ACP, auth/permission/workspace-trust blockers, or `probe_timeout`.
  - `--version` runs first with a bounded timeout (short-circuiting immediately on timeout or auth/permission failure to avoid 4× waits), and `--help` / `conversations list --help` / `acp --help` run concurrently via `tokio::join!` only after `--version` succeeds.
  - `is_supported_agy_version` accepts `major >= 1` (including `1.5.21`, `1.6.3`, `1.6.4`, `1.6.5`, `1.6.7`, and newer `1.x`/`2.x`).
- **Structured `enter` refusal diagnostics (`RefusalDetail` -> `McpToolCallError` -> `ToolError`)**:
  - Both `managed_pty` (default) and explicit `native_acp` `enter` refusals propagate `reason`, `retryable`, and `remediation` across Agent → Server → MCP without breaking `Refusal`'s `Copy` trait or existing `error.{kind, reason, message}` consumers.
  - Distinct reason codes: `executable_not_found_in_session_path` (explicitly naming Session tmux inherited `PATH` vs interactive shell `PATH` with zero daemon fallback), `session_env_unobservable`, `version_probe_failed`, `version_unsupported`, `acp_subcommand_unsupported`, `acp_handshake_timeout`, `acp_handshake_failed`, `auth_required`, `auth_failed`, `permission_denied`, `workspace_trust_refused`, `pty_spawn_failed`, and `boot_timeout`.
  - `security.rs::redact_secrets` redacts Bearer/OAuth/API tokens, JWTs, OAuth URLs, raw credential/key paths, and `storage_scope_id` assignments before any diagnostic crosses a trust boundary.
