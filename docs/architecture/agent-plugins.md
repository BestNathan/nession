# Nession Agent Plugins

The public `nession` plugin is a user-installed integration for accessing Nession capabilities. Users select the client and release version and control installation, updates, removal and MCP setup. Follow the [installation guide](../../plugins/product/nession/INSTALL.md) for client commands.

The core MCP bundle and the Claude and Antigravity capabilities contribute their existing validated Skill packages. The build-only exporter consumes those packages without participating in Server catalog composition or Agent startup. An extension's capability owner determines its Skill identity regardless of the client hosting the plugin. Product packages contain the same approved Skill bytes and relative references across targets. Clients discover Tools from the user's authenticated Nession MCP endpoint.

## Packaging and publication

The Production release candidate supplies the source commit and workspace version. The build produces three ZIPs and `plugin-release.json`, which records the source SHA, version, Skill package identities and archive and tree hashes. The Release job verifies the full asset set and reads back its digests before making the draft public. Re-running a failed draft upload uses the original run and candidate. The source tag reserves the candidate and a matching upload may complete missing assets. A differing asset requires investigation without replacing published bytes.

The public Release remains the authority for Git distribution. A protected job verifies the Release assets with a read-only credential, projects the matching ZIP trees into the `plugins` orphan branch and atomically pushes the branch and its immutable `plugins/v<VERSION>` tag. Readback verifies both refs and the tree. Checkout of a prior tag gives that version's package paths without changes to the stable branch. A successful Release can be retried for Git distribution using the Production workflow's `plugin_version` and `plugin_source` inputs. This path reads the public Release and requires its exact source tag on Main history. Core GitOps rollout and ACR replication retain their own job results.

The `agent-plugin-publish` Environment is restricted to Main and requires an authorized reviewer. The workflow uses the repository's existing Publisher App to mint a short-lived token with Contents write for Nession. Only the branch and tag writer rulesets grant this App an exception. The separate branch history and immutable tag rulesets apply to every writer.

After configuring the rulesets, an administrator runs the policy verifier from trusted source and saves its output as the `PLUGIN_RULESET_POLICY_DIGEST` environment variable.

```bash
GH_TOKEN="$(gh auth token)" PUBLISHER_APP_ID="$(gh variable get PUBLISHER_APP_ID)" \
  python3 -B scripts/agent-plugins/publisher_policy.py attest
```

The command checks the live exception lists with the administrator's credential. Before minting the writer token, Actions uses its own read-only token to verify the live rules and their exact approved revision. Updating a ruleset requires a fresh administrator audit and environment variable. Review the effective protection and independent Git and Release receipts during first release qualification.

## Component-owned runtime plugins

When a component needs a provider-native hook, script or internal connection, the owning component embeds its approved runtime assets. Its desired identity includes the component owner, a reserved component plugin ID, target, build version and content digest. The component resolves the actual execution user's managed profile before provisioning. It should prefer native session-scoped loading. For a shared managed profile, serialize reconciliation at that profile, stage and verify the new payload, use a supported atomic replacement or rollback, and observe native readiness before declaring the capability ready.

Failure degrades the dependent capability. The component owns rollback to its embedded version, reports the observed readiness condition and lets the Session lifecycle owner decide when changes can take effect. Existing sessions reload only where the provider supports it safely. Runtime integrations keep their own verification and function independently of the public product plugin. The runtime owner manages only its reserved IDs in Nession-managed environments and leaves user installations to the user.
