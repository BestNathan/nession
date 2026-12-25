# Nession Agent Plugins

The public `nession` plugin is a user-installed integration for accessing Nession capabilities. Users select the client and release version and control installation, updates, removal and MCP setup. Follow the [installation guide](../../plugins/product/nession/INSTALL.md) for client commands.

The core MCP bundle and the Claude, Antigravity, Coding Agent, and Chrome capabilities contribute their existing validated Skill packages. The build-only exporter consumes those packages without participating in Server catalog composition or Agent startup. An extension's capability owner determines its Skill identity regardless of the client hosting the plugin. Product packages contain the same approved Skill bytes and relative references across targets. Clients discover Tools from the user's authenticated Nession MCP endpoint.

## Local CLI Skill sync and MCP Resources discovery

Alongside Git and release ZIP distribution, `nession skills` (`install`, `sync`/`update`, `status`, `uninstall`) embeds the exact same 5 canonical product Skill packages (`nession`, `nession-coding-agent`, `nession-claude`, `nession-agy`, `nession-chrome`) and `plugins/product/nession/metadata.json` directly inside the CLI binary for one-step local client sync (`#5700`):

- **`agy`** — Antigravity CLI native plugin root (`~/.gemini/config/plugins/nession/`, override `--agy-root`).
- **`agents`** — cross-agent skills root (`~/.agents/skills/<skill>/`, override `--agents-root`) for Antigravity CLI and Codex discovery.
- **`claude`** — Claude Code skills-dir plugin root (`$CLAUDE_CONFIG_DIR/skills/nession/` or `~/.claude/skills/nession/`, override `--claude-root`).

Every managed directory writes a `.nession-skill-sync.json` provenance marker (schema version, `managed_by: "nession-cli"`, target, CLI version, bundle SHA-256, and per-skill file digests) for drift detection against the running CLI version. Preflight validates all selected targets before any mutation and fails closed on symlinks, non-Nession conflicting directories, malformed markers/manifests, or malformed sibling client configs (`mcp_config.json`, `config.json`, `settings.json`). Staging and replacement use sibling directories and atomic rename with rollback. The CLI never writes MCP credentials, tokens, or unrelated client settings, and never bundles `mcp_config.json` or `.mcp.json` into the local Skills sync dirs so user-managed MCP endpoints and credentials stay untouched.

At MCP runtime, `initialize.instructions` for `2026-07-28`-era peers with published Skills directs standard clients to `resources/list` and `resources/read` (`skill://...`) and dynamically enumerates every active published `skill://<name>/SKILL.md` entry URI from the catalog snapshot (keeping `skills/list` as an optional extension mention where supported). Key entry Tools (`nession_session_create`, `nession_agent_session_input`, `nession_coding_agent_enter`, `nession_coding_agent_list_providers`, `nession_claude_enter`, `nession_chrome_start`, `nession_chrome_navigate`) cite concise canonical `skill://...` URIs validated deterministically against the published catalog. Legacy `2025-03-26` peers remain strictly Tools-only with no Resources or Skills capability or instructions advertisement. By owner decision, Nession never exposes skill-reading, docs, or help MCP tools in `tools/list`.

The standard package also bundles root `mcp.json` (`#5096`) conforming strictly to the closed Agent Plugins 1.0.0 `mcp.schema.json` (`additionalProperties: false`), declaring only the single production Streamable HTTP endpoint (`https://mcp-nession.bestnathan.top/mcp`) with zero embedded secrets, unknown extension keys, or duplicated discovery URLs. OAuth/CIMD authorization discovery (`/.well-known/oauth-protected-resource` and `/.well-known/oauth-authorization-server`), Standalone-hosted root-token login, and process-ephemeral JWT issuance belong to `#5095`; restarting the Standalone MCP process invalidates derived OAuth tokens and requires client reauthorization. Claude and Antigravity native builders remain unchanged.

## Packaging and publication

The Production release candidate supplies the source commit and workspace version. The build produces three ZIPs and `plugin-release.json`, which records the source SHA, version, Skill package identities and archive and tree hashes. The Release job verifies the full asset set and reads back its digests before making the draft public. Re-running a failed draft upload uses the original run and candidate. The source tag reserves the candidate and a matching upload may complete missing assets. A differing asset requires investigation without replacing published bytes.

The public Release remains the authority for Git distribution. After `create-release` succeeds, `distribute-agent-plugins` becomes eligible immediately in the same Production run. The distribution job verifies the Release assets with a read-only credential, projects the matching ZIP trees into the `plugins` orphan branch and atomically pushes the branch and its immutable `plugins/v<VERSION>` tag. Readback verifies both refs and the tree. Checkout of a prior tag gives that version's package paths without changes to the stable branch. Rerun a failed distribution job against the same published Release. The repository owner can also dispatch Release / Production on Main with both `plugin_version` and the full `plugin_source` SHA. This recovery path reads the public Release and requires its exact source tag on Main history.

For a run created before the plugin Environment was retired, dispatch the retry on current Main. GitHub reruns use the original workflow source, which can recreate a retired Environment. [GitHub rerun behavior](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/re-run-workflows-and-jobs) · [GitHub Environment behavior](https://docs.github.com/en/actions/how-tos/deploy/configure-and-manage-deployments/manage-environments)

The job summary records the verified Release and distribution identities. Core GitOps rollout and ACR replication retain their own job results.

The distribution job runs without a dedicated GitHub Environment. Its admission requires the Nession repository and trusted Main, with either a qualifying push or an exact-Release retry dispatched by the repository owner. The job verifies the Release and approved policy with its read-only token, then uses the existing repository Publisher App credential to mint a short-lived token with Contents write scoped to Nession. Only the branch and tag writer rulesets grant the App an exception. The branch history and immutable tag rulesets apply to every writer. Production GitOps approval remains with the production Environment.

An administrator re-attests the policy when the ruleset revision changes and stores the verified digest in the repository Actions variable `PLUGIN_RULESET_POLICY_DIGEST`. The workflow reads the existing repository Actions variable `PUBLISHER_APP_ID` for the App identity.

```bash
GH_TOKEN="$(gh auth token)" PUBLISHER_APP_ID="$(gh variable get PUBLISHER_APP_ID)" \
  python3 -B scripts/agent-plugins/publisher_policy.py attest
```

The command checks the live exception lists with the administrator's credential. Before minting the writer token, Actions uses its own read-only token to verify the live rules and their exact approved revision. Review the effective protection and independent Git and Release receipts during the next normal release.

## Component-owned runtime plugins

When a component needs a provider-native hook, script or internal connection, the owning component embeds its approved runtime assets. Its desired identity includes the component owner, a reserved component plugin ID, target, build version and content digest. The component resolves the actual execution user's managed profile before provisioning. It should prefer native session-scoped loading. For a shared managed profile, serialize reconciliation at that profile, stage and verify the new payload, use a supported atomic replacement or rollback, and observe native readiness before declaring the capability ready.

Failure degrades the dependent capability. The component owns rollback to its embedded version, reports the observed readiness condition and lets the Session lifecycle owner decide when changes can take effect. Existing sessions reload only where the provider supports it safely. Runtime integrations keep their own verification and function independently of the public product plugin. The runtime owner manages only its reserved IDs in Nession-managed environments and leaves user installations to the user.
