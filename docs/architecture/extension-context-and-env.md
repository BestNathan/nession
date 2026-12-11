# Extension Data Roots and Declarative Session ENV Contributions

Status: current architecture for #5238.

Embedded runtime extensions (`nession_common::extension::AgentExtension`,
composed by `ExtensionRegistry` in `crates/nession-agent/src/extension.rs`)
are distinct from distributable Agent Plugins (#4957). This document owns the
host-injected extension data root contract and the declarative Session
environment contribution contract.

## 1. Host-injected extension data roots

- **Canonical roots (`crates/nession-common/src/paths.rs`):**
  - Agent extensions: `$NESSION_HOME/agent/plugins/<stable-identity>/`
    (`agent_plugins_dir` / `agent_plugins_dir_under`)
  - Server extensions (where needed): `$NESSION_HOME/server/plugins/<stable-identity>/`
    (`server_plugins_dir` / `server_plugins_dir_under`)
- **Host injection:** The host allocates each extension's directory once during
  composition via `ExtensionDataRootAllocator` using the extension's
  authoritative registration identity (e.g. `"agy"`), never a display name,
  shell ENV, user input, or crate name, and passes the typed
  `ExtensionContext { identity, data_dir }` into the extension constructor
  before startup.
- **Validation & fail-closed guarantees:**
  - Identities must match `^[a-z0-9][a-z0-9._-]*$` (1..=64 ASCII chars, no
    `..`, `/`, `\`, or uppercase).
  - Duplicate and case-colliding identities fail composition deterministically.
  - Relative roots, symlinks, symlink escapes, foreign UID ownership, and
    unavailable/unwritable durable roots fail visibly — never falling back to
    `cwd`, production home in tests, or ephemeral storage.
  - Directories are created private (`0700` on Unix).
- **Lifecycle & ownership:**
  - The root is durable across Agent restart, upgrade, disable, and normal
    uninstall; Session/worktree cleanup must never remove it. Only an explicit
    authorized purge removes it.
  - Each extension owns its child layout, file formats, migration, and
    credential file permissions (`0600`). Agent and Server stores are distinct
    with no implicit synchronization.
  - `runtime.rs` constructs one shared `Arc<AgyAgentExtension>` with its
    host-injected `ExtensionContext` for both `ExtensionRegistry` and
    `AgyToolProvider` (no duplicate extension instances).

## 2. Declarative Session ENV contributions

`AgentExtension` exposes two default-empty hooks (`crates/nession-common/src/extension.rs`):

1. `session_env_contribution(&self) -> ExtensionSessionEnvContribution`:
   - `config_namespace`: optional stable uppercase namespace (e.g. `"AGY"` for
     `NESSION_AGY_*`). Duplicate or reserved namespaces (`RUNTIME`, `SESSION`,
     `PARENT`, `PARENT_SESSION`, `MCP`, `HOME`, `TMUX`) fail composition.
   - `native_defaults`: vendor-owned tool defaults contributed to every newly
     created Session (e.g. `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1`). Cannot claim
     protected runtime controls or `NESSION_*` names. Identical defaults from
     multiple extensions coalesce with multi-owner provenance; conflicting
     values fail composition deterministically (never last-writer-wins).
   - `user_configs`: user-configurable plugin variables under
     `NESSION_<NAMESPACE>_<KEY>` (e.g. `NESSION_AGY_ACCOUNT`) with owner,
     value type, sensitivity, and description.
   - Listing declarations performs no async I/O, mutates no global process ENV,
     and is independent of whether a vendor CLI binary is installed.
2. `prepare_session_env(&self, request: &SessionEnvPrepareRequest) -> Result<SessionEnvPrepareOutcome>`:
   - Narrowly scoped pre-start hook run once during Session creation after
     resolving `baseline < image < plugin defaults < explicit overlay`, before
     `RuntimeControls` and `tmux new-session`.
   - Derived variables are validated by `ExtensionRegistry::prepare_session_env`
     so they can never claim protected runtime controls or silently override
     unrelated user-configured overlay keys.
   - Never invoked on Session attach.

## 3. Precedence and Session lifecycle

All Session creates (both P2P and Server-relayed) resolve extension
contributions through the single `#4800` `assemble_session_environment` owner
in `crates/nession-agent/src/tmux/env_baseline.rs` (see
[session-env-binding.md](session-env-binding.md)):

- Unbound new Sessions receive registered `native_defaults` before the first
  shell.
- Required defaults (`required_prestart: true`) participate in the pre-start
  and future-pane contract (`require_prestart_env = true`; no legacy
  post-start `send-keys export` fallback).
- Explicit user overlays override ordinary plugin defaults; unbinding restores
  the creation-time `pre_binding_baseline` (including the creation-time plugin
  default snapshot).
- Attach is read-only; plugin upgrades or disables affect new Session
  generations only.
