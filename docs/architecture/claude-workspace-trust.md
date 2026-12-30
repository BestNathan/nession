# Claude Code Workspace Trust for Nession Sessions (`#4073`)

Status: current architecture for preparing Claude Code's first-run Workspace
Trust before an unattended `claude.enter`.

Nession creates a Session in a directory it was explicitly asked to use, then
enters Claude Code through `nession_claude_enter`. Claude Code stops on its
Workspace Trust dialog the first time it opens an untrusted directory, which
blocks an unattended `session.create → claude.enter → claude.submit` flow. This
document owns how that one dialog's acceptance is prepared from the Session's
own facts.

## Ownership

| Fact | Owner |
| --- | --- |
| Session working directory, `HOME`, `CLAUDE_CONFIG_DIR` | the Agent host (`SessionContext`) |
| Trust key, state-file choice, merge and atomic write | `nession-claude-code::workspace_trust` |
| Creation-time preparation point (warning on failure) | the Agent's injected `SessionCreatedHook` seam; `nession-agent::claude_workspace_trust` is the production implementation, composed only by `runtime.rs` |
| Enter-time safety net (refusal on failure) | `nession_claude_enter` Tool |
| Upstream storage shape | Claude Code's global configuration, pinned below |

The Agent never gains a generic "Claude settings" field, and Nession keeps no
second trust registry. The only durable trust record is the one Claude itself
reads.

## Upstream shape

Claude Code stores the answer per project in its global configuration file:

```json
{
  "projects": {
    "<project key>": {
      "hasTrustDialogAccepted": true
    }
  }
}
```

- **File**: `<home>/.claude.json`, or `<CLAUDE_CONFIG_DIR>/.claude.json` when the
  Session sets a config directory. This is the same state file the Claude Code
  MCP view resolves (`docs/architecture/claude-code-mcp.md`), owned by
  `mcp::config::resolve_roots`.
- **Project key**: the project directory Claude resolves from the launch cwd —
  the repository root for a Git working tree, the main working copy for a
  linked worktree, and the working directory outside Git. This is Claude's
  project identity, shared with Auto Memory
  (`docs/architecture/claude-code-memory.md`); `workspace_trust` reuses
  `memory::repository_identity` rather than inventing a second walk.
- **Canonical spelling**: paths are canonicalised before keying, and the key
  string is NFC-normalised, matching the state-file matching rule the MCP view
  already documents.
- **Entry preservation**: a project entry also holds `allowedTools`,
  `mcpServers`, `enabledMcpjsonServers` and `disabledMcpjsonServers`. The
  writer changes only `hasTrustDialogAccepted`.

**Pinned evidence.** The field and entry shape were verified across Claude Code
**2.1.323, 2.1.325, 2.1.326 and 2.1.329** in an isolated lab (no user config
touched): pre-seeding a minimal `{"hasTrustDialogAccepted": true}` entry
suppressed the first-run dialog in a repository root, a repository
subdirectory, a linked worktree (main-checkout key), a plain directory and its
subdirectory, and a symlinked launch path. Accepting the dialog interactively
wrote the main-checkout root for a linked worktree, and the state-file location
was `$CLAUDE_CONFIG_DIR/.claude.json` when that variable was set. The same
checks match the upstream documentation:
[project allow rules and workspace trust](https://code.claude.com/docs/en/permissions.md#project-allow-rules-and-workspace-trust),
[additional safeguards](https://code.claude.com/docs/en/security.md#additional-safeguards)
(home-directory trust is session-only and cannot be persisted),
[settings](https://code.claude.com/docs/en/settings.md) and the
[`.claude` directory reference](https://code.claude.com/docs/en/claude-directory.md).
The Agent image pins **2.1.323**.

There is no runtime version allowlist: instead, a state file whose top-level
document, `projects` member or project entry is not the expected JSON type is
refused rather than overwritten. Whether the *running* external CLI still
renders the dialog is observed by a separate staging smoke; the deterministic
SCs do not claim it. A brand-new state file suppresses trust but can still show
onboarding screens first; the Agent image pre-seeds
`hasCompletedOnboarding: true`, and this module does not write onboarding state.

## Provider-Neutral `WorkspaceTrustAdapter` & `WorkspaceTrustRegistry` (#5787)

`#5787` generalizes the `#4073` Claude-only post-create hook into a single
provider-neutral `WorkspaceTrustAdapter` trait (`nession-coding-agent::workspace_trust`)
and a single Agent-wide `WorkspaceTrustRegistry` (`nession-agent::workspace_trust`):

| Adapter | Config File | Trust Key / Field | `untrust_workspace` on 4-gate Worktree Removal |
| --- | --- | --- | --- |
| `nession-claude-code` | `$CLAUDE_CONFIG_DIR/.claude.json` or `$HOME/.claude.json` | `projects[<repository_identity>].hasTrustDialogAccepted = true` | Returns `RetainedSharedKey` for linked worktrees sharing the main-repo key or when active Sessions remain; removes standalone key only with 0 active Sessions |
| `nession-codex` | `$CODEX_HOME/config.toml` or `$HOME/.codex/config.toml` | `[projects."<canonical_cwd>"] trust_level = "trusted"` (`flock` + atomic TOML merge via `toml_edit`) | Removes that exact table when 0 active Sessions remain |
| `nession-agy` | `$AGY_CONFIG_DIR/settings.json` or `$HOME/.gemini/antigravity-cli/settings.json` | `trustedWorkspaces` array (`flock` + atomic JSON merge; retains `AgyPtyLaunchSpec` inline `--settings`) | Removes that exact entry when 0 active Sessions remain |

Lifecycle rules:
- **Session create**: `WorkspaceTrustSessionHook` resolves live Session cwd +
  `#170` env and invokes `registry.trust_all(&ctx)`. Failures emit warnings and
  never roll back Session creation.
- **Coding Agent enter**: `CodingAgentEndpoint::enter` / `enter_v2` re-check
  `registry.trust_provider(provider_id, &ctx)` **fail-closed** before launching.
- **Managed / Sandbox `/workspace`**: `nession-sandbox::workspace_trust`
  prepares `/workspace` trust **inside** the isolated Sandbox mount namespace
  against the Sandbox's own `$HOME` / provider config dirs (never fabricating
  host-side trust for a container path).
- **4-gate safe worktree removal**: after `git worktree remove` succeeds for a
  `nession_managed` worktree, the Agent invokes `registry.untrust_all(&ctx)`
  with `is_linked_worktree = true`. Never runs for `direct`,
  `attached_existing`, or `external_discovered` directories.
- All adapters refuse `$HOME`, ancestors of `$HOME`, worktree base roots, and
  malformed config files (never overwriting).

## Resolution

```text
SessionContext
  -> resolve_roots          live cwd, HOME, CLAUDE_CONFIG_DIR, state file
  -> canonical cwd
  -> repository_identity    nearest Git root, or main working copy for a worktree,
                            or the cwd outside Git
  -> canonical project root -> projects[<key>].hasTrustDialogAccepted = true
```

The cwd is re-resolved on **every** preparation. Creation-time preparation is
convenience; it is never authority. A Session that moved is prepared for the
directory it is in now.

## Authorization boundary

Only a directory the host resolved as this Session's live working directory can
be trusted. There is no path argument on any wire, no MCP tool that names a
trust path, and no caller-provided root.

Refused, with a specific reason:

- the host cannot observe the cwd, `HOME`, `CLAUDE_CONFIG_DIR` or the state
  file (unavailable);
- a value is not an absolute directory (invalid);
- the resolved root is the Claude home or one of its ancestors — Claude records
  home-directory trust for one session only, and trusting an ancestor would
  blanket-trust every directory beneath it (unauthorized);
- the state file is not valid JSON, or its `projects`/entry shape is not what
  Claude reads (malformed);
- the state file exists but cannot be read (unreadable);
- the merged document cannot be written (write failed).

A Claude process inside a **verified Nession Sandbox execution** runs under a
different filesystem and user-config identity than the host observes. The host
cannot verify the in-sandbox directory or config file, so `nession_claude_enter`
refuses a launch there instead of preparing trust for a root Claude will not
read.

## Durability and concurrency

- The existing document is read under an exclusive advisory `flock` on a
  sidecar `<state file>.nession-trust.lock`, merged, and replaced with a
  same-directory temporary file plus `rename`. An interrupted write leaves the
  original untouched; no partial JSON is ever visible.
- Existing permission bits are preserved; a newly created state file is
  `0600`. The sidecar lock file is left in place — deleting it would break
  mutual exclusion between Agents sharing one Claude home.
- Preparation is idempotent: an entry already `true` is left alone, and a second
  preparation returns `changed: false`.

A crashing or concurrent **Claude** process does not take the Nession lock.
Claude's own writer is outside this boundary; the lock serialises Nession
writers, which is what the multiple-Sessions-per-home case needs.

## Lifecycle

- Creation-time preparation runs after the Session exists with its environment
  binding, through the Agent's `SessionCreatedHook` seam. The runtime composes
  the Claude hook once and shares it across the direct P2P listener
  (`agent.session.create`, `client.session.create`) and the Server-relayed
  create path used by `nession_session_create`. A create reply that carries `warnings` reports a failure there;
  the `client.session.create` contract has no such member, so its failure is
  logged. A directly constructed `AgentServer` (tests) has no hook and writes
  nothing external. Failure never fails or rolls back the create; non-Claude
  consumers see the same Session either way.
- Enter-time preparation runs before any `claude.enter` launch. Failure is a
  `refused` outcome with the reason — never a launch followed by a claimed
  `entered`.
- Agent/container restarts retain trust because it lives in Claude's file.
- Killing a Session never removes trust: other Claude sessions may use the same
  directory.

## Not this design

- no simulated TUI keypresses, no trust environment variable;
- no tool-permission mode, MCP approval, authentication, policy-hook or sandbox
  bypass — only the trust dialog's acceptance;
- no blanket allowlist, no machine-wide scan of `projects`, no Nession trust
  store.
